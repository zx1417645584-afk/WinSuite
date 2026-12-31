//! Declarative Native Liquid-Glass Preview Renderer for Widget Studio.
//!
//! Renders all 16 `WidgetNode` primitives directly on the Direct2D `FramePainter` canvas
//! inside a floating dark translucent liquid-glass card, resolves `{{key.path}}` templates
//! against QuickJS dry-run JSON state, and collects interactive `button` hit rectangles.

use std::f32::consts::{FRAC_PI_2, TAU};

use serde_json::Value;

use crate::layout::Rect;
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::theme::{Color, ThemePalette};
use crate::widget_studio_store::{WidgetManifest, WidgetNode};

const MAX_RENDER_DEPTH: usize = 12;

/// Interactive hit-test entry collected while painting `button` nodes inside the preview stage.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewButtonHit {
    pub rect: Rect,
    pub action: String,
    pub payload: String,
}

/// Replaces `{{key.path}}` placeholders inside `template` using QuickJS dry-run JSON `state`.
///
/// Supports dot-separated object keys and array indices in both dot (`items.0.title`)
/// and bracket (`items[0].title`) forms. Missing paths resolve to an empty string.
pub fn resolve_template_string(template: &str, state: &Value) -> String {
    if !template.contains("{{") {
        return template.to_string();
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 2..];
        let Some(end) = after_open.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let path = after_open[..end].trim();
        if let Some(val) = resolve_state_path(path, state) {
            out.push_str(&value_to_display_string(val));
        }
        rest = &after_open[end + 2..];
    }
    out.push_str(rest);
    out
}

/// Resolves a dot/bracket path like `stats.cpu` or `items[0].name` against JSON `state`.
pub(crate) fn resolve_state_path<'a>(path: &str, state: &'a Value) -> Option<&'a Value> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut cur = state;
    for raw_seg in trimmed.split('.') {
        if raw_seg.is_empty() {
            continue;
        }
        let mut seg = raw_seg;
        while !seg.is_empty() {
            if let Some(bracket) = seg.find('[') {
                let key = &seg[..bracket];
                if !key.is_empty() {
                    cur = step_segment(cur, key)?;
                }
                let after = &seg[bracket + 1..];
                let close = after.find(']')?;
                let idx_str = after[..close].trim();
                cur = step_segment(cur, idx_str)?;
                seg = &after[close + 1..];
            } else {
                cur = step_segment(cur, seg)?;
                break;
            }
        }
    }
    Some(cur)
}

fn step_segment<'a>(cur: &'a Value, seg: &str) -> Option<&'a Value> {
    match cur {
        Value::Object(map) => map.get(seg),
        Value::Array(arr) => seg.parse::<usize>().ok().and_then(|idx| arr.get(idx)),
        _ => None,
    }
}

fn value_to_display_string(val: &Value) -> String {
    match val {
        Value::Null => String::new(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                if (f - f.round()).abs() < 1e-6 {
                    format!("{:.0}", f)
                } else {
                    format!("{:.1}", f)
                }
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.clone(),
        Value::Array(arr) => format!("[{} 项]", arr.len()),
        Value::Object(map) => map
            .get("title")
            .or_else(|| map.get("label"))
            .or_else(|| map.get("text"))
            .or_else(|| map.get("name"))
            .map(value_to_display_string)
            .unwrap_or_default(),
    }
}

/// Renders a live Liquid-Glass desktop widget preview centered inside `stage_rect`.
///
/// Returns interactive [`PreviewButtonHit`] rectangles so Widget Studio clicks can execute
/// `widget_studio_store::dry_run_action` in real time.
pub fn render_widget_preview(
    painter: &mut FramePainter<'_>,
    stage_rect: Rect,
    manifest: &WidgetManifest,
    state: &Value,
    palette: &ThemePalette,
) -> Vec<PreviewButtonHit> {
    let mut hits = Vec::new();
    if stage_rect.is_empty() {
        return hits;
    }

    paint_stage_backdrop(painter, stage_rect, palette);

    let target_w = (manifest.width as f32).clamp(120.0, 960.0);
    let target_h = (manifest.height as f32).clamp(64.0, 720.0);
    let avail = stage_rect.inset(14.0, 12.0);
    if avail.is_empty() {
        return hits;
    }

    let scale = (avail.w / target_w)
        .min(avail.h / target_h)
        .clamp(0.25, 1.0);
    let card_w = (target_w * scale).round().max(48.0);
    let card_h = (target_h * scale).round().max(32.0);
    let card_rect = Rect::new(
        (stage_rect.x + (stage_rect.w - card_w) * 0.5).round(),
        (stage_rect.y + (stage_rect.h - card_h) * 0.5).round(),
        card_w,
        card_h,
    );
    let corner_r = ((manifest.corner_radius as f32).clamp(8.0, 36.0) * scale)
        .min(card_rect.w * 0.5)
        .min(card_rect.h * 0.5);

    // Floating dark translucent Liquid-Glass shell.
    painter.draw_soft_shadow(card_rect, corner_r, Color::from_rgba(0, 0, 0, 64), 10.0, 4.0);
    painter.fill_rounded_rect_vgradient(
        card_rect,
        corner_r,
        &[
            (0.0, Color::from_rgba(26, 28, 35, 232)),
            (1.0, Color::from_rgba(14, 15, 20, 242)),
        ],
    );

    painter.push_rounded_clip(card_rect, corner_r);
    // Subtle top specular liquid-glass sheen.
    let sheen = Rect::new(
        card_rect.x,
        card_rect.y,
        card_rect.w,
        (card_rect.h * 0.36).min(56.0),
    );
    painter.fill_rounded_rect_vgradient(
        sheen,
        0.0,
        &[
            (0.0, Color::from_rgba(255, 255, 255, 16)),
            (1.0, Color::from_rgba(255, 255, 255, 0)),
        ],
    );

    let ctx = RenderCtx { state, scale };
    render_node(painter, &manifest.layout, card_rect, &ctx, 0, &mut hits);
    painter.pop_layer();

    // Subtle glass rim highlight.
    painter.stroke_rounded_rect_diag_gradient(
        card_rect,
        corner_r,
        &[
            (0.0, Color::from_rgba(255, 255, 255, 68)),
            (1.0, Color::from_rgba(255, 255, 255, 16)),
        ],
        1.0,
    );

    hits
}

fn paint_stage_backdrop(painter: &mut FramePainter<'_>, rect: Rect, palette: &ThemePalette) {
    let radius = 14.0;
    let (top, bot, border) = if palette.is_light() {
        (
            Color::from_rgb(0xE8, 0xEA, 0xEF),
            Color::from_rgb(0xDD, 0xE0, 0xE8),
            Color::from_rgba(24, 26, 32, 24),
        )
    } else {
        (
            Color::from_rgba(16, 17, 22, 224),
            Color::from_rgba(10, 11, 15, 236),
            Color::from_rgba(255, 255, 255, 22),
        )
    };
    painter.fill_rounded_rect_vgradient(rect, radius, &[(0.0, top), (1.0, bot)]);
    painter.stroke_rounded_rect(rect, radius, border, 1.0);

    // Subtle monochrome studio dot grid.
    let dot_color = if palette.is_light() {
        Color::from_rgba(20, 22, 28, 22)
    } else {
        Color::from_rgba(255, 255, 255, 16)
    };
    painter.push_rounded_clip(rect.inset(1.0, 1.0), radius - 1.0);
    let step = 18.0_f32;
    let mut y = rect.y + 12.0;
    while y < rect.bottom() - 8.0 {
        let mut x = rect.x + 12.0;
        while x < rect.right() - 8.0 {
            painter.fill_circle(x, y, 1.0, dot_color);
            x += step;
        }
        y += step;
    }
    painter.pop_layer();
}

struct RenderCtx<'a> {
    state: &'a Value,
    scale: f32,
}

impl<'a> RenderCtx<'a> {
    fn s(&self, v: f64) -> f32 {
        (v as f32) * self.scale
    }
}

fn render_node(
    painter: &mut FramePainter<'_>,
    node: &WidgetNode,
    rect: Rect,
    ctx: &RenderCtx<'_>,
    depth: usize,
    hits: &mut Vec<PreviewButtonHit>,
) {
    if rect.is_empty() || depth > MAX_RENDER_DEPTH {
        return;
    }
    let kind = node.node_type.trim().to_ascii_lowercase();
    match kind.as_str() {
        "vstack" => render_vstack(painter, node, rect, ctx, depth, hits),
        "hstack" => render_hstack(painter, node, rect, ctx, depth, hits),
        "grid" => render_grid(painter, node, rect, ctx, depth, hits),
        "card" => render_card(painter, node, rect, ctx, depth, hits),
        "spacer" => {}
        "divider" => render_divider(painter, node, rect, ctx),
        "text" => render_text(painter, node, rect, ctx),
        "metric" => render_metric(painter, node, rect, ctx),
        "badge" => render_badge(painter, node, rect, ctx),
        "progress" => render_progress(painter, node, rect, ctx),
        "ring" => render_ring(painter, node, rect, ctx),
        "sparkline" => render_sparkline(painter, node, rect, ctx),
        "button" => render_button(painter, node, rect, ctx, hits),
        "list" => render_list(painter, node, rect, ctx),
        "input" => render_input(painter, node, rect, ctx, false),
        "textarea" => render_input(painter, node, rect, ctx, true),
        _ => {}
    }
}

fn collect_children(node: &WidgetNode) -> Vec<&WidgetNode> {
    if !node.children.is_empty() {
        node.children.iter().collect()
    } else if let Some(child) = node.child.as_deref() {
        vec![child]
    } else {
        Vec::new()
    }
}

fn render_vstack(
    painter: &mut FramePainter<'_>,
    node: &WidgetNode,
    rect: Rect,
    ctx: &RenderCtx<'_>,
    depth: usize,
    hits: &mut Vec<PreviewButtonHit>,
) {
    let pad = ctx.s(node.padding.unwrap_or(if depth == 0 { 14.0 } else { 0.0 }));
    let inner = rect.inset(pad, pad);
    let children = collect_children(node);
    if inner.is_empty() || children.is_empty() {
        return;
    }
    let gap = ctx.s(node.gap.unwrap_or(6.0)).max(0.0);
    let total_gap = gap * (children.len().saturating_sub(1) as f32);
    let avail_h = (inner.h - total_gap).max(0.0);

    let mut fixed_sum = 0.0_f32;
    let mut flex_sum = 0.0_f32;
    let mut specs = Vec::with_capacity(children.len());
    for child in &children {
        if let Some(h) = child.height {
            let fh = ctx.s(h).max(4.0);
            fixed_sum += fh;
            specs.push((Some(fh), 0.0_f32));
        } else if let Some(f) = child.flex {
            let fl = (f as f32).max(0.1);
            flex_sum += fl;
            specs.push((None, fl));
        } else if let Some(ih) = intrinsic_height(child, ctx) {
            fixed_sum += ih;
            specs.push((Some(ih), 0.0_f32));
        } else {
            flex_sum += 1.0;
            specs.push((None, 1.0));
        }
    }

    let shrink = if fixed_sum > avail_h && fixed_sum > 0.0 {
        avail_h / fixed_sum
    } else {
        1.0
    };
    let rem_h = (avail_h - fixed_sum * shrink).max(0.0);
    let mut y = inner.y;
    for (child, (fixed, flex)) in children.iter().zip(specs.into_iter()) {
        let h = match fixed {
            Some(fh) => fh * shrink,
            None => {
                if flex_sum > 0.0 {
                    rem_h * (flex / flex_sum)
                } else {
                    0.0
                }
            }
        };
        let child_rect = Rect::new(inner.x, y, inner.w, h.max(0.0));
        render_node(painter, child, child_rect, ctx, depth + 1, hits);
        y += h + gap;
    }
}

fn render_hstack(
    painter: &mut FramePainter<'_>,
    node: &WidgetNode,
    rect: Rect,
    ctx: &RenderCtx<'_>,
    depth: usize,
    hits: &mut Vec<PreviewButtonHit>,
) {
    let pad = ctx.s(node.padding.unwrap_or(0.0));
    let inner = rect.inset(pad, pad);
    let children = collect_children(node);
    if inner.is_empty() || children.is_empty() {
        return;
    }
    let gap = ctx.s(node.gap.unwrap_or(6.0)).max(0.0);
    let total_gap = gap * (children.len().saturating_sub(1) as f32);
    let avail_w = (inner.w - total_gap).max(0.0);

    let mut fixed_sum = 0.0_f32;
    let mut flex_sum = 0.0_f32;
    let mut specs = Vec::with_capacity(children.len());
    for child in &children {
        if let Some(w) = child.width {
            let fw = ctx.s(w).max(8.0);
            fixed_sum += fw;
            specs.push((Some(fw), 0.0_f32));
        } else if let Some(f) = child.flex {
            let fl = (f as f32).max(0.1);
            flex_sum += fl;
            specs.push((None, fl));
        } else if let Some(iw) = intrinsic_width(child, ctx) {
            fixed_sum += iw;
            specs.push((Some(iw), 0.0_f32));
        } else {
            flex_sum += 1.0;
            specs.push((None, 1.0));
        }
    }

    let shrink = if fixed_sum > avail_w && fixed_sum > 0.0 {
        avail_w / fixed_sum
    } else {
        1.0
    };
    let rem_w = (avail_w - fixed_sum * shrink).max(0.0);
    let mut x = inner.x;
    for (child, (fixed, flex)) in children.iter().zip(specs.into_iter()) {
        let w = match fixed {
            Some(fw) => fw * shrink,
            None => {
                if flex_sum > 0.0 {
                    rem_w * (flex / flex_sum)
                } else {
                    0.0
                }
            }
        };
        let child_rect = Rect::new(x, inner.y, w.max(0.0), inner.h);
        render_node(painter, child, child_rect, ctx, depth + 1, hits);
        x += w + gap;
    }
}

fn render_grid(
    painter: &mut FramePainter<'_>,
    node: &WidgetNode,
    rect: Rect,
    ctx: &RenderCtx<'_>,
    depth: usize,
    hits: &mut Vec<PreviewButtonHit>,
) {
    let pad = ctx.s(node.padding.unwrap_or(0.0));
    let inner = rect.inset(pad, pad);
    let children = collect_children(node);
    if inner.is_empty() || children.is_empty() {
        return;
    }
    let cols = node.columns.unwrap_or(2).clamp(1, 6) as usize;
    let rows = children.len().div_ceil(cols).max(1);
    let gap = ctx.s(node.gap.unwrap_or(6.0)).max(0.0);
    let cell_w = ((inner.w - gap * (cols.saturating_sub(1) as f32)) / cols as f32).max(1.0);
    let cell_h = ((inner.h - gap * (rows.saturating_sub(1) as f32)) / rows as f32).max(1.0);

    for (idx, child) in children.iter().enumerate() {
        let r = idx / cols;
        let c = idx % cols;
        let cell = Rect::new(
            inner.x + (c as f32) * (cell_w + gap),
            inner.y + (r as f32) * (cell_h + gap),
            cell_w,
            cell_h,
        );
        render_node(painter, child, cell, ctx, depth + 1, hits);
    }
}

fn render_card(
    painter: &mut FramePainter<'_>,
    node: &WidgetNode,
    rect: Rect,
    ctx: &RenderCtx<'_>,
    depth: usize,
    hits: &mut Vec<PreviewButtonHit>,
) {
    let radius = ctx.s(node.radius.unwrap_or(12.0)).min(rect.h * 0.5);
    let fill = parse_node_bg(node).unwrap_or(Color::from_rgba(255, 255, 255, 16));
    painter.fill_rounded_rect(rect, radius, fill);
    painter.stroke_rounded_rect(rect, radius, Color::from_rgba(255, 255, 255, 28), 1.0);

    let pad = ctx.s(node.padding.unwrap_or(8.0));
    let inner = rect.inset(pad, pad);
    let children = collect_children(node);
    if children.is_empty() || inner.is_empty() {
        return;
    }
    if children.len() == 1 {
        render_node(painter, children[0], inner, ctx, depth + 1, hits);
    } else {
        let mut synthetic = node.clone();
        synthetic.node_type = "vstack".to_string();
        synthetic.padding = Some(0.0);
        render_vstack(painter, &synthetic, inner, ctx, depth + 1, hits);
    }
}

fn render_divider(painter: &mut FramePainter<'_>, node: &WidgetNode, rect: Rect, _ctx: &RenderCtx<'_>) {
    let color = parse_node_color(node.color.as_deref()).unwrap_or(Color::from_rgba(255, 255, 255, 28));
    let y = rect.center_y();
    painter.draw_line(rect.x, y, rect.right(), y, color, 1.0);
}

fn render_text(painter: &mut FramePainter<'_>, node: &WidgetNode, rect: Rect, ctx: &RenderCtx<'_>) {
    let text = resolve_node_text(node, ctx.state);
    if text.is_empty() {
        return;
    }
    let font_size = ctx.s(node.font_size.or(node.size).unwrap_or(13.0)).clamp(8.5, 42.0);
    let weight = parse_font_weight(node);
    let align = parse_align(node.align.as_deref());
    let color = parse_node_color(node.color.as_deref()).unwrap_or(Color::from_rgba(244, 245, 248, 240));
    let style = TextStyle::new(font_size)
        .with_weight(weight)
        .with_align(align)
        .with_valign(VerticalAlign::Center)
        .with_wrap(rect.h >= font_size * 2.1)
        .with_ellipsis(true);
    painter.draw_text(&text, rect, style, color);
}

fn render_metric(painter: &mut FramePainter<'_>, node: &WidgetNode, rect: Rect, ctx: &RenderCtx<'_>) {
    let label = node
        .label
        .as_deref()
        .or(node.title.as_deref())
        .map(|s| resolve_template_string(s, ctx.state))
        .unwrap_or_default();
    let mut val = resolve_node_primary_value_str(node, ctx.state);
    if let Some(unit) = node.unit.as_deref() {
        let u = resolve_template_string(unit, ctx.state);
        if !u.is_empty() && !val.is_empty() {
            val.push_str(&u);
        }
    }
    let align = parse_align(node.align.as_deref());
    let val_color = parse_node_color(node.color.as_deref().or(node.accent.as_deref()))
        .unwrap_or(Color::from_rgba(248, 249, 252, 246));
    let lbl_color = Color::from_rgba(205, 210, 220, 178);

    if label.is_empty() {
        let fs = ctx.s(node.font_size.or(node.size).unwrap_or(22.0)).clamp(11.0, 42.0);
        let st = TextStyle::new(fs)
            .with_weight(FontWeight::Bold)
            .with_align(align)
            .with_valign(VerticalAlign::Center)
            .with_wrap(false)
            .with_ellipsis(true);
        painter.draw_text(&val, rect, st, val_color);
        return;
    }

    let lbl_h = (rect.h * 0.36).clamp(11.0, 18.0);
    let lbl_rect = Rect::new(rect.x, rect.y, rect.w, lbl_h);
    let val_rect = Rect::new(rect.x, rect.y + lbl_h, rect.w, (rect.h - lbl_h).max(1.0));
    let lbl_style = TextStyle::new(ctx.s(11.0).clamp(8.0, 14.0))
        .with_weight(FontWeight::Medium)
        .with_align(align)
        .with_valign(VerticalAlign::Center)
        .with_wrap(false)
        .with_ellipsis(true);
    painter.draw_text(&label, lbl_rect, lbl_style, lbl_color);

    let val_fs = ctx.s(node.font_size.or(node.size).unwrap_or(20.0)).clamp(11.0, 38.0);
    let val_style = TextStyle::new(val_fs)
        .with_weight(FontWeight::Bold)
        .with_align(align)
        .with_valign(VerticalAlign::Center)
        .with_wrap(false)
        .with_ellipsis(true);
    painter.draw_text(&val, val_rect, val_style, val_color);
}

fn render_badge(painter: &mut FramePainter<'_>, node: &WidgetNode, rect: Rect, ctx: &RenderCtx<'_>) {
    let text = resolve_node_text(node, ctx.state);
    let badge_h = (rect.h).min(ctx.s(22.0).max(15.0));
    let badge_rect = Rect::new(
        rect.x,
        rect.y + (rect.h - badge_h) * 0.5,
        rect.w,
        badge_h,
    );
    let radius = badge_rect.h * 0.5;
    let tint = parse_node_bg(node)
        .or_else(|| parse_node_color(node.accent.as_deref()).map(|c| c.with_alpha(0.24)))
        .unwrap_or(Color::from_rgba(255, 255, 255, 24));
    let border = parse_node_color(node.accent.as_deref())
        .map(|c| c.with_alpha(0.48))
        .unwrap_or(Color::from_rgba(255, 255, 255, 42));
    let fg = parse_node_color(node.color.as_deref()).unwrap_or(Color::from_rgba(244, 245, 248, 240));

    painter.fill_rounded_rect(badge_rect, radius, tint);
    painter.stroke_rounded_rect(badge_rect, radius, border, 1.0);
    let style = TextStyle::new(ctx.s(node.font_size.unwrap_or(11.0)).clamp(8.0, 15.0))
        .with_weight(FontWeight::SemiBold)
        .with_align(TextAlign::Center)
        .with_valign(VerticalAlign::Center)
        .with_wrap(false)
        .with_ellipsis(true);
    painter.draw_text(&text, badge_rect.inset(4.0, 0.0), style, fg);
}

fn render_progress(painter: &mut FramePainter<'_>, node: &WidgetNode, rect: Rect, ctx: &RenderCtx<'_>) {
    let frac = resolve_node_fraction(node, ctx.state);
    let label = node
        .label
        .as_deref()
        .or(node.title.as_deref())
        .map(|s| resolve_template_string(s, ctx.state))
        .unwrap_or_default();
    let bar_h = ctx.s(7.0).clamp(4.0, 10.0);
    let bar_y = if !label.is_empty() && rect.h >= bar_h + 14.0 {
        let lbl_rect = Rect::new(rect.x, rect.y, rect.w, rect.h - bar_h - 4.0);
        let style = TextStyle::new(ctx.s(11.0).clamp(8.0, 13.0))
            .with_weight(FontWeight::Medium)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_wrap(false)
            .with_ellipsis(true);
        painter.draw_text(&label, lbl_rect, style, Color::from_rgba(218, 222, 232, 200));
        let pct_style = style.with_align(TextAlign::Trailing);
        painter.draw_text(
            &format!("{}%", (frac * 100.0).round() as i32),
            lbl_rect,
            pct_style,
            Color::from_rgba(240, 242, 248, 228),
        );
        rect.bottom() - bar_h
    } else {
        rect.center_y() - bar_h * 0.5
    };

    let track = Rect::new(rect.x, bar_y, rect.w, bar_h);
    let radius = bar_h * 0.5;
    painter.fill_rounded_rect(track, radius, Color::from_rgba(255, 255, 255, 26));
    let fill_w = (track.w * frac).max(if frac > 0.0 { bar_h } else { 0.0 }).min(track.w);
    if fill_w > 0.5 {
        let fill_color = parse_node_color(node.color.as_deref().or(node.accent.as_deref()))
            .unwrap_or(Color::from_rgba(242, 244, 248, 236));
        painter.fill_rounded_rect(Rect::new(track.x, track.y, fill_w, track.h), radius, fill_color);
    }
}

fn render_ring(painter: &mut FramePainter<'_>, node: &WidgetNode, rect: Rect, ctx: &RenderCtx<'_>) {
    let frac = resolve_node_fraction(node, ctx.state);
    let diam = rect.w.min(rect.h).max(16.0);
    let stroke = (diam * 0.11).clamp(2.5, 8.0);
    let radius = (diam * 0.5 - stroke * 0.6).max(4.0);
    let cx = rect.center_x();
    let cy = rect.center_y();

    painter.stroke_circle(cx, cy, radius, Color::from_rgba(255, 255, 255, 26), stroke);
    if frac > 0.001 {
        let arc_color = parse_node_color(node.color.as_deref().or(node.accent.as_deref()))
            .unwrap_or(Color::from_rgba(244, 245, 248, 240));
        painter.draw_arc(cx, cy, radius, -FRAC_PI_2, frac * TAU, arc_color, stroke);
    }

    let center_text = node
        .text
        .as_deref()
        .or(node.label.as_deref())
        .map(|s| resolve_template_string(s, ctx.state))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}%", (frac * 100.0).round() as i32));
    let fs = (diam * 0.24).clamp(8.5, 18.0);
    let style = TextStyle::new(fs)
        .with_weight(FontWeight::SemiBold)
        .with_align(TextAlign::Center)
        .with_valign(VerticalAlign::Center)
        .with_wrap(false)
        .with_ellipsis(true);
    painter.draw_text(
        &center_text,
        Rect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0),
        style,
        Color::from_rgba(244, 245, 248, 236),
    );
}

fn render_sparkline(painter: &mut FramePainter<'_>, node: &WidgetNode, rect: Rect, ctx: &RenderCtx<'_>) {
    let inner = rect.inset(3.0, 4.0);
    if inner.is_empty() {
        return;
    }
    let series = resolve_node_f64_series(node, ctx.state);
    let line_color = parse_node_color(node.color.as_deref().or(node.accent.as_deref()))
        .unwrap_or(Color::from_rgba(238, 240, 246, 232));

    if series.len() < 2 {
        let mid_y = inner.center_y();
        painter.draw_line(
            inner.x,
            mid_y,
            inner.right(),
            mid_y,
            line_color.with_alpha(0.35),
            1.4,
        );
        return;
    }

    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for &v in &series {
        if v < min_v {
            min_v = v;
        }
        if v > max_v {
            max_v = v;
        }
    }
    let span = (max_v - min_v).max(1e-6);
    let step_x = inner.w / ((series.len() - 1) as f32);
    let mut pts = Vec::with_capacity(series.len());
    for (i, &v) in series.iter().enumerate() {
        let norm = ((v - min_v) / span).clamp(0.0, 1.0) as f32;
        let x = inner.x + (i as f32) * step_x;
        let y = inner.bottom() - norm * inner.h;
        pts.push((x, y));
    }
    painter.draw_polyline(&pts, false, line_color, (1.8 * ctx.scale).clamp(1.2, 2.4));
    if let Some(&(lx, ly)) = pts.last() {
        painter.fill_circle(lx, ly, (2.6 * ctx.scale).clamp(2.0, 3.5), line_color);
    }
}

fn render_button(
    painter: &mut FramePainter<'_>,
    node: &WidgetNode,
    rect: Rect,
    ctx: &RenderCtx<'_>,
    hits: &mut Vec<PreviewButtonHit>,
) {
    let btn_h = rect.h.min(ctx.s(30.0).max(20.0));
    let btn_rect = Rect::new(rect.x, rect.y + (rect.h - btn_h) * 0.5, rect.w, btn_h);
    let radius = ctx.s(node.radius.unwrap_or(9.0)).min(btn_rect.h * 0.5);
    let bg = parse_node_bg(node)
        .or_else(|| parse_node_color(node.accent.as_deref()).map(|c| c.with_alpha(0.28)))
        .unwrap_or(Color::from_rgba(255, 255, 255, 26));
    let border = parse_node_color(node.accent.as_deref())
        .map(|c| c.with_alpha(0.55))
        .unwrap_or(Color::from_rgba(255, 255, 255, 50));
    let fg = parse_node_color(node.color.as_deref()).unwrap_or(Color::from_rgba(248, 249, 252, 245));

    painter.fill_rounded_rect(btn_rect, radius, bg);
    painter.stroke_rounded_rect(btn_rect, radius, border, 1.0);

    let label = node
        .label
        .as_deref()
        .or(node.text.as_deref())
        .or(node.title.as_deref())
        .map(|s| resolve_template_string(s, ctx.state))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "操作".to_string());
    let style = TextStyle::new(ctx.s(node.font_size.unwrap_or(12.0)).clamp(8.5, 16.0))
        .with_weight(FontWeight::SemiBold)
        .with_align(TextAlign::Center)
        .with_valign(VerticalAlign::Center)
        .with_wrap(false)
        .with_ellipsis(true);
    painter.draw_text(&label, btn_rect.inset(6.0, 0.0), style, fg);

    let action = node
        .action
        .as_deref()
        .map(|s| resolve_template_string(s, ctx.state))
        .unwrap_or_default();
    if !action.trim().is_empty() {
        let payload = node
            .payload
            .as_deref()
            .map(|s| resolve_template_string(s, ctx.state))
            .unwrap_or_default();
        hits.push(PreviewButtonHit {
            rect: btn_rect,
            action,
            payload,
        });
    }
}

fn render_list(painter: &mut FramePainter<'_>, node: &WidgetNode, rect: Rect, ctx: &RenderCtx<'_>) {
    let items = resolve_node_list_items(node, ctx.state);
    let row_h = ctx.s(20.0).clamp(13.0, 26.0);
    let style = TextStyle::new(ctx.s(node.font_size.unwrap_or(12.0)).clamp(8.5, 15.0))
        .with_weight(FontWeight::Regular)
        .with_align(TextAlign::Leading)
        .with_valign(VerticalAlign::Center)
        .with_wrap(false)
        .with_ellipsis(true);
    if items.is_empty() {
        painter.draw_text(
            "暂无条目",
            rect,
            style,
            Color::from_rgba(195, 200, 212, 130),
        );
        return;
    }

    let max_rows = ((rect.h / row_h).floor() as usize).max(1);
    for (idx, (left, right)) in items.iter().take(max_rows).enumerate() {
        let ry = rect.y + (idx as f32) * row_h;
        let row_rect = Rect::new(rect.x, ry, rect.w, row_h);
        if idx > 0 {
            painter.draw_line(
                row_rect.x,
                row_rect.y,
                row_rect.right(),
                row_rect.y,
                Color::from_rgba(255, 255, 255, 14),
                1.0,
            );
        }
        painter.fill_circle(
            row_rect.x + 4.0,
            row_rect.center_y(),
            2.0,
            Color::from_rgba(220, 224, 232, 160),
        );
        let text_rect = Rect::new(row_rect.x + 11.0, row_rect.y, (row_rect.w - 11.0).max(1.0), row_rect.h);
        painter.draw_text(left, text_rect, style, Color::from_rgba(238, 240, 246, 232));
        if let Some(r_txt) = right {
            painter.draw_text(
                r_txt,
                text_rect,
                style.with_align(TextAlign::Trailing),
                Color::from_rgba(196, 202, 214, 180),
            );
        }
    }
}

fn render_input(
    painter: &mut FramePainter<'_>,
    node: &WidgetNode,
    rect: Rect,
    ctx: &RenderCtx<'_>,
    multiline: bool,
) {
    let box_rect = if multiline {
        rect
    } else {
        let h = rect.h.min(ctx.s(28.0).max(18.0));
        Rect::new(rect.x, rect.y + (rect.h - h) * 0.5, rect.w, h)
    };
    let radius = ctx.s(node.radius.unwrap_or(8.0)).min(box_rect.h * 0.45);
    painter.fill_rounded_rect(box_rect, radius, Color::from_rgba(0, 0, 0, 72));
    painter.stroke_rounded_rect(box_rect, radius, Color::from_rgba(255, 255, 255, 36), 1.0);

    let val = resolve_node_primary_value_str(node, ctx.state);
    let placeholder = node
        .placeholder
        .as_deref()
        .map(|s| resolve_template_string(s, ctx.state))
        .unwrap_or_else(|| if multiline { "多行输入…" } else { "输入内容…" }.to_string());
    let (display, fg) = if !val.is_empty() {
        (val, Color::from_rgba(242, 244, 248, 236))
    } else {
        (placeholder, Color::from_rgba(186, 192, 204, 140))
    };
    let style = TextStyle::new(ctx.s(node.font_size.unwrap_or(11.5)).clamp(8.5, 15.0))
        .with_weight(FontWeight::Regular)
        .with_align(TextAlign::Leading)
        .with_valign(if multiline {
            VerticalAlign::Top
        } else {
            VerticalAlign::Center
        })
        .with_wrap(multiline)
        .with_ellipsis(true);
    painter.draw_text(&display, box_rect.inset(7.0, if multiline { 5.0 } else { 1.0 }), style, fg);
}

fn intrinsic_height(node: &WidgetNode, ctx: &RenderCtx<'_>) -> Option<f32> {
    match node.node_type.trim().to_ascii_lowercase().as_str() {
        "divider" => Some(ctx.s(6.0).max(4.0)),
        "text" => {
            let fs = ctx.s(node.font_size.or(node.size).unwrap_or(13.0)).clamp(8.5, 38.0);
            Some((fs * 1.45).max(14.0))
        }
        "badge" => Some(ctx.s(22.0).max(16.0)),
        "button" => Some(ctx.s(28.0).max(20.0)),
        "progress" => {
            let has_lbl = node.label.is_some() || node.title.is_some();
            Some(ctx.s(if has_lbl { 24.0 } else { 10.0 }).max(8.0))
        }
        "input" => Some(ctx.s(28.0).max(20.0)),
        "metric" => Some(ctx.s(40.0).max(28.0)),
        "sparkline" => Some(ctx.s(36.0).max(24.0)),
        _ => None,
    }
}

fn intrinsic_width(node: &WidgetNode, ctx: &RenderCtx<'_>) -> Option<f32> {
    match node.node_type.trim().to_ascii_lowercase().as_str() {
        "badge" => Some(ctx.s(64.0).max(36.0)),
        _ => None,
    }
}

fn resolve_node_text(node: &WidgetNode, state: &Value) -> String {
    if let Some(t) = node.text.as_deref() {
        return resolve_template_string(t, state);
    }
    if let Some(t) = node.title.as_deref() {
        return resolve_template_string(t, state);
    }
    if let Some(t) = node.label.as_deref() {
        return resolve_template_string(t, state);
    }
    resolve_node_primary_value_str(node, state)
}

fn resolve_node_primary_value_str(node: &WidgetNode, state: &Value) -> String {
    if let Some(val) = resolve_node_bound_value(node, state) {
        return match val {
            Value::String(s) => resolve_template_string(&s, state),
            other => value_to_display_string(&other),
        };
    }
    String::new()
}

fn resolve_node_bound_value(node: &WidgetNode, state: &Value) -> Option<Value> {
    if let Some(bind) = node.bind.as_deref() {
        let key = bind.trim().trim_start_matches("{{").trim_end_matches("}}").trim();
        if let Some(v) = resolve_state_path(key, state) {
            return Some(v.clone());
        }
    }
    if let Some(val) = &node.value {
        if let Value::String(s) = val {
            let trimmed = s.trim();
            if trimmed.starts_with("{{") && trimmed.ends_with("}}") && trimmed[2..trimmed.len() - 2].find("{{").is_none() {
                let inner = trimmed[2..trimmed.len() - 2].trim();
                if let Some(found) = resolve_state_path(inner, state) {
                    return Some(found.clone());
                }
            }
            return Some(Value::String(resolve_template_string(s, state)));
        }
        return Some(val.clone());
    }
    None
}

fn parse_value_f64(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => s
            .trim()
            .trim_end_matches('%')
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite()),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn resolve_node_fraction(node: &WidgetNode, state: &Value) -> f32 {
    let raw = resolve_node_bound_value(node, state)
        .and_then(|v| parse_value_f64(&v))
        .unwrap_or(0.0);
    let min_v = node.min.unwrap_or(0.0);
    let max_v = match node.max {
        Some(m) if (m - min_v).abs() > 1e-6 => m,
        _ => {
            if raw > 0.0 && raw <= 1.0 && min_v == 0.0 {
                1.0
            } else {
                100.0
            }
        }
    };
    (((raw - min_v) / (max_v - min_v)).clamp(0.0, 1.0)) as f32
}

fn resolve_node_f64_series(node: &WidgetNode, state: &Value) -> Vec<f64> {
    let candidate = node
        .items
        .as_ref()
        .and_then(|v| resolve_array_value(v, state))
        .or_else(|| resolve_node_bound_value(node, state).and_then(|v| resolve_array_value(&v, state)));
    let Some(arr) = candidate else {
        return Vec::new();
    };
    arr.iter().filter_map(parse_value_f64).collect()
}

fn resolve_node_list_items(node: &WidgetNode, state: &Value) -> Vec<(String, Option<String>)> {
    let candidate = node
        .items
        .as_ref()
        .and_then(|v| resolve_array_value(v, state))
        .or_else(|| resolve_node_bound_value(node, state).and_then(|v| resolve_array_value(&v, state)));
    let Some(arr) = candidate else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| match item {
            Value::Object(map) => {
                let left = map
                    .get("title")
                    .or_else(|| map.get("label"))
                    .or_else(|| map.get("text"))
                    .or_else(|| map.get("name"))
                    .map(value_to_display_string)
                    .unwrap_or_default();
                if left.is_empty() {
                    return None;
                }
                let right = map
                    .get("value")
                    .or_else(|| map.get("sub"))
                    .or_else(|| map.get("right"))
                    .or_else(|| map.get("meta"))
                    .map(value_to_display_string)
                    .filter(|s| !s.is_empty());
                Some((left, right))
            }
            other => {
                let s = value_to_display_string(other);
                if s.is_empty() {
                    None
                } else {
                    Some((s, None))
                }
            }
        })
        .collect()
}

fn resolve_array_value(val: &Value, state: &Value) -> Option<Vec<Value>> {
    match val {
        Value::Array(arr) => Some(arr.clone()),
        Value::String(s) => {
            let key = s.trim().trim_start_matches("{{").trim_end_matches("}}").trim();
            resolve_state_path(key, state)
                .and_then(|v| v.as_array())
                .cloned()
        }
        _ => None,
    }
}

fn parse_font_weight(node: &WidgetNode) -> FontWeight {
    if node.bold == Some(true) {
        return FontWeight::Bold;
    }
    match node
        .weight
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("bold") | Some("700") | Some("800") => FontWeight::Bold,
        Some("semibold") | Some("600") => FontWeight::SemiBold,
        Some("medium") | Some("500") => FontWeight::Medium,
        _ => FontWeight::Regular,
    }
}

fn parse_align(align: Option<&str>) -> TextAlign {
    match align
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("center") | Some("middle") => TextAlign::Center,
        Some("right") | Some("end") | Some("trailing") => TextAlign::Trailing,
        _ => TextAlign::Leading,
    }
}

fn parse_node_bg(node: &WidgetNode) -> Option<Color> {
    parse_node_color(node.bg.as_deref().or(node.background.as_deref()))
}

fn parse_node_color(raw: Option<&str>) -> Option<Color> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(hex) = s.strip_prefix('#') {
        let bytes = hex.as_bytes();
        return match bytes.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some(Color::from_rgb(r, g, b))
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Color::from_rgb(r, g, b))
            }
            8 => {
                let a = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let r = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let g = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let b = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Color::from_rgba(r, g, b, a))
            }
            _ => None,
        };
    }
    if let Some(inner) = s.strip_prefix("rgba(").and_then(|v| v.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').map(|p| p.trim()).collect();
        if parts.len() == 4 {
            let r = parts[0].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
            let g = parts[1].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
            let b = parts[2].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
            let a_raw = parts[3].parse::<f32>().ok()?;
            let a = if a_raw <= 1.0 {
                (a_raw.clamp(0.0, 1.0) * 255.0).round() as u8
            } else {
                a_raw.clamp(0.0, 255.0) as u8
            };
            return Some(Color::from_rgba(r, g, b, a));
        }
    }
    None
}
