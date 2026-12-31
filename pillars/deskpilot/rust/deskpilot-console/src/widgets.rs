//! DeskPilot Lume Liquid Glass core widget library (`deskpilot-console`).
//!
//! Includes:
//! - [`ScrollView`] — inertial wheel damping (0% CPU at rest) + 6px rounded draggable scrollbar.
//! - [`VirtualList`] & [`VirtualGrid`] — O(1) visible slice math for 10,000+ rows/cards.
//! - [`LumeSwitch`] — 1:1 `38×20` capsule toggle with smooth sliding thumb animation.
//! - [`LumeSlider`] — 1:1 `4px` track + `14px` circular thumb with step snapping & hover glow.
//! - [`LumeButton`] — 5 semantic variants (`Primary`, `Secondary`, `Ghost`, `PillAccent`, `Danger`).
//! - [`LumeCard`] — 1:1 `16px` / `12px` radius cards with `lume_glass` diagonal rim highlights.
//! - [`DropdownState`] — two-pass trigger + unclipped overlay popup with keyboard & mouse support.
//! - [`ModalState`] & [`ToastHost`] — scrim modal dialog + auto-expiring bottom-right glass toasts.

use std::ops::Range;

use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_UP,
};

use crate::layout::Rect;
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::theme::{Color, ThemeMode, ThemePalette};

// ---------------------------------------------------------------------------
// 1. ScrollView (Inertial Damping + 6px Rounded Draggable Scrollbar)
// ---------------------------------------------------------------------------

/// Vertical scroll container with exponential inertial wheel smoothing and a 6px pill scrollbar.
#[derive(Debug, Clone)]
pub struct ScrollView {
    pub scroll_y: f32,
    pub target_y: f32,
    pub content_height: f32,
    pub viewport_height: f32,
    pub scrollbar_hovered: bool,
    pub dragging_thumb: bool,
    pub wheel_step_px: f32,
    drag_grab_offset_y: f32,
}

impl Default for ScrollView {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollView {
    pub const SCROLLBAR_WIDTH: f32 = 6.0;
    pub const SCROLLBAR_MARGIN: f32 = 3.0;
    pub const MIN_THUMB_HEIGHT: f32 = 28.0;
    pub const STOP_EPSILON_PX: f32 = 0.25;

    pub const fn new() -> Self {
        Self {
            scroll_y: 0.0,
            target_y: 0.0,
            content_height: 0.0,
            viewport_height: 0.0,
            scrollbar_hovered: false,
            dragging_thumb: false,
            wheel_step_px: 48.0,
            drag_grab_offset_y: 0.0,
        }
    }

    /// Updates viewport and content heights, clamping active scroll offsets within valid bounds.
    pub fn set_bounds(&mut self, viewport_height: f32, content_height: f32) {
        self.viewport_height = viewport_height.max(0.0);
        self.content_height = content_height.max(0.0);
        let max_y = self.max_scroll();
        self.scroll_y = self.scroll_y.clamp(0.0, max_y);
        self.target_y = self.target_y.clamp(0.0, max_y);
    }

    #[inline]
    pub fn max_scroll(&self) -> f32 {
        (self.content_height - self.viewport_height).max(0.0)
    }

    #[inline]
    pub fn is_scrollable(&self) -> bool {
        self.max_scroll() > 0.5
    }

    /// Applies mouse wheel input in logical lines (`delta_lines > 0` scrolls up toward `0.0`,
    /// `delta_lines < 0` scrolls down toward `max_scroll()`).
    pub fn on_wheel(&mut self, delta_lines: f32) {
        if !self.is_scrollable() {
            self.scroll_y = 0.0;
            self.target_y = 0.0;
            return;
        }
        self.target_y = (self.target_y - delta_lines * self.wheel_step_px).clamp(0.0, self.max_scroll());
    }

    /// Smoothly animates scroll offset to `y`.
    pub fn scroll_to(&mut self, y: f32) {
        self.target_y = y.clamp(0.0, self.max_scroll());
    }

    /// Immediately jumps scroll offset to `y` with no animation.
    pub fn jump_to(&mut self, y: f32) {
        let clamped = y.clamp(0.0, self.max_scroll());
        self.scroll_y = clamped;
        self.target_y = clamped;
    }

    /// Advances inertial scroll damping by `dt_sec`.
    ///
    /// Returns `true` while still animating, and snaps cleanly to `target_y` returning `false`
    /// as soon as `|target_y - scroll_y| < 0.25px` (guaranteeing 0% CPU at rest).
    pub fn step_animation(&mut self, dt_sec: f32) -> bool {
        let max_y = self.max_scroll();
        self.target_y = self.target_y.clamp(0.0, max_y);
        let diff = self.target_y - self.scroll_y;
        if diff.abs() < Self::STOP_EPSILON_PX {
            self.scroll_y = self.target_y;
            return false;
        }
        let dt = dt_sec.clamp(0.0, 0.1);
        let alpha = 1.0 - (-18.0 * dt).exp();
        self.scroll_y = (self.scroll_y + diff * alpha).clamp(0.0, max_y);
        if (self.target_y - self.scroll_y).abs() < Self::STOP_EPSILON_PX {
            self.scroll_y = self.target_y;
            false
        } else {
            true
        }
    }

    /// Returns the visual 6px scrollbar track rectangle along the right edge of `viewport`.
    pub fn track_rect(&self, viewport: Rect) -> Rect {
        let x = (viewport.right() - Self::SCROLLBAR_WIDTH - Self::SCROLLBAR_MARGIN).max(viewport.x);
        let y = viewport.y + Self::SCROLLBAR_MARGIN;
        let h = (viewport.h - Self::SCROLLBAR_MARGIN * 2.0).max(0.0);
        Rect::new(x, y, Self::SCROLLBAR_WIDTH, h)
    }

    /// Returns a slightly wider 12px hit target rect for effortless pointer grabbing.
    fn track_hit_rect(&self, viewport: Rect) -> Rect {
        let hit_w = Self::SCROLLBAR_WIDTH + Self::SCROLLBAR_MARGIN * 2.0;
        Rect::new(
            (viewport.right() - hit_w).max(viewport.x),
            viewport.y,
            hit_w.min(viewport.w),
            viewport.h,
        )
    }

    /// Returns the scrollbar thumb rectangle in DIP, or `None` if content fits inside viewport.
    pub fn thumb_rect(&self, viewport: Rect) -> Option<Rect> {
        let max_y = self.max_scroll();
        if max_y <= 0.5 || self.content_height <= 0.0 || viewport.h <= 0.0 {
            return None;
        }
        let track = self.track_rect(viewport);
        if track.h <= 1.0 {
            return None;
        }
        let ratio = (self.viewport_height / self.content_height).clamp(0.0, 1.0);
        let thumb_h = (track.h * ratio)
            .max(Self::MIN_THUMB_HEIGHT)
            .min(track.h);
        let travel = (track.h - thumb_h).max(0.0);
        let frac = (self.scroll_y / max_y).clamp(0.0, 1.0);
        let thumb_y = track.y + travel * frac;
        Some(Rect::new(track.x, thumb_y, track.w, thumb_h))
    }

    /// Handles left-click on the scrollbar thumb or track (supports direct drag & track jump).
    pub fn on_pointer_down(&mut self, viewport: Rect, px: f32, py: f32) -> bool {
        let Some(thumb) = self.thumb_rect(viewport) else {
            return false;
        };
        let hit_track = self.track_hit_rect(viewport);
        if !hit_track.contains(px, py) {
            return false;
        }
        self.dragging_thumb = true;
        self.scrollbar_hovered = true;
        if py >= thumb.y && py <= thumb.bottom() {
            self.drag_grab_offset_y = py - thumb.y;
        } else {
            // Track click: jump thumb center immediately to pointer y
            self.drag_grab_offset_y = thumb.h * 0.5;
            self.apply_thumb_top(viewport, thumb.h, py - self.drag_grab_offset_y);
        }
        true
    }

    /// Handles pointer movement for scrollbar hover highlight and live thumb dragging.
    pub fn on_pointer_move(&mut self, viewport: Rect, px: f32, py: f32) -> bool {
        let hit = self.is_scrollable() && self.track_hit_rect(viewport).contains(px, py);
        let hover_changed = hit != self.scrollbar_hovered;
        self.scrollbar_hovered = hit || self.dragging_thumb;

        if self.dragging_thumb {
            if let Some(thumb) = self.thumb_rect(viewport) {
                self.apply_thumb_top(viewport, thumb.h, py - self.drag_grab_offset_y);
            }
            return true;
        }
        hover_changed
    }

    /// Ends scrollbar thumb drag on pointer release.
    pub fn on_pointer_up(&mut self) {
        self.dragging_thumb = false;
    }

    fn apply_thumb_top(&mut self, viewport: Rect, thumb_h: f32, desired_thumb_y: f32) {
        let track = self.track_rect(viewport);
        let travel = (track.h - thumb_h).max(0.0);
        if travel <= 0.001 {
            self.jump_to(0.0);
            return;
        }
        let frac = ((desired_thumb_y - track.y) / travel).clamp(0.0, 1.0);
        self.jump_to(frac * self.max_scroll());
    }

    /// Draws the thin 6px rounded scrollbar thumb over the right edge of `viewport`.
    pub fn paint_scrollbar(
        &self,
        painter: &mut FramePainter<'_>,
        viewport: Rect,
        palette: &ThemePalette,
    ) {
        let Some(thumb) = self.thumb_rect(viewport) else {
            return;
        };
        let color = if self.dragging_thumb {
            palette.scrollbar_thumb.with_alpha((palette.scrollbar_thumb.a * 2.1).min(0.92))
        } else if self.scrollbar_hovered {
            palette.scrollbar_thumb.with_alpha((palette.scrollbar_thumb.a * 1.65).min(0.75))
        } else {
            palette.scrollbar_thumb
        };
        painter.fill_rounded_rect(thumb, Self::SCROLLBAR_WIDTH * 0.5, color);
    }
}

// ---------------------------------------------------------------------------
// 2. VirtualList & VirtualGrid (O(1) Visible Window Slicing)
// ---------------------------------------------------------------------------

/// Zero-allocation O(1) visible-range calculator for large linear lists (10,000+ rows).
pub struct VirtualList;

impl VirtualList {
    /// Computes the half-open index range `start..end` of visible items (plus `overscan`).
    pub fn visible_range(
        scroll_y: f32,
        viewport_h: f32,
        item_h: f32,
        total_count: usize,
        overscan: usize,
    ) -> Range<usize> {
        if total_count == 0 || viewport_h <= 0.0 || item_h <= 0.0 {
            return 0..0;
        }
        let y = scroll_y.max(0.0);
        let first = (y / item_h).floor() as usize;
        let last_excl = ((y + viewport_h) / item_h).ceil() as usize;
        let start = first.saturating_sub(overscan).min(total_count);
        let end = last_excl.saturating_add(overscan).min(total_count);
        start..end
    }

    #[inline]
    pub fn total_height(item_h: f32, total_count: usize) -> f32 {
        item_h.max(0.0) * (total_count as f32)
    }

    #[inline]
    pub fn item_rect(viewport: Rect, scroll_y: f32, item_h: f32, index: usize) -> Rect {
        Rect::new(
            viewport.x,
            viewport.y + (index as f32) * item_h - scroll_y,
            viewport.w,
            item_h,
        )
    }
}

/// Zero-allocation O(1) visible-range calculator for multi-column card grids (e.g. WallpaperGrid).
pub struct VirtualGrid;

impl VirtualGrid {
    /// Computes how many columns fit in `viewport_w` given minimum card width and horizontal gap.
    pub fn columns(viewport_w: f32, card_min_w: f32, gap_x: f32) -> usize {
        if viewport_w <= 0.0 || card_min_w <= 0.0 {
            return 1;
        }
        let g = gap_x.max(0.0);
        (((viewport_w + g) / (card_min_w + g)).floor() as usize).max(1)
    }

    /// Computes the half-open card index range `start..end` of visible grid cells.
    pub fn visible_range(
        scroll_y: f32,
        viewport_h: f32,
        row_h: f32,
        gap_y: f32,
        cols: usize,
        total_count: usize,
        overscan_rows: usize,
    ) -> Range<usize> {
        if total_count == 0 || viewport_h <= 0.0 || row_h <= 0.0 {
            return 0..0;
        }
        let c = cols.max(1);
        let stride = (row_h + gap_y.max(0.0)).max(1.0);
        let total_rows = total_count.div_ceil(c);
        let y = scroll_y.max(0.0);
        let first_row = (y / stride).floor() as usize;
        let last_row_excl = ((y + viewport_h) / stride).ceil() as usize;
        let start_row = first_row.saturating_sub(overscan_rows).min(total_rows);
        let end_row = last_row_excl.saturating_add(overscan_rows).min(total_rows);
        let start = start_row.saturating_mul(c).min(total_count);
        let end = end_row.saturating_mul(c).min(total_count);
        start..end
    }

    /// Total scrollable content height in DIP for `total_count` cards in `cols` columns.
    pub fn total_height(row_h: f32, gap_y: f32, cols: usize, total_count: usize) -> f32 {
        if total_count == 0 || row_h <= 0.0 {
            return 0.0;
        }
        let c = cols.max(1);
        let rows = total_count.div_ceil(c);
        (rows as f32) * row_h + (rows.saturating_sub(1) as f32) * gap_y.max(0.0)
    }

    /// Computes the exact DIP rectangle of card `index` inside `viewport`.
    pub fn cell_rect(
        viewport: Rect,
        scroll_y: f32,
        cols: usize,
        row_h: f32,
        gap_x: f32,
        gap_y: f32,
        index: usize,
    ) -> Rect {
        let c = cols.max(1);
        let gx = gap_x.max(0.0);
        let gy = gap_y.max(0.0);
        let cell_w = ((viewport.w - gx * ((c - 1) as f32)) / (c as f32)).max(1.0);
        let row = index / c;
        let col = index % c;
        let x = viewport.x + (col as f32) * (cell_w + gx);
        let y = viewport.y + (row as f32) * (row_h + gy) - scroll_y;
        Rect::new(x, y, cell_w, row_h)
    }
}

// ---------------------------------------------------------------------------
// 3. LumeSwitch (1:1 38x20 Capsule Toggle)
// ---------------------------------------------------------------------------

/// 1:1 DeskPilot Lume `38×20` capsule switch with smooth exponential thumb animation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LumeSwitch {
    pub checked: bool,
    pub anim_t: f32,
}

impl Default for LumeSwitch {
    fn default() -> Self {
        Self::new(false)
    }
}

impl LumeSwitch {
    pub const WIDTH: f32 = 38.0;
    pub const HEIGHT: f32 = 20.0;
    pub const THUMB_DIAMETER: f32 = 14.0;
    pub const THUMB_INSET: f32 = 3.0;

    pub const fn new(checked: bool) -> Self {
        Self {
            checked,
            anim_t: if checked { 1.0 } else { 0.0 },
        }
    }

    pub fn set_checked(&mut self, checked: bool) {
        self.checked = checked;
    }

    pub fn set_checked_immediate(&mut self, checked: bool) {
        self.checked = checked;
        self.anim_t = if checked { 1.0 } else { 0.0 };
    }

    /// Toggles `checked` and returns the new boolean value.
    pub fn toggle(&mut self) -> bool {
        self.checked = !self.checked;
        self.checked
    }

    /// Advances thumb transition toward `0.0` (off) or `1.0` (on).
    /// Returns `false` once converged so idle switches consume 0% CPU.
    pub fn step(&mut self, dt_sec: f32) -> bool {
        let target = if self.checked { 1.0 } else { 0.0 };
        let diff = target - self.anim_t;
        if diff.abs() < 0.004 {
            self.anim_t = target;
            return false;
        }
        let alpha = 1.0 - (-18.0 * dt_sec.clamp(0.0, 0.1)).exp();
        self.anim_t = (self.anim_t + diff * alpha).clamp(0.0, 1.0);
        if (target - self.anim_t).abs() < 0.004 {
            self.anim_t = target;
            false
        } else {
            true
        }
    }

    /// Paints the `38×20` capsule switch at `(origin_x, origin_y)` and returns its hit `Rect`.
    pub fn paint(
        &self,
        painter: &mut FramePainter<'_>,
        origin_x: f32,
        origin_y: f32,
        palette: &ThemePalette,
        hovered: bool,
    ) -> Rect {
        let rect = Rect::new(origin_x, origin_y, Self::WIDTH, Self::HEIGHT);
        let t = self.anim_t.clamp(0.0, 1.0);
        let is_light = palette.is_light();

        let (off_bg, on_bg, off_rim, on_rim, off_thumb, on_thumb) = if is_light {
            (
                if hovered {
                    Color::from_rgb(0xC5, 0xCF, 0xDE)
                } else {
                    Color::from_rgb(0xD2, 0xDB, 0xE8)
                },
                if hovered {
                    palette.accent.lerp(Color::WHITE, 0.12)
                } else {
                    palette.accent
                },
                Color::from_rgba(15, 23, 42, 28),
                palette.accent_fg.with_alpha(0.45),
                Color::WHITE,
                Color::WHITE,
            )
        } else {
            (
                if hovered {
                    Color::from_rgb(0x36, 0x3D, 0x4E)
                } else {
                    Color::from_rgb(0x2B, 0x31, 0x40)
                },
                if hovered {
                    palette.accent.lerp(Color::WHITE, 0.14)
                } else {
                    palette.accent
                },
                Color::from_rgba(255, 255, 255, 36),
                palette.accent_fg.with_alpha(0.65),
                Color::from_rgb(0xE2, 0xE8, 0xF0),
                Color::WHITE,
            )
        };

        let track_color = off_bg.lerp(on_bg, t);
        let radius = Self::HEIGHT * 0.5;
        painter.fill_rounded_rect(rect, radius, track_color);
        painter.stroke_rounded_rect(rect, radius, off_rim.lerp(on_rim, t), 1.0);

        let thumb_r = Self::THUMB_DIAMETER * 0.5;
        let left_cx = rect.x + Self::THUMB_INSET + thumb_r;
        let right_cx = rect.right() - Self::THUMB_INSET - thumb_r;
        let cx = left_cx + (right_cx - left_cx) * t;
        let cy = rect.center_y();
        let thumb_color = off_thumb.lerp(on_thumb, t);

        // Soft elevation shadow + crisp white knob
        painter.fill_circle(cx, cy + 0.85, thumb_r, Color::BLACK.with_alpha(0.24));
        painter.fill_circle(cx, cy, thumb_r, thumb_color);
        rect
    }
}

// ---------------------------------------------------------------------------
// 4. LumeSlider (1:1 4px Track + 14px Circular Thumb)
// ---------------------------------------------------------------------------

/// 1:1 DeskPilot Lume horizontal slider (`4px` rounded track + `14px` circular thumb).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LumeSlider {
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub value: f32,
    pub dragging: bool,
    pub hovered: bool,
}

impl LumeSlider {
    pub const TRACK_HEIGHT: f32 = 4.0;
    pub const THUMB_DIAMETER: f32 = 14.0;
    pub const THUMB_RADIUS: f32 = 7.0;

    pub fn new(min: f32, max: f32, step: f32, value: f32) -> Self {
        let hi = if max < min { min } else { max };
        let mut s = Self {
            min,
            max: hi,
            step: step.max(0.0),
            value: min,
            dragging: false,
            hovered: false,
        };
        s.set_value(value);
        s
    }

    /// Snaps `v` to `step` (if `step > 0`) and clamps to `[min, max]`.
    pub fn snap_value(&self, v: f32) -> f32 {
        let clamped = v.clamp(self.min, self.max);
        if self.step > 0.0 && (self.max - self.min) > 0.0 {
            let steps = ((clamped - self.min) / self.step).round();
            (self.min + steps * self.step).clamp(self.min, self.max)
        } else {
            clamped
        }
    }

    pub fn set_value(&mut self, v: f32) {
        self.value = self.snap_value(v);
    }

    /// Returns normalized progress in `[0.0, 1.0]`.
    pub fn fraction(&self) -> f32 {
        let span = self.max - self.min;
        if span <= 1e-6 {
            0.0
        } else {
            ((self.value - self.min) / span).clamp(0.0, 1.0)
        }
    }

    fn track_bounds(rect: Rect) -> (f32, f32) {
        let pad = Self::THUMB_RADIUS;
        let left = rect.x + pad;
        let right = (rect.right() - pad).max(left);
        (left, right)
    }

    pub fn thumb_center(&self, rect: Rect) -> (f32, f32) {
        let (left, right) = Self::track_bounds(rect);
        let cx = left + (right - left) * self.fraction();
        (cx, rect.center_y())
    }

    fn update_from_x(&mut self, rect: Rect, px: f32) -> bool {
        let (left, right) = Self::track_bounds(rect);
        let span = right - left;
        let frac = if span <= 1e-4 {
            0.0
        } else {
            ((px - left) / span).clamp(0.0, 1.0)
        };
        let next = self.snap_value(self.min + frac * (self.max - self.min));
        let changed = (next - self.value).abs() > 1e-5;
        self.value = next;
        changed
    }

    /// Begins slider dragging when `(px, py)` hits `rect`. Returns `true` if captured.
    pub fn on_pointer_down(&mut self, rect: Rect, px: f32, py: f32) -> bool {
        if !rect.contains(px, py) {
            return false;
        }
        self.dragging = true;
        self.hovered = true;
        self.update_from_x(rect, px);
        true
    }

    /// Updates hover state and live value while dragging. Returns `true` if visual/value changed.
    pub fn on_pointer_move(&mut self, rect: Rect, px: f32, py: f32) -> bool {
        let was_hovered = self.hovered;
        self.hovered = self.dragging || rect.contains(px, py);
        if self.dragging {
            let _ = self.update_from_x(rect, px);
            return true;
        }
        self.hovered != was_hovered
    }

    /// Ends dragging. Returns `true` if slider was actively being dragged.
    pub fn on_pointer_up(&mut self) -> bool {
        let was = self.dragging;
        self.dragging = false;
        was
    }

    pub fn paint(&self, painter: &mut FramePainter<'_>, rect: Rect, palette: &ThemePalette) {
        if rect.is_empty() {
            return;
        }
        let (left, right) = Self::track_bounds(rect);
        let track_w = (right - left).max(0.0);
        let track_y = rect.center_y() - Self::TRACK_HEIGHT * 0.5;
        let track_r = Self::TRACK_HEIGHT * 0.5;

        let is_light = palette.is_light();

        // Background track
        let base_track = if is_light {
            Color::from_rgb(0xD8, 0xE0, 0xEC)
        } else {
            Color::from_rgba(255, 255, 255, 42)
        };
        let track_rect = Rect::new(left, track_y, track_w, Self::TRACK_HEIGHT);
        painter.fill_rounded_rect(track_rect, track_r, base_track);

        // Active filled left portion in palette.accent
        let active_col = if self.dragging || self.hovered {
            palette.accent.lerp(Color::WHITE, 0.10)
        } else {
            palette.accent
        };
        let active_w = track_w * self.fraction();
        if active_w > 0.5 {
            let active_rect = Rect::new(left, track_y, active_w, Self::TRACK_HEIGHT);
            painter.fill_rounded_rect(active_rect, track_r, active_col);
        }

        // Thumb + accent hover halo & crisp accent ring
        let (cx, cy) = self.thumb_center(rect);
        if self.dragging {
            painter.fill_circle(cx, cy, Self::THUMB_RADIUS + 4.5, palette.accent.with_alpha(0.24));
        } else if self.hovered {
            painter.fill_circle(cx, cy, Self::THUMB_RADIUS + 3.5, palette.accent.with_alpha(0.16));
        }
        painter.fill_circle(cx, cy + 0.9, Self::THUMB_RADIUS, Color::BLACK.with_alpha(0.26));
        painter.fill_circle(cx, cy, Self::THUMB_RADIUS, Color::WHITE);
        let ring = if self.dragging || self.hovered {
            palette.accent
        } else {
            palette.accent.with_alpha(if is_light { 0.72 } else { 0.85 })
        };
        painter.stroke_circle(cx, cy, Self::THUMB_RADIUS, ring, 1.5);
    }
}

// ---------------------------------------------------------------------------
// 5. LumeButton (5 Variants + Rounded/Pill + Hover/Pressed)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Ghost,
    PillAccent,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ButtonState {
    pub hovered: bool,
    pub pressed: bool,
    pub disabled: bool,
}

pub struct LumeButton;

impl LumeButton {
    /// Paints a DeskPilot Lume button with centered DirectWrite text.
    pub fn paint(
        painter: &mut FramePainter<'_>,
        rect: Rect,
        label: &str,
        variant: ButtonVariant,
        pill: bool,
        state: ButtonState,
        palette: &ThemePalette,
    ) {
        Self::paint_with_font(painter, rect, label, variant, pill, state, palette, 12.5);
    }

    pub fn paint_with_font(
        painter: &mut FramePainter<'_>,
        rect: Rect,
        label: &str,
        variant: ButtonVariant,
        pill: bool,
        state: ButtonState,
        palette: &ThemePalette,
        font_size: f32,
    ) {
        if rect.is_empty() {
            return;
        }
        let radius = if pill || matches!(variant, ButtonVariant::PillAccent) {
            rect.h * 0.5
        } else {
            10.0_f32.min(rect.h * 0.5)
        };
        let is_light = palette.is_light();

        let (mut bg, mut border, mut fg, weight) = match variant {
            ButtonVariant::Primary => {
                let fill = if state.pressed && !state.disabled {
                    palette.accent.lerp(Color::BLACK, 0.16)
                } else if state.hovered && !state.disabled {
                    palette.accent.lerp(Color::WHITE, 0.12)
                } else {
                    palette.accent
                };
                let rim = if is_light {
                    palette.accent_fg.with_alpha(0.35)
                } else {
                    Color::WHITE.with_alpha(if state.hovered && !state.disabled {
                        0.28
                    } else {
                        0.18
                    })
                };
                (fill, rim, Color::WHITE, FontWeight::SemiBold)
            }
            ButtonVariant::Secondary => {
                if is_light {
                    let fill = if state.pressed && !state.disabled {
                        Color::from_rgb(0xE3, 0xEA, 0xF5)
                    } else if state.hovered && !state.disabled {
                        Color::from_rgb(0xF4, 0xF7, 0xFC)
                    } else {
                        Color::WHITE
                    };
                    let rim = if state.hovered && !state.disabled {
                        Color::from_rgb(0xB8, 0xC7, 0xDC)
                    } else {
                        palette.card_rim
                    };
                    (fill, rim, palette.fg_primary, FontWeight::Medium)
                } else {
                    let fill = if state.pressed && !state.disabled {
                        palette.inner_card_bg
                    } else if state.hovered && !state.disabled {
                        palette.control_hover_bg
                    } else {
                        palette.control_bg
                    };
                    let rim = Color::WHITE.with_alpha(if state.hovered && !state.disabled {
                        0.24
                    } else {
                        0.13
                    });
                    (fill, rim, palette.fg_primary, FontWeight::Medium)
                }
            }
            ButtonVariant::Ghost => {
                let fill = if state.pressed && !state.disabled {
                    if is_light {
                        Color::from_rgba(15, 23, 42, 24)
                    } else {
                        Color::from_rgba(255, 255, 255, 26)
                    }
                } else if state.hovered && !state.disabled {
                    if is_light {
                        Color::from_rgba(15, 23, 42, 14)
                    } else {
                        Color::from_rgba(255, 255, 255, 16)
                    }
                } else {
                    Color::TRANSPARENT
                };
                let text_col = if state.hovered && !state.disabled {
                    palette.fg_primary
                } else {
                    palette.fg_secondary
                };
                (fill, Color::TRANSPARENT, text_col, FontWeight::Medium)
            }
            ButtonVariant::PillAccent => {
                let fill_alpha = if state.pressed && !state.disabled {
                    if is_light { 0.22 } else { 0.30 }
                } else if state.hovered && !state.disabled {
                    if is_light { 0.16 } else { 0.24 }
                } else if is_light {
                    0.10
                } else {
                    0.16
                };
                let rim_alpha = if state.hovered && !state.disabled {
                    if is_light { 0.45 } else { 0.56 }
                } else if is_light {
                    0.26
                } else {
                    0.34
                };
                let text_col = if is_light {
                    palette.accent_fg
                } else if state.hovered && !state.disabled {
                    Color::WHITE
                } else {
                    palette.accent_fg.lerp(Color::WHITE, 0.22)
                };
                (
                    palette.accent.with_alpha(fill_alpha),
                    palette.accent.with_alpha(rim_alpha),
                    text_col,
                    FontWeight::SemiBold,
                )
            }
            ButtonVariant::Danger => {
                if is_light {
                    let fill = if state.pressed && !state.disabled {
                        Color::from_rgb(0xF6, 0xDF, 0xDF)
                    } else if state.hovered && !state.disabled {
                        Color::from_rgb(0xFA, 0xEB, 0xEB)
                    } else {
                        Color::from_rgb(0xFD, 0xF5, 0xF5)
                    };
                    let rim = Color::from_rgb(205, 55, 55).with_alpha(
                        if state.hovered && !state.disabled { 0.50 } else { 0.32 },
                    );
                    (fill, rim, Color::from_rgb(0xB9, 0x1C, 0x1C), FontWeight::SemiBold)
                } else {
                    let fill = if state.pressed && !state.disabled {
                        Color::from_rgb(220, 68, 68).with_alpha(0.14)
                    } else if state.hovered && !state.disabled {
                        Color::from_rgb(220, 68, 68).with_alpha(0.22)
                    } else {
                        Color::from_rgb(220, 68, 68).with_alpha(0.11)
                    };
                    let rim = Color::from_rgb(239, 98, 98).with_alpha(
                        if state.hovered && !state.disabled { 0.60 } else { 0.36 },
                    );
                    let text_col = if state.hovered && !state.disabled {
                        Color::from_rgb(0xFE, 0xCA, 0xCA)
                    } else {
                        Color::from_rgb(0xF8, 0xA8, 0xA8)
                    };
                    (fill, rim, text_col, FontWeight::SemiBold)
                }
            }
        };

        if state.disabled {
            bg = bg.with_alpha(bg.a * 0.48);
            border = border.with_alpha(border.a * 0.52);
            fg = fg.with_alpha((fg.a * 0.64).max(0.55));
        }

        if bg.a > 0.0 {
            if matches!(variant, ButtonVariant::Primary) && !state.disabled {
                let top = bg.lerp(Color::WHITE, if state.pressed { 0.02 } else { 0.11 });
                let bot = bg.lerp(Color::BLACK, if state.pressed { 0.08 } else { 0.09 });
                let stops = [(0.0, top), (1.0, bot)];
                painter.fill_rounded_rect_vgradient(rect, radius, &stops);
                painter.draw_top_specular_line(rect, radius, Color::WHITE.with_alpha(0.32));
            } else {
                painter.fill_rounded_rect(rect, radius, bg);
            }
        }
        if border.a > 0.0 {
            painter.stroke_rounded_rect(rect, radius, border, 1.0);
        }

        if !label.is_empty() {
            let pad_x = if rect.w < 36.0 {
                2.0
            } else if rect.w < 68.0 {
                4.0
            } else {
                8.0
            };
            let style = TextStyle::new(font_size)
                .with_weight(weight)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center)
                .with_wrap(false)
                .with_ellipsis(rect.w >= 36.0);
            painter.draw_text(label, rect.inset(pad_x, 0.0), style, fg);
        }
    }
}

// ---------------------------------------------------------------------------
// 6. LumeCard (16px Outer / 12px Inner + Diagonal Glass Rim)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardLevel {
    Outer,
    Inner,
}

pub struct LumeCard;

impl LumeCard {
    pub const OUTER_RADIUS: f32 = 16.0;
    pub const INNER_RADIUS: f32 = 12.0;

    /// Paints a DeskPilot Lume card matching `CornerRadius = 16` (`Outer`) or `12` (`Inner`),
    /// with diagonal `lume_glass` rim highlights and subtle hover lift.
    pub fn paint(
        painter: &mut FramePainter<'_>,
        rect: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
        level: CardLevel,
        hovered: bool,
    ) {
        if rect.is_empty() {
            return;
        }
        let (radius, base_bg) = match level {
            CardLevel::Outer => (Self::OUTER_RADIUS, palette.card_bg),
            CardLevel::Inner => (Self::INNER_RADIUS, palette.inner_card_bg),
        };
        let fill = if hovered {
            if mode.is_light() {
                base_bg.lerp(palette.accent, 0.025)
            } else {
                base_bg.lerp(Color::WHITE, 0.032)
            }
        } else {
            base_bg
        };

        if mode.is_light() && matches!(level, CardLevel::Outer) {
            painter.draw_card_shadow(rect, radius, palette.shadow_color.with_alpha(0.08));
        }

        painter.fill_rounded_rect(rect, radius, fill);

        // Delicate 1px specular top-edge sheen in dark & liquid-glass themes
        if !mode.is_light() {
            let sheen_alpha = match (mode, level, hovered) {
                (ThemeMode::LumeGlass, CardLevel::Outer, true) => 0.34,
                (ThemeMode::LumeGlass, CardLevel::Outer, false) => 0.24,
                (ThemeMode::LumeGlass, CardLevel::Inner, true) => 0.22,
                (ThemeMode::LumeGlass, CardLevel::Inner, false) => 0.14,
                (_, CardLevel::Outer, true) => 0.20,
                (_, CardLevel::Outer, false) => 0.13,
                (_, CardLevel::Inner, true) => 0.15,
                (_, CardLevel::Inner, false) => 0.09,
            };
            painter.draw_top_specular_line(rect, radius, Color::WHITE.with_alpha(sheen_alpha));
        }

        match level {
            CardLevel::Outer => {
                let stops = ThemePalette::card_rim_stops(mode);
                if hovered {
                    let boosted: [(f32, Color); 3] = [
                        (stops[0].0, stops[0].1.lerp(palette.accent_fg, 0.32)),
                        (stops[1].0, stops[1].1.lerp(palette.accent, 0.26)),
                        (stops[2].0, stops[2].1.lerp(palette.accent_fg, 0.24)),
                    ];
                    painter.stroke_rounded_rect_diag_gradient(rect, radius, &boosted, 1.0);
                } else {
                    painter.stroke_rounded_rect_diag_gradient(rect, radius, &stops, 1.0);
                }
            }
            CardLevel::Inner => {
                let rim = if hovered {
                    palette.card_rim.lerp(palette.accent_fg, 0.38)
                } else {
                    palette.card_rim
                };
                painter.stroke_rounded_rect(rect, radius, rim, 1.0);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 7. DropdownState (Trigger + Unclipped Overlay Popup)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropdownEvent {
    None,
    Opened,
    Closed,
    Selected(usize),
}

/// Two-pass dropdown control: draw [`Self::paint_trigger`] inside your content layout and
/// [`Self::paint_overlay`] at the top overlay pass so popups are never clipped by `ScrollView`.
#[derive(Debug, Clone)]
pub struct DropdownState {
    pub options: Vec<String>,
    pub selected: usize,
    pub open: bool,
    pub hovered_index: Option<usize>,
    pub trigger_hovered: bool,
    pub trigger_rect: Rect,
}

impl DropdownState {
    pub const ITEM_HEIGHT: f32 = 32.0;
    pub const POPUP_PAD: f32 = 4.0;
    pub const POPUP_GAP: f32 = 4.0;
    pub const POPUP_RADIUS: f32 = 12.0;
    pub const MAX_VISIBLE_ITEMS: usize = 8;

    pub fn new(options: Vec<String>, selected: usize) -> Self {
        let clamped = if options.is_empty() {
            0
        } else {
            selected.min(options.len() - 1)
        };
        Self {
            options,
            selected: clamped,
            open: false,
            hovered_index: None,
            trigger_hovered: false,
            trigger_rect: Rect::ZERO,
        }
    }

    pub fn selected_label(&self) -> &str {
        self.options
            .get(self.selected)
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn toggle(&mut self) {
        if self.options.is_empty() {
            self.open = false;
            return;
        }
        self.open = !self.open;
        self.hovered_index = if self.open { Some(self.selected) } else { None };
    }

    pub fn close(&mut self) {
        self.open = false;
        self.hovered_index = None;
    }

    /// Computes the floating popup rectangle, automatically flipping upward if needed to stay
    /// inside `viewport_bounds`.
    pub fn popup_rect(&self, viewport_bounds: Rect) -> Rect {
        if self.options.is_empty() || self.trigger_rect.is_empty() {
            return Rect::ZERO;
        }
        let visible_count = self.options.len().min(Self::MAX_VISIBLE_ITEMS);
        let h = (visible_count as f32) * Self::ITEM_HEIGHT + Self::POPUP_PAD * 2.0;
        let w = self.trigger_rect.w.max(120.0);
        let below_y = self.trigger_rect.bottom() + Self::POPUP_GAP;
        let y = if below_y + h <= viewport_bounds.bottom() || self.trigger_rect.y - Self::POPUP_GAP - h < viewport_bounds.y {
            below_y
        } else {
            self.trigger_rect.y - Self::POPUP_GAP - h
        };
        let x = self
            .trigger_rect
            .x
            .min((viewport_bounds.right() - w).max(viewport_bounds.x));
        Rect::new(x, y, w, h)
    }

    fn hit_option_index(&self, popup: Rect, px: f32, py: f32) -> Option<usize> {
        if !popup.contains(px, py) {
            return None;
        }
        let rel_y = py - (popup.y + Self::POPUP_PAD);
        if rel_y < 0.0 {
            return None;
        }
        let idx = (rel_y / Self::ITEM_HEIGHT).floor() as usize;
        let max_vis = self.options.len().min(Self::MAX_VISIBLE_ITEMS);
        if idx < max_vis {
            Some(idx)
        } else {
            None
        }
    }

    /// Handles left-click across trigger, popup options, and outside backdrop dismissal.
    pub fn on_pointer_down(&mut self, viewport_bounds: Rect, px: f32, py: f32) -> DropdownEvent {
        if self.open {
            let popup = self.popup_rect(viewport_bounds);
            if let Some(idx) = self.hit_option_index(popup, px, py) {
                self.selected = idx;
                self.close();
                return DropdownEvent::Selected(idx);
            }
            self.close();
            return DropdownEvent::Closed;
        }

        if self.trigger_rect.contains(px, py) && !self.options.is_empty() {
            self.open = true;
            self.hovered_index = Some(self.selected);
            return DropdownEvent::Opened;
        }
        DropdownEvent::None
    }

    /// Updates trigger & option hover highlights. Returns `true` if hover state changed.
    pub fn on_pointer_move(&mut self, viewport_bounds: Rect, px: f32, py: f32) -> bool {
        let prev_trig = self.trigger_hovered;
        let prev_item = self.hovered_index;
        self.trigger_hovered = self.trigger_rect.contains(px, py);
        if self.open {
            let popup = self.popup_rect(viewport_bounds);
            self.hovered_index = self.hit_option_index(popup, px, py);
        } else {
            self.hovered_index = None;
        }
        prev_trig != self.trigger_hovered || prev_item != self.hovered_index
    }

    /// Handles keyboard navigation (`Up`, `Down`, `Enter`, `Space`, `Escape`) while open.
    pub fn on_key_down(&mut self, vk: u16) -> DropdownEvent {
        if !self.open || self.options.is_empty() {
            return DropdownEvent::None;
        }
        let max_vis = self.options.len().min(Self::MAX_VISIBLE_ITEMS);
        match vk {
            v if v == VK_ESCAPE.0 => {
                self.close();
                DropdownEvent::Closed
            }
            v if v == VK_UP.0 => {
                let cur = self.hovered_index.unwrap_or(self.selected);
                self.hovered_index = Some(cur.saturating_sub(1));
                DropdownEvent::None
            }
            v if v == VK_DOWN.0 => {
                let cur = self.hovered_index.unwrap_or(self.selected);
                self.hovered_index = Some((cur + 1).min(max_vis.saturating_sub(1)));
                DropdownEvent::None
            }
            v if v == VK_RETURN.0 || v == VK_SPACE.0 => {
                let pick = self.hovered_index.unwrap_or(self.selected).min(max_vis - 1);
                self.selected = pick;
                self.close();
                DropdownEvent::Selected(pick)
            }
            _ => DropdownEvent::None,
        }
    }

    /// Paints the dropdown trigger button and records `self.trigger_rect` for overlay placement.
    pub fn paint_trigger(
        &mut self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        palette: &ThemePalette,
    ) {
        self.trigger_rect = rect;
        if rect.is_empty() {
            return;
        }
        let radius = 10.0_f32.min(rect.h * 0.5);
        let bg = if self.open || self.trigger_hovered {
            palette.control_hover_bg
        } else {
            palette.control_bg
        };
        let border = if self.open {
            palette.input_focus_border
        } else {
            palette.card_rim
        };
        painter.fill_rounded_rect(rect, radius, bg);
        painter.stroke_rounded_rect(rect, radius, border, if self.open { 1.25 } else { 1.0 });

        let text_rect = Rect::new(rect.x + 10.0, rect.y, (rect.w - 30.0).max(0.0), rect.h);
        let style = TextStyle::new(12.5)
            .with_weight(FontWeight::Medium)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_ellipsis(true);
        painter.draw_text(self.selected_label(), text_rect, style, palette.fg_primary);

        // Crisp chevron indicator (flips upward when open)
        let cx = rect.right() - 14.0;
        let cy = rect.center_y();
        let dir = if self.open { -1.0 } else { 1.0 };
        let pts = [
            (cx - 4.0, cy - 2.0 * dir),
            (cx, cy + 2.0 * dir),
            (cx + 4.0, cy - 2.0 * dir),
        ];
        painter.draw_polyline(&pts, false, palette.fg_secondary, 1.5);
    }

    /// Paints the floating glass option popup on the top-most overlay layer (never clipped by `ScrollView`).
    pub fn paint_overlay(
        &self,
        painter: &mut FramePainter<'_>,
        viewport_bounds: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        if !self.open || self.options.is_empty() {
            return;
        }
        let popup = self.popup_rect(viewport_bounds);
        if popup.is_empty() {
            return;
        }

        painter.draw_soft_shadow(popup, Self::POPUP_RADIUS, palette.shadow_color, 14.0, 4.0);
        let bg = if mode.is_translucent() {
            palette.card_bg.with_alpha(0.95)
        } else {
            palette.card_bg
        };
        painter.fill_rounded_rect(popup, Self::POPUP_RADIUS, bg);
        let stops = ThemePalette::card_rim_stops(mode);
        painter.stroke_rounded_rect_diag_gradient(popup, Self::POPUP_RADIUS, &stops, 1.0);

        let visible_count = self.options.len().min(Self::MAX_VISIBLE_ITEMS);
        let text_style = TextStyle::new(12.5)
            .with_weight(FontWeight::Regular)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_ellipsis(true);

        for i in 0..visible_count {
            let item_rect = Rect::new(
                popup.x + Self::POPUP_PAD,
                popup.y + Self::POPUP_PAD + (i as f32) * Self::ITEM_HEIGHT,
                (popup.w - Self::POPUP_PAD * 2.0).max(0.0),
                Self::ITEM_HEIGHT,
            );
            let is_selected = i == self.selected;
            let is_hovered = self.hovered_index == Some(i);

            if is_hovered {
                painter.fill_rounded_rect(item_rect, 8.0, palette.control_hover_bg);
            } else if is_selected {
                let sel_bg = if mode.is_light() {
                    Color::from_rgba(24, 25, 29, 18)
                } else {
                    Color::from_rgba(255, 255, 255, 24)
                };
                painter.fill_rounded_rect(item_rect, 8.0, sel_bg);
            }

            let label_rect = Rect::new(
                item_rect.x + 10.0,
                item_rect.y,
                (item_rect.w - 30.0).max(0.0),
                item_rect.h,
            );
            let label_color = if is_selected {
                palette.fg_primary
            } else {
                palette.fg_secondary
            };
            painter.draw_text(&self.options[i], label_rect, text_style, label_color);

            if is_selected {
                let cx = item_rect.right() - 14.0;
                let cy = item_rect.center_y();
                let check = [
                    (cx - 4.0, cy),
                    (cx - 1.0, cy + 3.0),
                    (cx + 4.5, cy - 3.0),
                ];
                painter.draw_polyline(&check, false, palette.fg_primary, 1.6);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 8. ModalState & ToastHost
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalAction {
    None,
    Confirmed,
    Cancelled,
}

/// Centered Lume glass confirmation/alert modal dialog with dark scrim backdrop.
#[derive(Debug, Clone, Default)]
pub struct ModalState {
    pub open: bool,
    pub title: String,
    pub body: String,
    pub confirm_label: String,
    pub cancel_label: String,
    pub danger_confirm: bool,
    pub hovered_confirm: bool,
    pub hovered_cancel: bool,
}

impl ModalState {
    pub const CARD_W: f32 = 420.0;
    pub const CARD_H: f32 = 196.0;
    pub const BTN_W: f32 = 96.0;
    pub const BTN_H: f32 = 34.0;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn show(
        &mut self,
        title: impl Into<String>,
        body: impl Into<String>,
        confirm_label: impl Into<String>,
        cancel_label: impl Into<String>,
        danger_confirm: bool,
    ) {
        self.open = true;
        self.title = title.into();
        self.body = body.into();
        self.confirm_label = confirm_label.into();
        self.cancel_label = cancel_label.into();
        self.danger_confirm = danger_confirm;
        self.hovered_confirm = false;
        self.hovered_cancel = false;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.hovered_confirm = false;
        self.hovered_cancel = false;
    }

    /// Computes `(card_rect, cancel_btn_rect, confirm_btn_rect)` centered inside `viewport`.
    pub fn layout_rects(&self, viewport: Rect) -> (Rect, Rect, Rect) {
        let cw = Self::CARD_W.min((viewport.w - 40.0).max(260.0));
        let ch = Self::CARD_H.min((viewport.h - 40.0).max(150.0));
        let card = Rect::new(
            viewport.center_x() - cw * 0.5,
            viewport.center_y() - ch * 0.5,
            cw,
            ch,
        );
        let btn_y = card.bottom() - 20.0 - Self::BTN_H;
        let confirm = Rect::new(card.right() - 20.0 - Self::BTN_W, btn_y, Self::BTN_W, Self::BTN_H);
        let cancel = Rect::new(confirm.x - 10.0 - Self::BTN_W, btn_y, Self::BTN_W, Self::BTN_H);
        (card, cancel, confirm)
    }

    pub fn on_pointer_move(&mut self, viewport: Rect, px: f32, py: f32) -> bool {
        if !self.open {
            return false;
        }
        let (_, cancel, confirm) = self.layout_rects(viewport);
        let hc = confirm.contains(px, py);
        let hx = cancel.contains(px, py);
        let changed = hc != self.hovered_confirm || hx != self.hovered_cancel;
        self.hovered_confirm = hc;
        self.hovered_cancel = hx;
        changed
    }

    /// Handles click inside modal buttons or dark scrim backdrop.
    pub fn on_pointer_down(&mut self, viewport: Rect, px: f32, py: f32) -> ModalAction {
        if !self.open {
            return ModalAction::None;
        }
        let (card, cancel, confirm) = self.layout_rects(viewport);
        if confirm.contains(px, py) {
            self.close();
            return ModalAction::Confirmed;
        }
        if cancel.contains(px, py) || !card.contains(px, py) {
            self.close();
            return ModalAction::Cancelled;
        }
        ModalAction::None
    }

    /// Handles `Escape` (cancel) and `Enter` (confirm) while open.
    pub fn on_key_down(&mut self, vk: u16) -> ModalAction {
        if !self.open {
            return ModalAction::None;
        }
        if vk == VK_ESCAPE.0 {
            self.close();
            ModalAction::Cancelled
        } else if vk == VK_RETURN.0 {
            self.close();
            ModalAction::Confirmed
        } else {
            ModalAction::None
        }
    }

    pub fn paint(
        &self,
        painter: &mut FramePainter<'_>,
        viewport: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        if !self.open || viewport.is_empty() {
            return;
        }
        // Semi-transparent backdrop scrim
        painter.fill_rect(viewport, Color::BLACK.with_alpha(0.48));

        let (card, cancel, confirm) = self.layout_rects(viewport);
        painter.draw_soft_shadow(card, LumeCard::OUTER_RADIUS, palette.shadow_color, 20.0, 6.0);
        LumeCard::paint(painter, card, mode, palette, CardLevel::Outer, false);

        // Title
        let title_rect = Rect::new(card.x + 22.0, card.y + 18.0, (card.w - 44.0).max(0.0), 26.0);
        let title_style = TextStyle::new(15.5)
            .with_weight(FontWeight::SemiBold)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_ellipsis(true);
        painter.draw_text(&self.title, title_rect, title_style, palette.fg_primary);

        // Body
        let body_rect = Rect::new(
            card.x + 22.0,
            title_rect.bottom() + 8.0,
            (card.w - 44.0).max(0.0),
            (cancel.y - title_rect.bottom() - 20.0).max(0.0),
        );
        let body_style = TextStyle::new(13.0)
            .with_weight(FontWeight::Regular)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Top)
            .with_wrap(true)
            .with_ellipsis(true);
        painter.draw_text(&self.body, body_rect, body_style, palette.fg_secondary);

        // Action buttons
        if !self.cancel_label.is_empty() {
            LumeButton::paint(
                painter,
                cancel,
                &self.cancel_label,
                ButtonVariant::Secondary,
                false,
                ButtonState {
                    hovered: self.hovered_cancel,
                    ..Default::default()
                },
                palette,
            );
        }
        let confirm_variant = if self.danger_confirm {
            ButtonVariant::Danger
        } else {
            ButtonVariant::Primary
        };
        LumeButton::paint(
            painter,
            confirm,
            &self.confirm_label,
            confirm_variant,
            false,
            ButtonState {
                hovered: self.hovered_confirm,
                ..Default::default()
            },
            palette,
        );
    }
}

/// Semantic accent level for [`ToastHost`] notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

/// Single toast entry managed by [`ToastHost`].
#[derive(Debug, Clone)]
pub struct ToastItem {
    pub message: String,
    pub kind: ToastKind,
    pub elapsed_sec: f32,
    pub duration_sec: f32,
}

impl ToastItem {
    pub const FADE_IN_SEC: f32 = 0.18;
    pub const FADE_OUT_SEC: f32 = 0.30;

    /// Smooth fade-in and fade-out opacity in `[0.0, 1.0]`.
    pub fn opacity(&self) -> f32 {
        if self.duration_sec <= 0.0 || self.elapsed_sec >= self.duration_sec {
            return 0.0;
        }
        let fade_in = (self.elapsed_sec / Self::FADE_IN_SEC).clamp(0.0, 1.0);
        let remaining = (self.duration_sec - self.elapsed_sec).max(0.0);
        let fade_out = (remaining / Self::FADE_OUT_SEC).clamp(0.0, 1.0);
        fade_in.min(fade_out)
    }
}

/// Bottom-right stacked glass pill notification host (`2.8s` auto-expiry, 0 wakeups when empty).
#[derive(Debug, Clone, Default)]
pub struct ToastHost {
    pub items: Vec<ToastItem>,
}

impl ToastHost {
    pub const DEFAULT_DURATION_SEC: f32 = 2.8;
    pub const MAX_TOASTS: usize = 5;
    pub const PILL_HEIGHT: f32 = 38.0;
    pub const PILL_GAP: f32 = 8.0;
    pub const MARGIN: f32 = 20.0;

    pub const fn new() -> Self {
        Self { items: Vec::new() }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn push(&mut self, message: impl Into<String>, kind: ToastKind) {
        self.push_with_duration(message, kind, Self::DEFAULT_DURATION_SEC);
    }

    pub fn push_with_duration(
        &mut self,
        message: impl Into<String>,
        kind: ToastKind,
        duration_sec: f32,
    ) {
        if self.items.len() >= Self::MAX_TOASTS {
            self.items.remove(0);
        }
        self.items.push(ToastItem {
            message: message.into(),
            kind,
            elapsed_sec: 0.0,
            duration_sec: duration_sec.max(0.2),
        });
    }

    /// Advances all active toast timers and drops expired items.
    ///
    /// Returns `false` immediately when the queue is already empty (0 wakeups at rest).
    pub fn step(&mut self, dt_sec: f32) -> bool {
        if self.items.is_empty() {
            return false;
        }
        let dt = dt_sec.max(0.0);
        for item in &mut self.items {
            item.elapsed_sec += dt;
        }
        let before = self.items.len();
        self.items.retain(|item| item.elapsed_sec < item.duration_sec);
        let removed_any = self.items.len() != before;
        !self.items.is_empty() || removed_any
    }

    /// Paints stacked glass pill notifications anchored to the bottom-right corner of `viewport`.
    pub fn paint(
        &self,
        painter: &mut FramePainter<'_>,
        viewport: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        if self.items.is_empty() || viewport.is_empty() {
            return;
        }
        let style = TextStyle::new(12.5)
            .with_weight(FontWeight::Medium)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_ellipsis(true);

        let mut bottom_y = viewport.bottom() - Self::MARGIN;
        let max_pill_w = (viewport.w - Self::MARGIN * 2.0).clamp(160.0, 380.0);

        for item in self.items.iter().rev() {
            let alpha = item.opacity();
            if alpha <= 0.005 {
                continue;
            }
            let metrics = painter.measure_text(&item.message, style, max_pill_w - 44.0, Self::PILL_HEIGHT);
            let pill_w = (metrics.width + 46.0).clamp(140.0, max_pill_w);
            let slide_y = (1.0 - alpha) * 6.0;
            let pill_rect = Rect::new(
                viewport.right() - Self::MARGIN - pill_w,
                bottom_y - Self::PILL_HEIGHT + slide_y,
                pill_w,
                Self::PILL_HEIGHT,
            );
            let radius = Self::PILL_HEIGHT * 0.5;

            painter.draw_soft_shadow(
                pill_rect,
                radius,
                palette.shadow_color.with_alpha(palette.shadow_color.a * alpha),
                12.0,
                3.0,
            );
            let bg_alpha = if mode.is_translucent() { 0.92 } else { 0.98 } * alpha;
            painter.fill_rounded_rect(pill_rect, radius, palette.card_bg.with_alpha(bg_alpha));
            painter.stroke_rounded_rect(
                pill_rect,
                radius,
                palette.card_rim.with_alpha(palette.card_rim.a * alpha),
                1.0,
            );

            let dot_color = match item.kind {
                ToastKind::Info => {
                    if mode.is_light() {
                        Color::from_rgb(0x3F, 0x42, 0x4A)
                    } else {
                        Color::from_rgb(0xD4, 0xD8, 0xE2)
                    }
                }
                ToastKind::Success => {
                    if mode.is_light() {
                        Color::from_rgb(0x2F, 0x7A, 0x4D)
                    } else {
                        Color::from_rgb(0x6B, 0xBF, 0x8A)
                    }
                }
                ToastKind::Warning => Color::from_rgb(0xD9, 0xA4, 0x41),
                ToastKind::Error => Color::from_rgb(0xD9, 0x78, 0x78),
            };
            painter.fill_circle(
                pill_rect.x + 16.0,
                pill_rect.center_y(),
                4.0,
                dot_color.with_alpha(alpha),
            );

            let text_rect = Rect::new(
                pill_rect.x + 28.0,
                pill_rect.y,
                (pill_rect.w - 42.0).max(0.0),
                pill_rect.h,
            );
            painter.draw_text(
                &item.message,
                text_rect,
                style,
                palette.fg_primary.with_alpha(palette.fg_primary.a * alpha),
            );

            bottom_y -= Self::PILL_HEIGHT + Self::PILL_GAP;
        }
    }
}

// ---------------------------------------------------------------------------
// Headless Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_view_inertial_damping_converges_and_stops_at_zero_cpu() {
        let mut sv = ScrollView::new();
        sv.set_bounds(400.0, 2000.0);
        assert_eq!(sv.max_scroll(), 1600.0);
        assert!(!sv.step_animation(0.016));

        // Wheel down 3 lines -> target = 144.0
        sv.on_wheel(-3.0);
        assert!((sv.target_y - 144.0).abs() < 1e-4);

        let mut ticks = 0;
        while sv.step_animation(1.0 / 60.0) {
            ticks += 1;
            assert!(ticks < 120, "inertial scroll must converge promptly");
        }
        assert!(ticks > 5);
        assert!((sv.scroll_y - 144.0).abs() < 1e-4);
        // Must stay idle (false) once converged
        assert!(!sv.step_animation(1.0 / 60.0));

        // Clamps strictly at boundaries
        sv.on_wheel(100.0);
        assert_eq!(sv.target_y, 0.0);
        sv.on_wheel(-1000.0);
        assert_eq!(sv.target_y, 1600.0);

        // Thumb dragging updates scroll immediately
        let vp = Rect::new(0.0, 0.0, 600.0, 400.0);
        sv.jump_to(0.0);
        let thumb = sv.thumb_rect(vp).expect("scrollable thumb");
        assert!(sv.on_pointer_down(vp, thumb.center_x(), thumb.center_y()));
        assert!(sv.dragging_thumb);
        assert!(sv.on_pointer_move(vp, thumb.center_x(), vp.bottom()));
        assert!((sv.scroll_y - 1600.0).abs() < 1.0);
        sv.on_pointer_up();
        assert!(!sv.dragging_thumb);
    }

    #[test]
    fn virtual_list_and_grid_handle_empty_and_10k_items_in_constant_time() {
        // Empty list
        assert_eq!(VirtualList::visible_range(0.0, 500.0, 40.0, 0, 2), 0..0);
        assert_eq!(VirtualGrid::visible_range(0.0, 500.0, 180.0, 12.0, 4, 0, 1), 0..0);

        // 10,000 rows scrolled halfway
        let range = VirtualList::visible_range(200_000.0, 400.0, 40.0, 10_000, 2);
        // 200_000 / 40 = 5000, 400 / 40 = 10 visible -> with overscan 2: 4998..5012
        assert_eq!(range, 4998..5012);

        // Near bottom clamps cleanly to total_count
        let tail = VirtualList::visible_range(399_900.0, 400.0, 40.0, 10_000, 3);
        assert_eq!(tail.end, 10_000);
        assert!(tail.start <= tail.end);

        // 10,000 grid cards in 4 columns
        assert_eq!(VirtualGrid::columns(920.0, 210.0, 14.0), 4);
        let grid_range = VirtualGrid::visible_range(1920.0, 600.0, 180.0, 12.0, 4, 10_000, 1);
        // stride = 192 -> first_row = 10, last_row_excl = ceil(2520/192)=14 -> rows 9..15 -> 36..60
        assert_eq!(grid_range, 36..60);
        assert!(VirtualGrid::total_height(180.0, 12.0, 4, 10_000) > 470_000.0);
    }

    #[test]
    fn lume_switch_animation_converges_cleanly() {
        let mut sw = LumeSwitch::new(false);
        assert_eq!(sw.anim_t, 0.0);
        assert!(!sw.step(1.0 / 60.0));

        assert!(sw.toggle());
        let mut ticks = 0;
        while sw.step(1.0 / 60.0) {
            ticks += 1;
            assert!(ticks < 120);
        }
        assert!(ticks > 3);
        assert_eq!(sw.anim_t, 1.0);
        assert!(!sw.step(1.0 / 60.0));

        assert!(!sw.toggle());
        while sw.step(1.0 / 60.0) {}
        assert_eq!(sw.anim_t, 0.0);
    }

    #[test]
    fn lume_slider_snapping_and_pointer_drag() {
        let mut slider = LumeSlider::new(0.0, 100.0, 5.0, 23.0);
        assert_eq!(slider.value, 25.0);
        assert!((slider.fraction() - 0.25).abs() < 1e-5);

        let rect = Rect::new(10.0, 10.0, 214.0, 24.0);
        // Track runs from x = 17.0 to x = 217.0 (span 200.0)
        assert!(slider.on_pointer_down(rect, 117.0, 22.0));
        assert_eq!(slider.value, 50.0);
        assert!(slider.on_pointer_move(rect, 217.0, 22.0));
        assert_eq!(slider.value, 100.0);
        assert!(slider.on_pointer_move(rect, -50.0, 22.0));
        assert_eq!(slider.value, 0.0);
        assert!(slider.on_pointer_up());
        assert!(!slider.dragging);
    }

    #[test]
    fn dropdown_open_select_keyboard_and_dismiss() {
        let mut dd = DropdownState::new(
            vec!["深空哑光".into(), "液态深玻".into(), "浅蓝极简".into()],
            0,
        );
        dd.trigger_rect = Rect::new(40.0, 40.0, 160.0, 34.0);
        let vp = Rect::new(0.0, 0.0, 800.0, 600.0);

        // Click trigger opens popup
        assert_eq!(dd.on_pointer_down(vp, 80.0, 55.0), DropdownEvent::Opened);
        assert!(dd.open);

        // Click 2nd option selects index 1 and closes
        let popup = dd.popup_rect(vp);
        let opt1_y = popup.y + DropdownState::POPUP_PAD + DropdownState::ITEM_HEIGHT * 1.5;
        assert_eq!(
            dd.on_pointer_down(vp, popup.center_x(), opt1_y),
            DropdownEvent::Selected(1)
        );
        assert!(!dd.open);
        assert_eq!(dd.selected, 1);
        assert_eq!(dd.selected_label(), "液态深玻");

        // Reopen and pick option 2 via keyboard Down + Enter
        assert_eq!(dd.on_pointer_down(vp, 80.0, 55.0), DropdownEvent::Opened);
        assert_eq!(dd.on_key_down(VK_DOWN.0), DropdownEvent::None);
        assert_eq!(dd.on_key_down(VK_RETURN.0), DropdownEvent::Selected(2));
        assert_eq!(dd.selected, 2);

        // Reopen and click outside dismisses
        assert_eq!(dd.on_pointer_down(vp, 80.0, 55.0), DropdownEvent::Opened);
        assert_eq!(dd.on_pointer_down(vp, 700.0, 500.0), DropdownEvent::Closed);
        assert!(!dd.open);
    }

    #[test]
    fn modal_and_toast_host_lifecycle() {
        let vp = Rect::new(0.0, 0.0, 1000.0, 700.0);
        let mut modal = ModalState::new();
        modal.show("确认还原", "将恢复桌面原始位置", "确认", "取消", true);
        assert!(modal.open);

        let (_, _, confirm) = modal.layout_rects(vp);
        assert_eq!(
            modal.on_pointer_down(vp, confirm.center_x(), confirm.center_y()),
            ModalAction::Confirmed
        );
        assert!(!modal.open);

        modal.show("退出提示", "确定退出 DeskPilot？", "退出", "取消", false);
        assert_eq!(modal.on_key_down(VK_ESCAPE.0), ModalAction::Cancelled);
        assert!(!modal.open);

        // ToastHost: 0 wakeups when empty, auto-expires after 2.8s
        let mut toasts = ToastHost::new();
        assert!(!toasts.step(0.016));
        toasts.push("已保存配置", ToastKind::Success);
        assert_eq!(toasts.items.len(), 1);
        assert!(toasts.step(0.10));
        assert!(toasts.items[0].opacity() > 0.4);
        assert!(toasts.step(1.0));
        assert!((toasts.items[0].opacity() - 1.0).abs() < 1e-4);
        // Step past 2.8s total: clears item and returns true for final clear frame
        assert!(toasts.step(2.0));
        assert!(toasts.is_empty());
        // Next tick returns false (0 wakeups!)
        assert!(!toasts.step(0.016));
    }
}
