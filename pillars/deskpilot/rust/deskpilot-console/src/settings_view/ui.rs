//! Declarative Monochrome Obsidian settings UI primitives, layout engine, and Direct2D painter.
//!
//! Computes deterministic card & section heights on Frame 0 so `ScrollView` bounds are exact
//! before any pointer event arrives and headless unit tests can verify every section's geometry.

use std::collections::HashMap;

use crate::ime_input::TextInputState;
use crate::layout::Rect;
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::theme::{Color, ThemePalette};
use crate::widgets::{ButtonState, ButtonVariant, LumeButton, LumeSlider, LumeSwitch};

// ---------------------------------------------------------------------------
// 1. Declarative Section View Model
// ---------------------------------------------------------------------------

/// Monochrome Obsidian button semantic tone (strictly zero saturated blue/red slabs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BtnTone {
    Primary,
    Secondary,
    Danger,
}

impl BtnTone {
    #[inline]
    pub const fn to_widget_variant(self) -> ButtonVariant {
        match self {
            Self::Primary => ButtonVariant::Primary,
            Self::Secondary => ButtonVariant::Secondary,
            Self::Danger => ButtonVariant::Danger,
        }
    }
}

/// Master toggle placed in the top-right corner of a section hero header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeroToggle {
    pub id: &'static str,
    pub label: String,
    pub checked: bool,
}

/// Action button descriptor used in Hero headers, Banners, TextInputs, and ActionRows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionBtnSpec {
    pub id: &'static str,
    pub label: String,
    pub style: BtnTone,
}

/// Top Hero block for each of the 13 settings sections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeroSpec {
    pub title: String,
    pub subtitle: String,
    pub master_toggle: Option<HeroToggle>,
    pub actions: Vec<ActionBtnSpec>,
}

/// Internal sub-tab pill descriptor (used by Dock 3-tab and TopBar 2-tab layouts).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubTabSpec {
    pub id: &'static str,
    pub label: String,
}

/// Single option inside a [`SettingItem::Segmented`] control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegOption {
    pub key: &'static str,
    pub label: String,
}

/// Visual skin/theme card inside a [`SettingItem::ChoiceGrid`].
///
/// The card frame, border, and selection badge strictly use Monochrome Obsidian tokens;
/// `swatch_a`, `swatch_b`, and `rim` are rendered only inside a compact `28×16` preview pill.
#[derive(Debug, Clone, PartialEq)]
pub struct ChoiceCardSpec {
    pub key: &'static str,
    pub title: String,
    pub subtitle: String,
    pub swatch_a: Color,
    pub swatch_b: Color,
    pub rim: Color,
}

/// Reusable slider descriptor used in both standalone [`SettingItem::Slider`] and 2-column [`SettingItem::SliderPair`].
#[derive(Debug, Clone, PartialEq)]
pub struct SliderSpec {
    pub id: &'static str,
    pub title: String,
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub display_value: String,
    pub dimmed: bool,
    pub reset_btn: Option<(&'static str, String)>,
}

/// Toggleable pill chip inside [`SettingItem::PillGrid`] (desktop quick-pin & 16 Windows commands).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PillItem {
    pub key: String,
    pub label: String,
    pub active: bool,
}

/// Individual declarative control item inside a [`CardSpec`].
#[derive(Debug, Clone, PartialEq)]
pub enum SettingItem {
    Toggle {
        id: &'static str,
        title: String,
        subtitle: Option<String>,
        checked: bool,
        dimmed: bool,
    },
    Segmented {
        id: &'static str,
        title: String,
        options: Vec<SegOption>,
        active: String,
        dimmed: bool,
    },
    ChoiceGrid {
        id: &'static str,
        cols: usize,
        cards: Vec<ChoiceCardSpec>,
        active: String,
    },
    Slider {
        id: &'static str,
        title: String,
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        display_value: String,
        dimmed: bool,
        reset_btn: Option<(&'static str, String)>,
    },
    SliderPair(Box<SliderSpec>, Box<SliderSpec>),
    Stepper {
        id: &'static str,
        title: String,
        value: i32,
        min: i32,
        max: i32,
        display_value: String,
        dimmed: bool,
    },
    ComboBox {
        id: &'static str,
        title: String,
        options: Vec<String>,
        active: String,
        dimmed: bool,
    },
    TextInput {
        field_id: &'static str,
        label: String,
        placeholder: String,
        is_password: bool,
        show_secret: bool,
        toggle_eye_id: Option<&'static str>,
        action_btn: Option<ActionBtnSpec>,
        dimmed: bool,
    },
    Banner {
        text: String,
        positive: bool,
        action_btn: Option<ActionBtnSpec>,
    },
    ActionRow {
        buttons: Vec<ActionBtnSpec>,
    },
    HintText {
        text: String,
    },
    PillGrid {
        id: &'static str,
        title: Option<String>,
        pills: Vec<PillItem>,
    },
    ReorderRow {
        index: usize,
        label: String,
        kind_badge: String,
        can_up: bool,
        can_down: bool,
        up_id: String,
        down_id: String,
        remove_id: String,
    },
}

/// Group card containing a header and vertical stack of [`SettingItem`] controls.
#[derive(Debug, Clone, PartialEq)]
pub struct CardSpec {
    pub title: String,
    pub subtitle: Option<String>,
    pub items: Vec<SettingItem>,
}

/// Full declarative specification for one settings section detail page.
#[derive(Debug, Clone, PartialEq)]
pub struct SectionPageSpec {
    pub hero: HeroSpec,
    pub conflict_banner: Option<SettingItem>,
    pub subtabs: Option<(&'static str, Vec<SubTabSpec>, String)>,
    pub cards: Vec<CardSpec>,
}

// ---------------------------------------------------------------------------
// 2. Interactive Hit-Testing & Overlay State
// ---------------------------------------------------------------------------

/// Pointer hit target registered during paint for the settings workspace.
#[derive(Debug, Clone, PartialEq)]
pub enum HitTarget {
    NavSection(&'static str),
    ClearSearch,
    SearchResult(&'static str),
    Toggle {
        id: &'static str,
        next: bool,
    },
    Segmented {
        id: &'static str,
        key: &'static str,
    },
    ChoiceCard {
        id: &'static str,
        key: &'static str,
    },
    SliderTrack {
        id: &'static str,
        min: f64,
        max: f64,
        step: f64,
    },
    StepperDelta {
        id: &'static str,
        next: i32,
    },
    ComboTrigger {
        id: &'static str,
        options: Vec<String>,
        active: String,
    },
    TextInputBox(&'static str),
    PasswordEye(&'static str),
    ActionBtn(&'static str),
    SubTab {
        group: &'static str,
        id: &'static str,
    },
    Pill {
        id: &'static str,
        key: String,
    },
    ReorderAction(String),
}

/// Positioned hit rectangle paired with its semantic [`HitTarget`].
#[derive(Debug, Clone, PartialEq)]
pub struct HitBox {
    pub rect: Rect,
    pub target: HitTarget,
}

/// Active horizontal drag state for a slider control.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveSliderDrag {
    pub id: &'static str,
    pub track_rect: Rect,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub last_value: f64,
}

impl ActiveSliderDrag {
    /// Maps a horizontal pointer coordinate `px` to a snapped, clamped value in `[min, max]`.
    pub fn value_from_x(&self, px: f32) -> f64 {
        let pad = LumeSlider::THUMB_RADIUS;
        let left = self.track_rect.x + pad;
        let right = (self.track_rect.right() - pad).max(left);
        let span = right - left;
        let frac = if span <= 1e-4 {
            0.0
        } else {
            ((px - left) / span).clamp(0.0, 1.0) as f64
        };
        let raw = self.min + frac * (self.max - self.min);
        snap_f64(raw, self.min, self.max, self.step)
    }
}

/// Top-level unclipped dropdown overlay for an open [`SettingItem::ComboBox`].
#[derive(Debug, Clone, PartialEq)]
pub struct OpenComboOverlay {
    pub id: &'static str,
    pub anchor_rect: Rect,
    pub options: Vec<String>,
    pub active: String,
    pub hovered_idx: Option<usize>,
}

impl OpenComboOverlay {
    pub const ITEM_H: f32 = 30.0;
    pub const PAD: f32 = 5.0;
    pub const MAX_VISIBLE: usize = 8;

    pub fn popup_rect(&self, viewport: Rect) -> Rect {
        let count = self.options.len().min(Self::MAX_VISIBLE).max(1);
        let popup_h = (count as f32) * Self::ITEM_H + Self::PAD * 2.0;
        let popup_w = self.anchor_rect.w.max(168.0);
        let space_below = viewport.bottom() - (self.anchor_rect.bottom() + 4.0);
        let y = if space_below >= popup_h || space_below >= self.anchor_rect.y - viewport.y {
            self.anchor_rect.bottom() + 4.0
        } else {
            (self.anchor_rect.y - 4.0 - popup_h).max(viewport.y + 4.0)
        };
        let x = self
            .anchor_rect
            .x
            .min((viewport.right() - popup_w - 6.0).max(viewport.x + 6.0));
        Rect::new(x, y, popup_w, popup_h)
    }

    pub fn item_rect(&self, popup: Rect, idx: usize) -> Rect {
        Rect::new(
            popup.x + Self::PAD,
            popup.y + Self::PAD + (idx as f32) * Self::ITEM_H,
            (popup.w - Self::PAD * 2.0).max(0.0),
            Self::ITEM_H,
        )
    }

    pub fn hit_test_option(&self, viewport: Rect, px: f32, py: f32) -> Option<usize> {
        let popup = self.popup_rect(viewport);
        if !popup.contains(px, py) {
            return None;
        }
        let count = self.options.len().min(Self::MAX_VISIBLE);
        for i in 0..count {
            if self.item_rect(popup, i).contains(px, py) {
                return Some(i);
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// 3. Deterministic Layout Metrics (Frame-0 Exact)
// ---------------------------------------------------------------------------

const PAGE_PAD_TOP: f32 = 4.0;
const PAGE_PAD_BOTTOM: f32 = 24.0;
const SECTION_GAP: f32 = 14.0;
const CARD_PAD_X: f32 = 18.0;
const CARD_PAD_Y: f32 = 15.0;
const CARD_ITEM_GAP: f32 = 10.0;
const CARD_RADIUS: f32 = 14.0;
const CHOICE_CARD_H: f32 = 74.0;
const CHOICE_GAP: f32 = 10.0;
const SLIDER_BLOCK_H: f32 = 48.0;
const PILL_H: f32 = 28.0;
const PILL_GAP_X: f32 = 8.0;
const PILL_GAP_Y: f32 = 8.0;

#[inline]
pub fn snap_f64(v: f64, min: f64, max: f64, step: f64) -> f64 {
    let clamped = v.clamp(min, max);
    if step > 0.0 && (max - min) > 0.0 {
        let steps = ((clamped - min) / step).round();
        let snapped = (min + steps * step).clamp(min, max);
        // Clean floating point noise (e.g. 0.30000000000000004)
        (snapped * 10000.0).round() / 10000.0
    } else {
        clamped
    }
}

/// Estimates compact button width in DIP from UTF-8 label text without needing a live DirectWrite device.
pub fn estimate_btn_width(label: &str, pad_x: f32, min_w: f32) -> f32 {
    let mut text_w = 0.0_f32;
    for ch in label.chars() {
        if ch.is_ascii_whitespace() {
            text_w += 4.5;
        } else if ch.is_ascii() {
            text_w += 7.2;
        } else {
            text_w += 12.8;
        }
    }
    (text_w + pad_x * 2.0).max(min_w)
}

fn estimate_wrapped_lines(text: &str, max_w: f32, font_size: f32) -> usize {
    if text.is_empty() || max_w <= 20.0 {
        return 1;
    }
    let mut lines = 1usize;
    let mut line_w = 0.0_f32;
    for ch in text.chars() {
        if ch == '\n' {
            lines += 1;
            line_w = 0.0;
            continue;
        }
        let cw = if ch.is_ascii() {
            font_size * 0.56
        } else {
            font_size * 1.02
        };
        if line_w + cw > max_w && line_w > 0.0 {
            lines += 1;
            line_w = cw;
        } else {
            line_w += cw;
        }
    }
    lines
}

fn measure_hero_height(hero: &HeroSpec) -> f32 {
    let mut h = 16.0 + 24.0 + 4.0 + 18.0 + 16.0;
    if !hero.actions.is_empty() {
        h += 12.0 + 30.0;
    }
    h
}

fn measure_pill_grid_height(title: &Option<String>, pills: &[PillItem], avail_w: f32) -> f32 {
    let title_h = if title.is_some() { 22.0 } else { 0.0 };
    if pills.is_empty() {
        return title_h + 24.0;
    }
    let mut rows = 1usize;
    let mut x = 0.0_f32;
    for pill in pills {
        let w = estimate_btn_width(&pill.label, 12.0, 56.0).min(avail_w.max(60.0));
        if x > 0.0 && x + w > avail_w {
            rows += 1;
            x = w + PILL_GAP_X;
        } else {
            x += w + PILL_GAP_X;
        }
    }
    title_h + (rows as f32) * PILL_H + ((rows.saturating_sub(1)) as f32) * PILL_GAP_Y
}

pub fn measure_item_height(item: &SettingItem, inner_w: f32) -> f32 {
    match item {
        SettingItem::Toggle { subtitle, .. } => {
            if subtitle.is_some() {
                44.0
            } else {
                32.0
            }
        }
        SettingItem::Segmented { .. } => 38.0,
        SettingItem::ChoiceGrid { cols, cards, .. } => {
            let c = (*cols).max(1);
            let rows = cards.len().div_ceil(c).max(1);
            (rows as f32) * CHOICE_CARD_H + ((rows.saturating_sub(1)) as f32) * CHOICE_GAP
        }
        SettingItem::Slider { .. } | SettingItem::SliderPair(_, _) => SLIDER_BLOCK_H,
        SettingItem::Stepper { .. } => 36.0,
        SettingItem::ComboBox { .. } => 38.0,
        SettingItem::TextInput { .. } => 56.0,
        SettingItem::Banner {
            text, action_btn, ..
        } => {
            let btn_w = action_btn
                .as_ref()
                .map_or(0.0, |b| estimate_btn_width(&b.label, 12.0, 72.0) + 14.0);
            let lines = estimate_wrapped_lines(text, (inner_w - 36.0 - btn_w).max(120.0), 12.0);
            ((lines as f32) * 18.0 + 18.0).max(40.0)
        }
        SettingItem::ActionRow { .. } => 34.0,
        SettingItem::HintText { text } => {
            let lines = estimate_wrapped_lines(text, (inner_w - 8.0).max(120.0), 11.8);
            ((lines as f32) * 17.0 + 4.0).max(20.0)
        }
        SettingItem::PillGrid { title, pills, .. } => {
            measure_pill_grid_height(title, pills, inner_w)
        }
        SettingItem::ReorderRow { .. } => 36.0,
    }
}

fn measure_card_height(card: &CardSpec, card_w: f32) -> f32 {
    let inner_w = (card_w - CARD_PAD_X * 2.0).max(120.0);
    let mut h = CARD_PAD_Y + 22.0; // card title
    if card.subtitle.is_some() {
        h += 2.0 + 17.0;
    }
    if !card.items.is_empty() {
        h += 12.0;
        for (i, item) in card.items.iter().enumerate() {
            if i > 0 {
                h += CARD_ITEM_GAP;
            }
            h += measure_item_height(item, inner_w);
        }
    }
    h + CARD_PAD_Y
}

/// Computes the exact total content height of a [`SectionPageSpec`] in DIP on Frame 0.
pub fn measure_page_height(page: &SectionPageSpec, content_w: f32) -> f32 {
    let mut y = PAGE_PAD_TOP;
    if let Some(banner) = &page.conflict_banner {
        y += measure_item_height(banner, content_w) + SECTION_GAP;
    }
    y += measure_hero_height(&page.hero) + SECTION_GAP;
    if page.subtabs.is_some() {
        y += 38.0 + SECTION_GAP;
    }
    for card in &page.cards {
        y += measure_card_height(card, content_w) + SECTION_GAP;
    }
    y + PAGE_PAD_BOTTOM
}

// ---------------------------------------------------------------------------
// 4. Monochrome Obsidian Direct2D Painting Engine
// ---------------------------------------------------------------------------

#[inline]
fn obsidian_primary_fill(palette: &ThemePalette) -> Color {
    if palette.is_light() {
        Color::from_rgb(0x18, 0x19, 0x1D)
    } else {
        Color::from_rgb(0xEF, 0xEF, 0xF2)
    }
}

#[inline]
fn obsidian_primary_fg(palette: &ThemePalette) -> Color {
    if palette.is_light() {
        Color::WHITE
    } else {
        Color::from_rgb(0x12, 0x13, 0x16)
    }
}

#[inline]
fn obsidian_secondary_fill(palette: &ThemePalette, hovered: bool) -> Color {
    if palette.is_light() {
        if hovered {
            Color::from_rgb(0xF0, 0xF1, 0xF5)
        } else {
            Color::WHITE
        }
    } else if hovered {
        Color::from_rgb(0x2A, 0x2D, 0x34)
    } else {
        Color::from_rgb(0x21, 0x23, 0x28)
    }
}

#[inline]
fn obsidian_subtle_border(palette: &ThemePalette, hovered: bool) -> Color {
    if palette.is_light() {
        if hovered {
            Color::from_rgb(0xC2, 0xC6, 0xD0)
        } else {
            Color::from_rgb(0xDC, 0xDE, 0xE5)
        }
    } else if hovered {
        Color::WHITE.with_alpha(0.22)
    } else {
        Color::WHITE.with_alpha(0.10)
    }
}

#[inline]
fn push_clipped_hit(hits: &mut Vec<HitBox>, rect: Rect, viewport: Rect, target: HitTarget) {
    let clipped = rect.intersect(viewport);
    if !clipped.is_empty() {
        hits.push(HitBox {
            rect: clipped,
            target,
        });
    }
}

/// Paints a full [`SectionPageSpec`] inside `viewport` (scrolled by `scroll_y`), populating
/// `hits` and `text_input_rects` for interactive pointer & IME handling.
#[allow(clippy::too_many_arguments)]
pub fn paint_section_page(
    painter: &mut FramePainter<'_>,
    page: &SectionPageSpec,
    viewport: Rect,
    scroll_y: f32,
    palette: &ThemePalette,
    hovered_target: Option<&HitTarget>,
    active_slider: Option<&ActiveSliderDrag>,
    text_inputs: &mut HashMap<&'static str, TextInputState>,
    text_input_rects: &mut HashMap<&'static str, Rect>,
    hits: &mut Vec<HitBox>,
) -> f32 {
    let content_w = viewport.w;
    let total_h = measure_page_height(page, content_w);

    painter.push_clip(viewport);
    let mut y = viewport.y + PAGE_PAD_TOP - scroll_y;

    // 1. Optional top conflict banner (e.g. TaskbarX / Nexus)
    if let Some(banner) = &page.conflict_banner {
        let bh = measure_item_height(banner, content_w);
        let rect = Rect::new(viewport.x, y, content_w, bh);
        if rect.overlaps(viewport) {
            paint_item(
                painter,
                banner,
                rect,
                viewport,
                palette,
                hovered_target,
                active_slider,
                text_inputs,
                text_input_rects,
                hits,
            );
        }
        y += bh + SECTION_GAP;
    }

    // 2. Hero card
    let hero_h = measure_hero_height(&page.hero);
    let hero_rect = Rect::new(viewport.x, y, content_w, hero_h);
    if hero_rect.overlaps(viewport) {
        paint_hero(
            painter,
            &page.hero,
            hero_rect,
            viewport,
            palette,
            hovered_target,
            hits,
        );
    }
    y += hero_h + SECTION_GAP;

    // 3. Optional internal sub-tab strip (Dock / TopBar)
    if let Some((group_id, tabs, active_id)) = &page.subtabs {
        let bar_rect = Rect::new(viewport.x, y, content_w, 38.0);
        if bar_rect.overlaps(viewport) {
            paint_subtabs(
                painter,
                group_id,
                tabs,
                active_id,
                bar_rect,
                viewport,
                palette,
                hovered_target,
                hits,
            );
        }
        y += 38.0 + SECTION_GAP;
    }

    // 4. Section cards
    for card in &page.cards {
        let ch = measure_card_height(card, content_w);
        let card_rect = Rect::new(viewport.x, y, content_w, ch);
        if card_rect.overlaps(viewport) {
            paint_card(
                painter,
                card,
                card_rect,
                viewport,
                palette,
                hovered_target,
                active_slider,
                text_inputs,
                text_input_rects,
                hits,
            );
        }
        y += ch + SECTION_GAP;
    }

    painter.pop_clip();
    total_h
}

fn paint_hero(
    painter: &mut FramePainter<'_>,
    hero: &HeroSpec,
    rect: Rect,
    viewport: Rect,
    palette: &ThemePalette,
    hovered_target: Option<&HitTarget>,
    hits: &mut Vec<HitBox>,
) {
    painter.fill_rounded_rect(rect, CARD_RADIUS, palette.card_bg);
    painter.stroke_rounded_rect(rect, CARD_RADIUS, palette.card_rim, 1.0);

    let right_reserved = if hero.master_toggle.is_some() {
        150.0
    } else {
        0.0
    };
    let title_rect = Rect::new(
        rect.x + CARD_PAD_X,
        rect.y + 15.0,
        (rect.w - CARD_PAD_X * 2.0 - right_reserved).max(80.0),
        24.0,
    );
    painter.draw_text(
        &hero.title,
        title_rect,
        TextStyle::new(16.5)
            .with_weight(FontWeight::SemiBold)
            .with_ellipsis(true),
        palette.fg_primary,
    );

    let sub_rect = Rect::new(
        rect.x + CARD_PAD_X,
        title_rect.bottom() + 4.0,
        (rect.w - CARD_PAD_X * 2.0 - right_reserved).max(80.0),
        18.0,
    );
    painter.draw_text(
        &hero.subtitle,
        sub_rect,
        TextStyle::new(12.0).with_ellipsis(true),
        palette.fg_secondary,
    );

    if let Some(toggle) = &hero.master_toggle {
        let sw_x = rect.right() - CARD_PAD_X - LumeSwitch::WIDTH;
        let sw_y = rect.y + 18.0;
        let target = HitTarget::Toggle {
            id: toggle.id,
            next: !toggle.checked,
        };
        let is_hovered = hovered_target == Some(&target);
        let label_rect = Rect::new(sw_x - 104.0, sw_y - 1.0, 96.0, 22.0);
        painter.draw_text(
            &toggle.label,
            label_rect,
            TextStyle::new(12.0)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Trailing),
            if toggle.checked {
                palette.fg_primary
            } else {
                palette.fg_muted
            },
        );
        let sw = LumeSwitch::new(toggle.checked);
        let sw_rect = sw.paint(painter, sw_x, sw_y, palette, is_hovered);
        let hit_rect = Rect::new(label_rect.x + 20.0, sw_rect.y - 4.0, rect.right() - CARD_PAD_X - (label_rect.x + 20.0), sw_rect.h + 8.0);
        push_clipped_hit(hits, hit_rect, viewport, target);
    }

    if !hero.actions.is_empty() {
        let mut bx = rect.x + CARD_PAD_X;
        let by = sub_rect.bottom() + 12.0;
        for btn in &hero.actions {
            let bw = estimate_btn_width(&btn.label, 14.0, 76.0).min(rect.w - CARD_PAD_X * 2.0);
            let brect = Rect::new(bx, by, bw, 30.0);
            let target = HitTarget::ActionBtn(btn.id);
            let hovered = hovered_target == Some(&target);
            LumeButton::paint_with_font(
                painter,
                brect,
                &btn.label,
                btn.style.to_widget_variant(),
                false,
                ButtonState {
                    hovered,
                    ..Default::default()
                },
                palette,
                12.0,
            );
            push_clipped_hit(hits, brect, viewport, target);
            bx += bw + 8.0;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_subtabs(
    painter: &mut FramePainter<'_>,
    group: &'static str,
    tabs: &[SubTabSpec],
    active_id: &str,
    rect: Rect,
    viewport: Rect,
    palette: &ThemePalette,
    hovered_target: Option<&HitTarget>,
    hits: &mut Vec<HitBox>,
) {
    let mut total_w = 8.0_f32;
    let widths: Vec<f32> = tabs
        .iter()
        .map(|t| estimate_btn_width(&t.label, 16.0, 96.0))
        .collect();
    for (i, w) in widths.iter().enumerate() {
        total_w += *w;
        if i + 1 < widths.len() {
            total_w += 4.0;
        }
    }
    let strip = Rect::new(rect.x, rect.y, total_w.min(rect.w), rect.h);
    painter.fill_rounded_rect(strip, 19.0, palette.pill_nav_bg);
    painter.stroke_rounded_rect(strip, 19.0, palette.pill_nav_border, 1.0);

    let mut x = strip.x + 4.0;
    for (tab, &w) in tabs.iter().zip(widths.iter()) {
        let pill = Rect::new(x, strip.y + 4.0, w, strip.h - 8.0);
        let active = tab.id == active_id;
        let target = HitTarget::SubTab { group, id: tab.id };
        let hovered = hovered_target == Some(&target);
        if active {
            painter.fill_rounded_rect(pill, 15.0, obsidian_primary_fill(palette));
        } else if hovered {
            painter.fill_rounded_rect(
                pill,
                15.0,
                if palette.is_light() {
                    Color::from_rgba(24, 25, 29, 14)
                } else {
                    Color::WHITE.with_alpha(0.08)
                },
            );
        }
        let fg = if active {
            obsidian_primary_fg(palette)
        } else if hovered {
            palette.fg_primary
        } else {
            palette.fg_secondary
        };
        painter.draw_text(
            &tab.label,
            pill,
            TextStyle::new(12.2)
                .with_weight(if active {
                    FontWeight::SemiBold
                } else {
                    FontWeight::Medium
                })
                .with_align(TextAlign::Center),
            fg,
        );
        push_clipped_hit(hits, pill, viewport, target);
        x += w + 4.0;
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_card(
    painter: &mut FramePainter<'_>,
    card: &CardSpec,
    rect: Rect,
    viewport: Rect,
    palette: &ThemePalette,
    hovered_target: Option<&HitTarget>,
    active_slider: Option<&ActiveSliderDrag>,
    text_inputs: &mut HashMap<&'static str, TextInputState>,
    text_input_rects: &mut HashMap<&'static str, Rect>,
    hits: &mut Vec<HitBox>,
) {
    painter.fill_rounded_rect(rect, CARD_RADIUS, palette.card_bg);
    painter.stroke_rounded_rect(rect, CARD_RADIUS, palette.card_rim, 1.0);

    let inner_x = rect.x + CARD_PAD_X;
    let inner_w = (rect.w - CARD_PAD_X * 2.0).max(120.0);
    let mut y = rect.y + CARD_PAD_Y;

    painter.draw_text(
        &card.title,
        Rect::new(inner_x, y, inner_w, 22.0),
        TextStyle::new(14.0)
            .with_weight(FontWeight::SemiBold)
            .with_ellipsis(true),
        palette.fg_primary,
    );
    y += 22.0;

    if let Some(sub) = &card.subtitle {
        y += 2.0;
        painter.draw_text(
            sub,
            Rect::new(inner_x, y, inner_w, 17.0),
            TextStyle::new(11.8).with_ellipsis(true),
            palette.fg_muted,
        );
        y += 17.0;
    }

    if !card.items.is_empty() {
        y += 12.0;
        for (i, item) in card.items.iter().enumerate() {
            if i > 0 {
                y += CARD_ITEM_GAP;
            }
            let ih = measure_item_height(item, inner_w);
            let item_rect = Rect::new(inner_x, y, inner_w, ih);
            if item_rect.overlaps(viewport) {
                paint_item(
                    painter,
                    item,
                    item_rect,
                    viewport,
                    palette,
                    hovered_target,
                    active_slider,
                    text_inputs,
                    text_input_rects,
                    hits,
                );
            }
            y += ih;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_item(
    painter: &mut FramePainter<'_>,
    item: &SettingItem,
    rect: Rect,
    viewport: Rect,
    palette: &ThemePalette,
    hovered_target: Option<&HitTarget>,
    active_slider: Option<&ActiveSliderDrag>,
    text_inputs: &mut HashMap<&'static str, TextInputState>,
    text_input_rects: &mut HashMap<&'static str, Rect>,
    hits: &mut Vec<HitBox>,
) {
    match item {
        SettingItem::Toggle {
            id,
            title,
            subtitle,
            checked,
            dimmed,
        } => {
            let fg_t = if *dimmed {
                palette.fg_muted
            } else {
                palette.fg_primary
            };
            let text_w = (rect.w - LumeSwitch::WIDTH - 14.0).max(40.0);
            if let Some(sub) = subtitle {
                painter.draw_text(
                    title,
                    Rect::new(rect.x, rect.y + 2.0, text_w, 20.0),
                    TextStyle::new(13.0)
                        .with_weight(FontWeight::Medium)
                        .with_ellipsis(true),
                    fg_t,
                );
                painter.draw_text(
                    sub,
                    Rect::new(rect.x, rect.y + 23.0, text_w, 17.0),
                    TextStyle::new(11.5).with_ellipsis(true),
                    palette.fg_muted,
                );
            } else {
                painter.draw_text(
                    title,
                    Rect::new(rect.x, rect.y, text_w, rect.h),
                    TextStyle::new(13.0)
                        .with_weight(FontWeight::Regular)
                        .with_ellipsis(true),
                    fg_t,
                );
            }
            let sw_x = rect.right() - LumeSwitch::WIDTH;
            let sw_y = rect.center_y() - LumeSwitch::HEIGHT * 0.5;
            let target = HitTarget::Toggle {
                id,
                next: !*checked,
            };
            let hovered = !*dimmed && hovered_target == Some(&target);
            let sw = LumeSwitch::new(*checked);
            let _ = sw.paint(painter, sw_x, sw_y, palette, hovered);
            if *dimmed {
                painter.fill_rounded_rect(
                    Rect::new(sw_x, sw_y, LumeSwitch::WIDTH, LumeSwitch::HEIGHT),
                    LumeSwitch::HEIGHT * 0.5,
                    palette.card_bg.with_alpha(0.45),
                );
            } else {
                push_clipped_hit(hits, rect, viewport, target);
            }
        }
        SettingItem::Segmented {
            id,
            title,
            options,
            active,
            dimmed,
        } => {
            let label_w = (rect.w * 0.30).clamp(110.0, 210.0);
            painter.draw_text(
                title,
                Rect::new(rect.x, rect.y, label_w, rect.h),
                TextStyle::new(13.0).with_ellipsis(true),
                if *dimmed {
                    palette.fg_muted
                } else {
                    palette.fg_primary
                },
            );
            let seg_rect = Rect::new(
                rect.x + label_w + 10.0,
                rect.y + 3.0,
                (rect.w - label_w - 10.0).max(120.0),
                rect.h - 6.0,
            );
            painter.fill_rounded_rect(seg_rect, 10.0, palette.inner_card_bg);
            painter.stroke_rounded_rect(seg_rect, 10.0, obsidian_subtle_border(palette, false), 1.0);

            let count = options.len().max(1);
            let inner = seg_rect.inset(3.0, 3.0);
            let each_w = inner.w / (count as f32);
            for (i, opt) in options.iter().enumerate() {
                let cell = Rect::new(inner.x + (i as f32) * each_w, inner.y, each_w, inner.h);
                let is_active = opt.key.eq_ignore_ascii_case(active);
                let target = HitTarget::Segmented { id, key: opt.key };
                let hovered = !*dimmed && hovered_target == Some(&target);
                if is_active {
                    let fill = obsidian_primary_fill(palette);
                    painter.fill_rounded_rect(
                        cell,
                        7.5,
                        if *dimmed { fill.with_alpha(0.45) } else { fill },
                    );
                } else if hovered {
                    painter.fill_rounded_rect(
                        cell,
                        7.5,
                        if palette.is_light() {
                            Color::from_rgba(24, 25, 29, 14)
                        } else {
                            Color::WHITE.with_alpha(0.07)
                        },
                    );
                }
                let fg = if is_active {
                    obsidian_primary_fg(palette)
                } else if *dimmed {
                    palette.fg_muted
                } else if hovered {
                    palette.fg_primary
                } else {
                    palette.fg_secondary
                };
                painter.draw_text(
                    &opt.label,
                    cell.inset(4.0, 0.0),
                    TextStyle::new(11.8)
                        .with_weight(if is_active {
                            FontWeight::SemiBold
                        } else {
                            FontWeight::Regular
                        })
                        .with_align(TextAlign::Center)
                        .with_ellipsis(true),
                    fg,
                );
                if !*dimmed {
                    push_clipped_hit(hits, cell, viewport, target);
                }
            }
        }
        SettingItem::ChoiceGrid {
            id,
            cols,
            cards,
            active,
        } => {
            paint_choice_grid(
                painter,
                id,
                *cols,
                cards,
                active,
                rect,
                viewport,
                palette,
                hovered_target,
                hits,
            );
        }
        SettingItem::Slider {
            id,
            title,
            value,
            min,
            max,
            step,
            display_value,
            dimmed,
            reset_btn,
        } => {
            let spec = SliderSpec {
                id,
                title: title.clone(),
                value: *value,
                min: *min,
                max: *max,
                step: *step,
                display_value: display_value.clone(),
                dimmed: *dimmed,
                reset_btn: reset_btn.clone(),
            };
            paint_slider_block(
                painter,
                &spec,
                rect,
                viewport,
                palette,
                hovered_target,
                active_slider,
                hits,
            );
        }
        SettingItem::SliderPair(left, right) => {
            let gap = 18.0;
            let half_w = ((rect.w - gap) * 0.5).max(100.0);
            let r_left = Rect::new(rect.x, rect.y, half_w, rect.h);
            let r_right = Rect::new(rect.x + half_w + gap, rect.y, half_w, rect.h);
            paint_slider_block(
                painter,
                left,
                r_left,
                viewport,
                palette,
                hovered_target,
                active_slider,
                hits,
            );
            paint_slider_block(
                painter,
                right,
                r_right,
                viewport,
                palette,
                hovered_target,
                active_slider,
                hits,
            );
        }
        SettingItem::Stepper {
            id,
            title,
            value,
            min,
            max,
            display_value,
            dimmed,
        } => {
            painter.draw_text(
                title,
                Rect::new(rect.x, rect.y, (rect.w - 130.0).max(60.0), rect.h),
                TextStyle::new(13.0).with_ellipsis(true),
                if *dimmed {
                    palette.fg_muted
                } else {
                    palette.fg_primary
                },
            );
            let plus_r = Rect::new(rect.right() - 28.0, rect.y + 4.0, 28.0, 28.0);
            let val_r = Rect::new(plus_r.x - 54.0, rect.y + 4.0, 50.0, 28.0);
            let minus_r = Rect::new(val_r.x - 32.0, rect.y + 4.0, 28.0, 28.0);

            let can_dec = !*dimmed && *value > *min;
            let can_inc = !*dimmed && *value < *max;
            let dec_t = HitTarget::StepperDelta {
                id,
                next: (*value - 1).max(*min),
            };
            let inc_t = HitTarget::StepperDelta {
                id,
                next: (*value + 1).min(*max),
            };
            LumeButton::paint_with_font(
                painter,
                minus_r,
                "−",
                ButtonVariant::Secondary,
                false,
                ButtonState {
                    hovered: can_dec && hovered_target == Some(&dec_t),
                    disabled: !can_dec,
                    ..Default::default()
                },
                palette,
                14.0,
            );
            painter.draw_text(
                display_value,
                val_r,
                TextStyle::new(12.5)
                    .with_weight(FontWeight::SemiBold)
                    .with_align(TextAlign::Center),
                if *dimmed {
                    palette.fg_muted
                } else {
                    palette.fg_primary
                },
            );
            LumeButton::paint_with_font(
                painter,
                plus_r,
                "+",
                ButtonVariant::Secondary,
                false,
                ButtonState {
                    hovered: can_inc && hovered_target == Some(&inc_t),
                    disabled: !can_inc,
                    ..Default::default()
                },
                palette,
                14.0,
            );
            if can_dec {
                push_clipped_hit(hits, minus_r, viewport, dec_t);
            }
            if can_inc {
                push_clipped_hit(hits, plus_r, viewport, inc_t);
            }
        }
        SettingItem::ComboBox {
            id,
            title,
            options,
            active,
            dimmed,
        } => {
            let box_w = 210.0_f32.min((rect.w * 0.45).max(140.0));
            painter.draw_text(
                title,
                Rect::new(rect.x, rect.y, (rect.w - box_w - 12.0).max(60.0), rect.h),
                TextStyle::new(13.0).with_ellipsis(true),
                if *dimmed {
                    palette.fg_muted
                } else {
                    palette.fg_primary
                },
            );
            let trig = Rect::new(rect.right() - box_w, rect.y + 3.0, box_w, rect.h - 6.0);
            let target = HitTarget::ComboTrigger {
                id,
                options: options.clone(),
                active: active.clone(),
            };
            let hovered = !*dimmed && hovered_target == Some(&target);
            painter.fill_rounded_rect(trig, 9.0, obsidian_secondary_fill(palette, hovered));
            painter.stroke_rounded_rect(trig, 9.0, obsidian_subtle_border(palette, hovered), 1.0);
            painter.draw_text(
                active,
                Rect::new(trig.x + 11.0, trig.y, (trig.w - 30.0).max(20.0), trig.h),
                TextStyle::new(12.5).with_ellipsis(true),
                if *dimmed {
                    palette.fg_muted
                } else {
                    palette.fg_primary
                },
            );
            let cx = trig.right() - 14.0;
            let cy = trig.center_y();
            painter.draw_polyline(
                &[(cx - 4.0, cy - 2.0), (cx, cy + 2.0), (cx + 4.0, cy - 2.0)],
                false,
                palette.fg_secondary,
                1.5,
            );
            if !*dimmed {
                push_clipped_hit(hits, trig, viewport, target);
            }
        }
        SettingItem::TextInput {
            field_id,
            label,
            placeholder,
            is_password,
            show_secret,
            toggle_eye_id,
            action_btn,
            dimmed,
        } => {
            painter.draw_text(
                label,
                Rect::new(rect.x, rect.y, rect.w, 18.0),
                TextStyle::new(12.0)
                    .with_weight(FontWeight::Medium)
                    .with_ellipsis(true),
                if *dimmed {
                    palette.fg_muted
                } else {
                    palette.fg_secondary
                },
            );
            let row_y = rect.y + 22.0;
            let row_h = 32.0;
            let mut right_edge = rect.right();

            if let Some(btn) = action_btn {
                let bw = estimate_btn_width(&btn.label, 12.0, 74.0);
                let brect = Rect::new(right_edge - bw, row_y, bw, row_h);
                let target = HitTarget::ActionBtn(btn.id);
                LumeButton::paint_with_font(
                    painter,
                    brect,
                    &btn.label,
                    btn.style.to_widget_variant(),
                    false,
                    ButtonState {
                        hovered: !*dimmed && hovered_target == Some(&target),
                        disabled: *dimmed,
                        ..Default::default()
                    },
                    palette,
                    12.0,
                );
                if !*dimmed {
                    push_clipped_hit(hits, brect, viewport, target);
                }
                right_edge = brect.x - 8.0;
            }

            if let Some(eye_id) = toggle_eye_id {
                let eye_w = 52.0;
                let er = Rect::new(right_edge - eye_w, row_y, eye_w, row_h);
                let target = HitTarget::PasswordEye(eye_id);
                LumeButton::paint_with_font(
                    painter,
                    er,
                    if *show_secret { "隐藏" } else { "显示" },
                    ButtonVariant::Secondary,
                    false,
                    ButtonState {
                        hovered: !*dimmed && hovered_target == Some(&target),
                        disabled: *dimmed,
                        ..Default::default()
                    },
                    palette,
                    11.5,
                );
                if !*dimmed {
                    push_clipped_hit(hits, er, viewport, target);
                }
                right_edge = er.x - 8.0;
            }

            let box_rect = Rect::new(rect.x, row_y, (right_edge - rect.x).max(80.0), row_h);
            text_input_rects.insert(*field_id, box_rect);
            let target = HitTarget::TextInputBox(field_id);
            let hovered = !*dimmed && hovered_target == Some(&target);

            let input = text_inputs
                .entry(*field_id)
                .or_insert_with(|| TextInputState::new(placeholder.clone()));
            if input.placeholder != *placeholder {
                input.placeholder = placeholder.clone();
            }

            if *is_password && !*show_secret && !input.text.is_empty() {
                let mut masked = build_masked_input(input);
                masked.paint_with_radius(painter, box_rect, palette, 12.5, hovered, 9.0);
                input.scroll_x = masked.scroll_x;
            } else {
                input.paint_with_radius(painter, box_rect, palette, 12.5, hovered, 9.0);
            }
            if !*dimmed {
                push_clipped_hit(hits, box_rect, viewport, target);
            }
        }
        SettingItem::Banner {
            text,
            positive,
            action_btn,
        } => {
            let (bg, rim, dot_col, fg) = if *positive {
                if palette.is_light() {
                    (
                        Color::from_rgb(0xF3, 0xF7, 0xF4),
                        Color::from_rgb(0xC6, 0xDF, 0xCE),
                        Color::from_rgb(0x16, 0xA3, 0x4A),
                        Color::from_rgb(0x1F, 0x3D, 0x2B),
                    )
                } else {
                    (
                        Color::from_rgb(0x1A, 0x20, 0x1D),
                        Color::from_rgba(74, 222, 128, 56),
                        Color::from_rgb(0x4A, 0xDE, 0x80),
                        Color::from_rgb(0xD1, 0xE7, 0xD8),
                    )
                }
            } else if palette.is_light() {
                (
                    Color::from_rgb(0xFA, 0xF6, 0xEE),
                    Color::from_rgb(0xE5, 0xD4, 0xB3),
                    Color::from_rgb(0xB4, 0x7B, 0x22),
                    Color::from_rgb(0x4A, 0x37, 0x18),
                )
            } else {
                (
                    Color::from_rgb(0x20, 0x1D, 0x19),
                    Color::from_rgba(212, 163, 89, 72),
                    Color::from_rgb(0xD4, 0xA3, 0x59),
                    Color::from_rgb(0xE6, 0xD8, 0xC3),
                )
            };
            painter.fill_rounded_rect(rect, 10.0, bg);
            painter.stroke_rounded_rect(rect, 10.0, rim, 1.0);
            painter.fill_circle(rect.x + 15.0, rect.center_y(), 3.5, dot_col);

            let mut text_right = rect.right() - 12.0;
            if let Some(btn) = action_btn {
                let bw = estimate_btn_width(&btn.label, 12.0, 74.0);
                let brect = Rect::new(rect.right() - bw - 8.0, rect.center_y() - 13.0, bw, 26.0);
                let target = HitTarget::ActionBtn(btn.id);
                LumeButton::paint_with_font(
                    painter,
                    brect,
                    &btn.label,
                    btn.style.to_widget_variant(),
                    false,
                    ButtonState {
                        hovered: hovered_target == Some(&target),
                        ..Default::default()
                    },
                    palette,
                    11.5,
                );
                push_clipped_hit(hits, brect, viewport, target);
                text_right = brect.x - 10.0;
            }
            painter.draw_text(
                text,
                Rect::new(rect.x + 26.0, rect.y + 4.0, (text_right - rect.x - 26.0).max(40.0), rect.h - 8.0),
                TextStyle::new(12.0).with_wrap(true).with_ellipsis(true),
                fg,
            );
        }
        SettingItem::ActionRow { buttons } => {
            let mut bx = rect.x;
            for btn in buttons {
                let bw = estimate_btn_width(&btn.label, 14.0, 78.0).min(rect.w);
                let brect = Rect::new(bx, rect.y + 2.0, bw, 30.0);
                let target = HitTarget::ActionBtn(btn.id);
                LumeButton::paint_with_font(
                    painter,
                    brect,
                    &btn.label,
                    btn.style.to_widget_variant(),
                    false,
                    ButtonState {
                        hovered: hovered_target == Some(&target),
                        ..Default::default()
                    },
                    palette,
                    12.0,
                );
                push_clipped_hit(hits, brect, viewport, target);
                bx += bw + 8.0;
            }
        }
        SettingItem::HintText { text } => {
            painter.draw_text(
                text,
                rect,
                TextStyle::new(11.8)
                    .with_valign(VerticalAlign::Top)
                    .with_wrap(true)
                    .with_ellipsis(false),
                palette.fg_muted,
            );
        }
        SettingItem::PillGrid { id, title, pills } => {
            let mut y = rect.y;
            if let Some(t) = title {
                painter.draw_text(
                    t,
                    Rect::new(rect.x, y, rect.w, 18.0),
                    TextStyle::new(12.0)
                        .with_weight(FontWeight::Medium)
                        .with_ellipsis(true),
                    palette.fg_secondary,
                );
                y += 22.0;
            }
            if pills.is_empty() {
                painter.draw_text(
                    "暂无可用项目",
                    Rect::new(rect.x, y, rect.w, 20.0),
                    TextStyle::new(11.8),
                    palette.fg_muted,
                );
                return;
            }
            let mut x = rect.x;
            for pill in pills {
                let w = estimate_btn_width(&pill.label, 12.0, 56.0).min(rect.w);
                if x > rect.x && x + w > rect.right() + 0.5 {
                    x = rect.x;
                    y += PILL_H + PILL_GAP_Y;
                }
                let pr = Rect::new(x, y, w, PILL_H);
                let target = HitTarget::Pill {
                    id,
                    key: pill.key.clone(),
                };
                let hovered = hovered_target == Some(&target);
                let (bg, border, fg) = if pill.active {
                    (
                        obsidian_primary_fill(palette),
                        Color::TRANSPARENT,
                        obsidian_primary_fg(palette),
                    )
                } else {
                    (
                        obsidian_secondary_fill(palette, hovered),
                        obsidian_subtle_border(palette, hovered),
                        if hovered {
                            palette.fg_primary
                        } else {
                            palette.fg_secondary
                        },
                    )
                };
                painter.fill_rounded_rect(pr, PILL_H * 0.5, bg);
                if border.a > 0.0 {
                    painter.stroke_rounded_rect(pr, PILL_H * 0.5, border, 1.0);
                }
                painter.draw_text(
                    &pill.label,
                    pr.inset(8.0, 0.0),
                    TextStyle::new(11.8)
                        .with_weight(if pill.active {
                            FontWeight::SemiBold
                        } else {
                            FontWeight::Regular
                        })
                        .with_align(TextAlign::Center)
                        .with_ellipsis(true),
                    fg,
                );
                push_clipped_hit(hits, pr, viewport, target);
                x += w + PILL_GAP_X;
            }
        }
        SettingItem::ReorderRow {
            index,
            label,
            kind_badge,
            can_up,
            can_down,
            up_id,
            down_id,
            remove_id,
        } => {
            painter.fill_rounded_rect(rect, 9.0, palette.inner_card_bg);
            painter.stroke_rounded_rect(rect, 9.0, obsidian_subtle_border(palette, false), 1.0);

            let idx_text = format!("{}.", index + 1);
            painter.draw_text(
                &idx_text,
                Rect::new(rect.x + 10.0, rect.y, 24.0, rect.h),
                TextStyle::new(11.5).with_align(TextAlign::Leading),
                palette.fg_muted,
            );

            let badge_w = estimate_btn_width(kind_badge, 7.0, 42.0);
            let badge_r = Rect::new(rect.x + 34.0, rect.center_y() - 9.0, badge_w, 18.0);
            painter.fill_rounded_rect(
                badge_r,
                9.0,
                if palette.is_light() {
                    Color::from_rgba(24, 25, 29, 14)
                } else {
                    Color::WHITE.with_alpha(0.09)
                },
            );
            painter.draw_text(
                kind_badge,
                badge_r,
                TextStyle::new(10.2)
                    .with_weight(FontWeight::Medium)
                    .with_align(TextAlign::Center),
                palette.fg_secondary,
            );

            let btn_h = 24.0;
            let btn_y = rect.center_y() - btn_h * 0.5;
            let rm_r = Rect::new(rect.right() - 32.0, btn_y, 26.0, btn_h);
            let dn_r = Rect::new(rm_r.x - 30.0, btn_y, 26.0, btn_h);
            let up_r = Rect::new(dn_r.x - 30.0, btn_y, 26.0, btn_h);

            let label_x = badge_r.right() + 10.0;
            painter.draw_text(
                label,
                Rect::new(label_x, rect.y, (up_r.x - label_x - 8.0).max(40.0), rect.h),
                TextStyle::new(12.5).with_ellipsis(true),
                palette.fg_primary,
            );

            let up_t = HitTarget::ReorderAction(up_id.clone());
            let dn_t = HitTarget::ReorderAction(down_id.clone());
            let rm_t = HitTarget::ReorderAction(remove_id.clone());
            LumeButton::paint_with_font(
                painter,
                up_r,
                "↑",
                ButtonVariant::Secondary,
                false,
                ButtonState {
                    hovered: *can_up && hovered_target == Some(&up_t),
                    disabled: !*can_up,
                    ..Default::default()
                },
                palette,
                11.5,
            );
            LumeButton::paint_with_font(
                painter,
                dn_r,
                "↓",
                ButtonVariant::Secondary,
                false,
                ButtonState {
                    hovered: *can_down && hovered_target == Some(&dn_t),
                    disabled: !*can_down,
                    ..Default::default()
                },
                palette,
                11.5,
            );
            LumeButton::paint_with_font(
                painter,
                rm_r,
                "✕",
                ButtonVariant::Danger,
                false,
                ButtonState {
                    hovered: hovered_target == Some(&rm_t),
                    ..Default::default()
                },
                palette,
                11.0,
            );
            if *can_up {
                push_clipped_hit(hits, up_r, viewport, up_t);
            }
            if *can_down {
                push_clipped_hit(hits, dn_r, viewport, dn_t);
            }
            push_clipped_hit(hits, rm_r, viewport, rm_t);
        }
    }
}

/// Paints a visual [`SettingItem::ChoiceGrid`] with distinctive per-skin material preview chips,
/// high-contrast `palette.accent` selection framing, and viewport-clipped hitboxes.
#[allow(clippy::too_many_arguments)]
fn paint_choice_grid(
    painter: &mut FramePainter<'_>,
    id: &'static str,
    cols: usize,
    cards: &[ChoiceCardSpec],
    active: &str,
    rect: Rect,
    viewport: Rect,
    palette: &ThemePalette,
    hovered_target: Option<&HitTarget>,
    hits: &mut Vec<HitBox>,
) {
    let c = cols.max(1);
    let cell_w = ((rect.w - CHOICE_GAP * ((c - 1) as f32)) / (c as f32)).max(90.0);
    let is_light = palette.is_light();

    for (idx, card) in cards.iter().enumerate() {
        let col = idx % c;
        let row = idx / c;
        let cr = Rect::new(
            rect.x + (col as f32) * (cell_w + CHOICE_GAP),
            rect.y + (row as f32) * (CHOICE_CARD_H + CHOICE_GAP),
            cell_w,
            CHOICE_CARD_H,
        );
        let selected = card.key.eq_ignore_ascii_case(active);
        let target = HitTarget::ChoiceCard { id, key: card.key };
        let hovered = hovered_target == Some(&target);

        if selected {
            // Soft outer accent halo + tinted card body + 2.0px saturated accent border
            painter.stroke_rounded_rect(
                cr.inset(-1.0, -1.0),
                13.0,
                palette.accent.with_alpha(if is_light { 0.22 } else { 0.28 }),
                2.5,
            );
            let base_bg = if is_light {
                Color::WHITE
            } else {
                palette.inner_card_bg.lerp(palette.accent, 0.14)
            };
            painter.fill_rounded_rect(cr, 12.0, base_bg);
            painter.fill_rounded_rect(cr, 12.0, palette.accent_soft);
            painter.draw_top_specular_line(
                cr,
                12.0,
                palette
                    .accent
                    .lerp(Color::WHITE, 0.45)
                    .with_alpha(if is_light { 0.45 } else { 0.65 }),
            );
            painter.stroke_rounded_rect(cr, 12.0, palette.accent, 2.0);
        } else if hovered {
            let hover_bg = if is_light {
                Color::from_rgb(0xEE, 0xF3, 0xFB)
            } else {
                palette.control_hover_bg
            };
            let hover_rim = if is_light {
                palette.accent.with_alpha(0.48)
            } else {
                Color::WHITE.with_alpha(0.34)
            };
            painter.fill_rounded_rect(cr, 12.0, hover_bg);
            painter.stroke_rounded_rect(cr, 12.0, hover_rim, 1.25);
        } else {
            painter.fill_rounded_rect(cr, 12.0, palette.inner_card_bg);
            painter.stroke_rounded_rect(cr, 12.0, obsidian_subtle_border(palette, false), 1.0);
        }

        // Distinctive material preview chip (36×22)
        let chip = Rect::new(cr.x + 12.0, cr.y + 12.0, 36.0, 22.0);
        paint_skin_preview_chip(painter, chip, card);

        // High-contrast top-right "当前" pill badge when selected
        if selected {
            let badge = Rect::new(cr.right() - 52.0, cr.y + 12.0, 40.0, 20.0);
            painter.fill_rounded_rect(badge, 10.0, palette.accent);
            painter.draw_text(
                "当前",
                badge,
                TextStyle::new(10.5)
                    .with_weight(FontWeight::SemiBold)
                    .with_align(TextAlign::Center),
                Color::WHITE,
            );
        }

        let title_x = chip.right() + 10.0;
        let title_right = if selected {
            cr.right() - 58.0
        } else {
            cr.right() - 12.0
        };
        painter.draw_text(
            &card.title,
            Rect::new(title_x, cr.y + 11.0, (title_right - title_x).max(20.0), 22.0),
            TextStyle::new(13.5)
                .with_weight(FontWeight::Bold)
                .with_ellipsis(true),
            palette.fg_primary,
        );
        painter.draw_text(
            &card.subtitle,
            Rect::new(cr.x + 12.0, cr.y + 42.0, (cr.w - 24.0).max(20.0), 20.0),
            TextStyle::new(12.0).with_ellipsis(true),
            palette.fg_secondary,
        );

        push_clipped_hit(hits, cr, viewport, target);
    }
}

/// Paints a distinctive optical glass preview chip reflecting the actual visual signature
/// of each global skin (`aurora`, `liquid`, `crystal`, `obsidian`, `frosted`, `minimal`).
fn paint_skin_preview_chip(painter: &mut FramePainter<'_>, chip: Rect, card: &ChoiceCardSpec) {
    let radius = 6.0;
    match card.key.to_ascii_lowercase().as_str() {
        "aurora" => {
            // Ice-blue -> cyan-blue luminous gradient + cool-white rim highlight
            painter.fill_rounded_rect_vgradient(
                chip,
                radius,
                &[
                    (0.0, Color::from_rgb(0x52, 0xDB, 0xFF)),
                    (0.52, Color::from_rgb(0x1E, 0x8F, 0xDE)),
                    (1.0, Color::from_rgb(0x0E, 0x3B, 0x6F)),
                ],
            );
            painter.draw_top_specular_line(chip, radius, Color::from_rgba(236, 250, 255, 235));
            painter.stroke_rounded_rect(
                chip,
                radius,
                Color::from_rgba(216, 245, 255, 230),
                1.25,
            );
        }
        "liquid" => {
            // Deep optical glass body + soft cool-white top specular dome highlight
            painter.fill_rounded_rect_vgradient(
                chip,
                radius,
                &[
                    (0.0, Color::from_rgb(0x38, 0x4E, 0x72)),
                    (0.55, Color::from_rgb(0x1C, 0x26, 0x3B)),
                    (1.0, Color::from_rgb(0x10, 0x15, 0x23)),
                ],
            );
            let dome = Rect::new(chip.x + 1.0, chip.y + 1.0, chip.w - 2.0, chip.h * 0.52);
            painter.fill_rounded_rect_vgradient(
                dome,
                radius - 1.0,
                &[
                    (0.0, Color::from_rgba(235, 246, 255, 118)),
                    (1.0, Color::from_rgba(235, 246, 255, 0)),
                ],
            );
            painter.draw_top_specular_line(chip, radius, Color::from_rgba(240, 248, 255, 240));
            painter.stroke_rounded_rect(
                chip,
                radius,
                Color::from_rgba(206, 226, 255, 185),
                1.2,
            );
        }
        "crystal" => {
            // Translucent ice-white pale-blue crystal chip + sharp bright specular edge
            painter.fill_rounded_rect_vgradient(
                chip,
                radius,
                &[
                    (0.0, Color::from_rgb(0xEE, 0xF7, 0xFF)),
                    (0.50, Color::from_rgb(0xBC, 0xD7, 0xF2)),
                    (1.0, Color::from_rgb(0x78, 0x9E, 0xC6)),
                ],
            );
            painter.draw_top_specular_line(chip, radius, Color::WHITE);
            painter.stroke_rounded_rect(
                chip,
                radius,
                Color::from_rgba(255, 255, 255, 245),
                1.35,
            );
        }
        "obsidian" => {
            // Deep charcoal matte chip + crisp metallic silver hairline
            painter.fill_rounded_rect_vgradient(
                chip,
                radius,
                &[
                    (0.0, Color::from_rgb(0x25, 0x28, 0x30)),
                    (1.0, Color::from_rgb(0x0B, 0x0C, 0x10)),
                ],
            );
            painter.stroke_rounded_rect(
                chip,
                radius,
                Color::from_rgba(196, 205, 220, 175),
                1.1,
            );
        }
        "frosted" => {
            // Soft milky-mist silver-gray chip + diffuse matte border
            painter.fill_rounded_rect_vgradient(
                chip,
                radius,
                &[
                    (0.0, Color::from_rgb(0xC0, 0xC8, 0xD4)),
                    (0.55, Color::from_rgb(0x90, 0x9A, 0xAA)),
                    (1.0, Color::from_rgb(0x6B, 0x75, 0x86)),
                ],
            );
            painter.stroke_rounded_rect(
                chip,
                radius,
                Color::from_rgba(236, 241, 248, 185),
                1.15,
            );
        }
        "minimal" => {
            // Minimal dark slate surface + crisp thin luminous wireframe
            painter.fill_rounded_rect(chip, radius, Color::from_rgb(0x13, 0x15, 0x1B));
            painter.stroke_rounded_rect(
                chip.inset(3.0, 3.0),
                3.0,
                Color::WHITE.with_alpha(0.32),
                0.85,
            );
            painter.stroke_rounded_rect(
                chip,
                radius,
                Color::from_rgba(240, 244, 252, 220),
                1.1,
            );
        }
        _ => {
            painter.fill_rounded_rect_vgradient(
                chip,
                radius,
                &[(0.0, card.swatch_a), (1.0, card.swatch_b)],
            );
            painter.stroke_rounded_rect(chip, radius, card.rim, 1.1);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_slider_block(
    painter: &mut FramePainter<'_>,
    spec: &SliderSpec,
    rect: Rect,
    viewport: Rect,
    palette: &ThemePalette,
    hovered_target: Option<&HitTarget>,
    active_slider: Option<&ActiveSliderDrag>,
    hits: &mut Vec<HitBox>,
) {
    let mut right_edge = rect.right();
    if let Some((reset_id, reset_label)) = &spec.reset_btn {
        let bw = estimate_btn_width(reset_label, 8.0, 52.0);
        let brect = Rect::new(right_edge - bw, rect.y, bw, 20.0);
        let target = HitTarget::ActionBtn(reset_id);
        LumeButton::paint_with_font(
            painter,
            brect,
            reset_label,
            ButtonVariant::Secondary,
            true,
            ButtonState {
                hovered: !spec.dimmed && hovered_target == Some(&target),
                disabled: spec.dimmed,
                ..Default::default()
            },
            palette,
            10.5,
        );
        if !spec.dimmed {
            push_clipped_hit(hits, brect, viewport, target);
        }
        right_edge = brect.x - 8.0;
    }

    let val_w = 72.0;
    painter.draw_text(
        &spec.display_value,
        Rect::new(right_edge - val_w, rect.y, val_w, 20.0),
        TextStyle::new(12.0)
            .with_weight(FontWeight::SemiBold)
            .with_align(TextAlign::Trailing),
        if spec.dimmed {
            palette.fg_muted
        } else {
            palette.fg_primary
        },
    );
    painter.draw_text(
        &spec.title,
        Rect::new(rect.x, rect.y, (right_edge - val_w - rect.x - 6.0).max(40.0), 20.0),
        TextStyle::new(12.5).with_ellipsis(true),
        if spec.dimmed {
            palette.fg_muted
        } else {
            palette.fg_secondary
        },
    );

    let track_rect = Rect::new(rect.x, rect.y + 24.0, rect.w, 22.0);
    let target = HitTarget::SliderTrack {
        id: spec.id,
        min: spec.min,
        max: spec.max,
        step: spec.step,
    };
    let dragging = active_slider.is_some_and(|d| d.id == spec.id);
    let hovered = !spec.dimmed && (dragging || hovered_target == Some(&target));
    let mut slider = LumeSlider::new(
        spec.min as f32,
        spec.max as f32,
        spec.step as f32,
        spec.value as f32,
    );
    slider.dragging = dragging;
    slider.hovered = hovered;
    slider.paint(painter, track_rect, palette);
    if spec.dimmed {
        painter.fill_rounded_rect(track_rect, 6.0, palette.card_bg.with_alpha(0.55));
    } else {
        push_clipped_hit(hits, track_rect, viewport, target);
    }
}

/// Builds a transient masked copy of a password [`TextInputState`] using `'•'` bullets so
/// caret position, selection, and horizontal scroll work seamlessly with zero plaintext exposure.
fn build_masked_input(src: &TextInputState) -> TextInputState {
    let bullet = '•';
    let bullet_len = bullet.len_utf8();
    let char_count = src.text.chars().count();
    let cursor_chars = src.text[..src.cursor_byte.min(src.text.len())].chars().count();
    let anchor_chars = src.text[..src.anchor_byte.min(src.text.len())].chars().count();

    let mut masked = TextInputState::new(src.placeholder.clone());
    masked.text = std::iter::repeat_n(bullet, char_count).collect();
    masked.cursor_byte = cursor_chars * bullet_len;
    masked.anchor_byte = anchor_chars * bullet_len;
    masked.scroll_x = src.scroll_x;
    masked.focused = src.focused;
    masked.caret_blink_sec = src.caret_blink_sec;
    masked
}

/// Paints the top-level unclipped dropdown menu for an active [`OpenComboOverlay`].
pub fn paint_combo_overlay(
    painter: &mut FramePainter<'_>,
    overlay: &OpenComboOverlay,
    viewport: Rect,
    palette: &ThemePalette,
) {
    let popup = overlay.popup_rect(viewport);
    if popup.is_empty() {
        return;
    }
    painter.draw_soft_shadow(popup, 10.0, palette.shadow_color, 14.0, 4.0);
    painter.fill_rounded_rect(popup, 10.0, palette.card_bg.with_alpha(0.98));
    painter.stroke_rounded_rect(popup, 10.0, obsidian_subtle_border(palette, true), 1.0);

    let count = overlay.options.len().min(OpenComboOverlay::MAX_VISIBLE);
    for i in 0..count {
        let opt = &overlay.options[i];
        let ir = overlay.item_rect(popup, i);
        let selected = opt.eq_ignore_ascii_case(&overlay.active);
        let hovered = overlay.hovered_idx == Some(i);
        if hovered {
            painter.fill_rounded_rect(ir, 7.0, palette.control_hover_bg);
        } else if selected {
            painter.fill_rounded_rect(
                ir,
                7.0,
                if palette.is_light() {
                    Color::from_rgba(24, 25, 29, 16)
                } else {
                    Color::WHITE.with_alpha(0.09)
                },
            );
        }
        painter.draw_text(
            opt,
            Rect::new(ir.x + 10.0, ir.y, (ir.w - 30.0).max(20.0), ir.h),
            TextStyle::new(12.2)
                .with_weight(if selected {
                    FontWeight::SemiBold
                } else {
                    FontWeight::Regular
                })
                .with_ellipsis(true),
            if selected {
                palette.fg_primary
            } else {
                palette.fg_secondary
            },
        );
        if selected {
            let cx = ir.right() - 14.0;
            let cy = ir.center_y();
            painter.draw_polyline(
                &[(cx - 4.0, cy), (cx - 1.0, cy + 3.0), (cx + 4.5, cy - 3.0)],
                false,
                palette.fg_primary,
                1.6,
            );
        }
    }
}
