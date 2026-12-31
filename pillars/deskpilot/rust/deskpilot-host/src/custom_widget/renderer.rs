//! Custom Widget declarative node measurement, caret geometry & DirectComposition rendering.

use super::*;

// --- Declarative Primitive Layout & Rendering ---

#[derive(Clone)]
pub(super) enum HitRegionKind {
    Button { action: String, payload_tpl: String },
    Input { key: String, action: String, is_textarea: bool },
}

#[derive(Clone)]
pub(super) struct HitRegion {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) right: f32,
    pub(super) bottom: f32,
    pub(super) kind: HitRegionKind,
}

pub(super) fn measure_node_height(node: &WidgetNode, state: &JsonVal, dpi: f32) -> f32 {
    match node.node_type.as_str() {
        "spacer" => (if node.size > 0.0 { node.size.min(120.0) } else { 6.0 }) * dpi,
        "divider" => 9.0 * dpi,
        "text" => {
            let sz = (if node.size > 0.0 { node.size.clamp(9.0, 56.0) } else { 12.5 }) * dpi;
            sz * 1.45
        }
        "metric" => (if node.size > 0.0 { node.size.clamp(16.0, 48.0) } else { 26.0 } + 18.0) * dpi,
        "badge" => 22.0 * dpi,
        "progress" => {
            let lbl_h = if node.label.is_empty() { 0.0 } else { 18.0 * dpi };
            let bh = (if node.height > 0.0 { node.height.clamp(4.0, 18.0) } else { 7.0 }) * dpi;
            lbl_h + bh + 4.0 * dpi
        }
        "ring" => (if node.size > 0.0 { node.size.clamp(48.0, 140.0) } else { 78.0 } + 20.0) * dpi,
        "sparkline" => (if node.height > 0.0 { node.height.clamp(24.0, 120.0) } else { 46.0 }) * dpi,
        "button" => 28.0 * dpi,
        "input" => 32.0 * dpi,
        "textarea" => (if node.height > 0.0 { node.height.clamp(60.0, 360.0) } else { 120.0 }) * dpi,
        "list" => {
            let max_items = if node.max_items > 0 { node.max_items.min(12) } else { 5 };
            let cnt = resolve_path(state, &node.bind)
                .and_then(|v| match v {
                    JsonVal::Arr(a) => Some(a.len().min(max_items)),
                    _ => None,
                })
                .unwrap_or(0);
            if cnt == 0 {
                28.0 * dpi
            } else {
                (cnt as f32) * 34.0 * dpi
            }
        }
        "card" => {
            let pad = (if node.padding > 0.0 { node.padding.min(28.0) } else { 10.0 }) * dpi;
            let inner_h = if let Some(ch) = node.child.as_ref() {
                measure_node_height(ch, state, dpi)
            } else {
                let gap = (node.spacing.clamp(0.0, 32.0)) * dpi;
                let mut h = 0.0f32;
                for (i, c) in node.children.iter().enumerate() {
                    if i > 0 {
                        h += gap;
                    }
                    h += measure_node_height(c, state, dpi);
                }
                h
            };
            inner_h + pad * 2.0
        }
        "vstack" => {
            let gap = (node.spacing.clamp(0.0, 32.0)) * dpi;
            let mut h = 0.0f32;
            for (i, c) in node.children.iter().enumerate() {
                if i > 0 {
                    h += gap;
                }
                h += measure_node_height(c, state, dpi);
            }
            h
        }
        "hstack" => node
            .children
            .iter()
            .map(|c| measure_node_height(c, state, dpi))
            .fold(0.0f32, f32::max),
        "grid" => {
            let cols = node.columns.max(1);
            let gap = (node.spacing.clamp(0.0, 24.0)) * dpi;
            let rows = (node.children.len() + cols - 1) / cols;
            let mut total = 0.0f32;
            for r in 0..rows {
                let rh = node.children[r * cols..((r + 1) * cols).min(node.children.len())]
                    .iter()
                    .map(|c| measure_node_height(c, state, dpi))
                    .fold(0.0f32, f32::max);
                if r > 0 {
                    total += gap;
                }
                total += rh;
            }
            total
        }
        _ => 20.0 * dpi,
    }
}

pub(super) fn compute_multiline_caret_offset(
    text: &str,
    byte_idx: usize,
    font_size: f32,
    max_w: f32,
) -> (f32, f32, f32) {
    let max_w = max_w.max(16.0);
    let line_h = measure_text_size("中Ag", font_size, false, max_w, false)
        .1
        .max(font_size * 1.32);
    let mut clamped = byte_idx.min(text.len());
    while clamped > 0 && !text.is_char_boundary(clamped) {
        clamped -= 1;
    }
    let prefix = &text[..clamped];
    let mut y = 0.0f32;
    let mut paragraphs = prefix.split('\n').peekable();
    let mut last_para = "";
    while let Some(para) = paragraphs.next() {
        if paragraphs.peek().is_some() {
            if para.is_empty() {
                y += line_h;
            } else {
                let (_, ph) = measure_text_size(para, font_size, false, max_w, true);
                y += ph.max(line_h);
            }
        } else {
            last_para = para;
        }
    }
    if last_para.is_empty() {
        return (0.0, y, line_h);
    }
    let (raw_w, _) = measure_text_size(last_para, font_size, false, 4096.0, false);
    if raw_w <= max_w {
        return (raw_w, y, line_h);
    }
    let (_, wrapped_h) = measure_text_size(last_para, font_size, false, max_w, true);
    let extra_rows = ((wrapped_h / line_h).round().max(1.0) - 1.0).max(0.0);
    y += extra_rows * line_h;
    let mut line_start = last_para.len();
    for (idx, _) in last_para.char_indices().rev() {
        let (w, _) = measure_text_size(&last_para[idx..], font_size, false, 4096.0, false);
        if w > max_w {
            break;
        }
        line_start = idx;
    }
    let (dx, _) = measure_text_size(&last_para[line_start..], font_size, false, 4096.0, false);
    (dx.min(max_w), y, line_h)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_node<'a>(
    node: &WidgetNode,
    state: &JsonVal,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    dpi: f32,
    inputs: &HashMap<String, TextEditState>,
    focused_input: Option<&str>,
    prims: &mut Vec<OverlayPrimitive<'a>>,
    hits: &mut Vec<HitRegion>,
    depth: usize,
) {
    if depth > 10 || right <= left || bottom <= top {
        return;
    }
    match node.node_type.as_str() {
        "vstack" => {
            let gap = node.spacing.clamp(0.0, 32.0) * dpi;
            let mut y = top;
            for c in &node.children {
                let ch = measure_node_height(c, state, dpi).min((bottom - y).max(0.0));
                render_node(c, state, left, y, right, y + ch, dpi, inputs, focused_input, prims, hits, depth + 1);
                y += ch + gap;
            }
        }
        "hstack" => {
            let n = node.children.len();
            if n == 0 {
                return;
            }
            let gap = node.spacing.clamp(0.0, 32.0) * dpi;
            let cell_w = ((right - left - gap * ((n - 1) as f32)) / (n as f32)).max(12.0);
            for (i, c) in node.children.iter().enumerate() {
                let cl = left + (i as f32) * (cell_w + gap);
                render_node(c, state, cl, top, cl + cell_w, bottom, dpi, inputs, focused_input, prims, hits, depth + 1);
            }
        }
        "grid" => {
            let cols = node.columns.max(1);
            let gap = node.spacing.clamp(0.0, 24.0) * dpi;
            let cell_w = ((right - left - gap * ((cols - 1) as f32)) / (cols as f32)).max(12.0);
            let mut y = top;
            for chunk in node.children.chunks(cols) {
                let rh = chunk
                    .iter()
                    .map(|c| measure_node_height(c, state, dpi))
                    .fold(20.0 * dpi, f32::max);
                for (col, c) in chunk.iter().enumerate() {
                    let cl = left + (col as f32) * (cell_w + gap);
                    render_node(c, state, cl, y, cl + cell_w, y + rh, dpi, inputs, focused_input, prims, hits, depth + 1);
                }
                y += rh + gap;
            }
        }
        "card" => {
            let pad = (if node.padding > 0.0 { node.padding.min(28.0) } else { 10.0 }) * dpi;
            let rad = (if node.radius > 0.0 { node.radius.min(28.0) } else { 12.0 }) * dpi;
            let bg = parse_hex_argb(&node.bg, 0x1CFF_FFFF);
            let border = parse_hex_argb(&node.border, 0x2AFF_FFFF);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left,
                top,
                right,
                bottom,
                radius: rad,
                fill_argb: bg,
                border_argb: border,
                border_width: 1.0,
            }));
            if let Some(ch) = node.child.as_ref() {
                render_node(
                    ch,
                    state,
                    left + pad,
                    top + pad,
                    right - pad,
                    bottom - pad,
                    dpi,
                    inputs,
                    focused_input,
                    prims,
                    hits,
                    depth + 1,
                );
            } else if !node.children.is_empty() {
                let gap = node.spacing.clamp(0.0, 32.0) * dpi;
                let mut y = top + pad;
                for c in &node.children {
                    let ch = measure_node_height(c, state, dpi).min((bottom - pad - y).max(0.0));
                    render_node(c, state, left + pad, y, right - pad, y + ch, dpi, inputs, focused_input, prims, hits, depth + 1);
                    y += ch + gap;
                }
            }
        }
        "divider" => {
            let col = parse_hex_argb(&node.color, 0x2EFF_FFFF);
            let cy = (top + bottom) * 0.5;
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: left,
                y1: cy,
                x2: right,
                y2: cy,
                color_argb: col,
                stroke_width: 1.0,
            }));
        }
        "text" => {
            let raw = if !node.bind.is_empty() {
                resolve_path(state, &node.bind)
                    .map(|v| v.to_display_string())
                    .unwrap_or_default()
            } else {
                resolve_template(&node.text, state)
            };
            let sz = (if node.size > 0.0 { node.size.clamp(9.0, 56.0) } else { 12.5 }) * dpi;
            let fg = parse_hex_argb(&node.color, 0xFFFF_FFFF);
            let bold = matches!(node.weight.to_ascii_lowercase().as_str(), "bold" | "semibold" | "medium");
            let align = match node.align.to_ascii_lowercase().as_str() {
                "center" => OverlayTextAlign::Center,
                "end" | "right" => OverlayTextAlign::Trailing,
                _ => OverlayTextAlign::Leading,
            };
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: raw,
                left,
                top,
                right,
                bottom,
                font_size: sz,
                bold,
                color_argb: fg,
                align,
                valign_top: true,
                wrap: true,
                ellipsis: true,
            }));
        }
        "metric" => {
            let val = if !node.bind.is_empty() {
                resolve_path(state, &node.bind)
                    .map(|v| v.to_display_string())
                    .unwrap_or_else(|| "0".to_string())
            } else if !node.text.is_empty() {
                resolve_template(&node.text, state)
            } else {
                format!("{:.0}", node.value)
            };
            let unit = resolve_template(&node.unit, state);
            let label = resolve_template(&node.label, state);
            let sz = (if node.size > 0.0 { node.size.clamp(16.0, 48.0) } else { 26.0 }) * dpi;
            let txt = if unit.is_empty() {
                val
            } else {
                format!("{} {}", val, unit)
            };
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: txt,
                left,
                top,
                right,
                bottom: top + sz * 1.2,
                font_size: sz,
                bold: true,
                color_argb: 0xFFFF_FFFF,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
            if !label.is_empty() {
                prims.push(OverlayPrimitive::Text(OverlayRichText {
                    text: label,
                    left,
                    top: top + sz * 1.15,
                    right,
                    bottom,
                    font_size: 10.5 * dpi,
                    bold: false,
                    color_argb: 0xD7E2_E8F0,
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                }));
            }
        }
        "badge" => {
            let txt = if !node.bind.is_empty() {
                resolve_path(state, &node.bind)
                    .map(|v| v.to_display_string())
                    .unwrap_or_default()
            } else {
                resolve_template(&node.text, state)
            };
            let bg = parse_hex_argb(
                if !node.bg.is_empty() { &node.bg } else { &node.accent },
                0xA038_BDF8,
            );
            let fg = parse_hex_argb(&node.color, 0xFFFF_FFFF);
            let bw = ((txt.chars().count() as f32 * 10.5 + 16.0) * dpi).min(right - left);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left,
                top,
                right: left + bw,
                bottom: top + 20.0 * dpi,
                radius: 8.0 * dpi,
                fill_argb: bg,
                border_argb: 0,
                border_width: 0.0,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: txt,
                left,
                top,
                right: left + bw,
                bottom: top + 20.0 * dpi,
                font_size: 10.2 * dpi,
                bold: true,
                color_argb: fg,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
        }
        "progress" => {
            let pct = resolve_path(state, &node.bind)
                .and_then(|v| v.as_f64())
                .unwrap_or(node.value)
                .clamp(0.0, 100.0) as f32;
            let bar_h = (if node.height > 0.0 { node.height.clamp(4.0, 18.0) } else { 7.0 }) * dpi;
            let accent = parse_hex_argb(&node.accent, 0xFF38_BDF8);
            let label = resolve_template(&node.label, state);
            let mut y = top;
            if !label.is_empty() {
                prims.push(OverlayPrimitive::Text(OverlayRichText {
                    text: label,
                    left,
                    top: y,
                    right,
                    bottom: y + 16.0 * dpi,
                    font_size: 11.0 * dpi,
                    bold: false,
                    color_argb: 0xE6F1_F5F9,
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                }));
                y += 18.0 * dpi;
            }
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left,
                top: y,
                right,
                bottom: y + bar_h,
                radius: bar_h * 0.5,
                fill_argb: 0x24FF_FFFF,
                border_argb: 0,
                border_width: 0.0,
            }));
            if pct > 0.5 {
                let fw = ((right - left) * (pct / 100.0)).max(bar_h);
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left,
                    top: y,
                    right: (left + fw).min(right),
                    bottom: y + bar_h,
                    radius: bar_h * 0.5,
                    fill_argb: accent,
                    border_argb: 0,
                    border_width: 0.0,
                }));
            }
        }
        "ring" => {
            let pct = resolve_path(state, &node.bind)
                .and_then(|v| v.as_f64())
                .unwrap_or(node.value)
                .clamp(0.0, 100.0) as i32;
            let sz = (if node.size > 0.0 { node.size.clamp(48.0, 140.0) } else { 72.0 }) * dpi;
            let accent = parse_hex_argb(&node.accent, 0xFF38_BDF8);
            let label = resolve_template(&node.label, state);
            let cx = (left + right) * 0.5;
            append_ring_gauge_primitives(prims, cx, top, sz, &label, pct, accent, dpi);
        }
        "sparkline" => {
            let vals: Vec<f64> = resolve_path(state, &node.bind)
                .and_then(|v| match v {
                    JsonVal::Arr(arr) => Some(arr.iter().filter_map(|x| x.as_f64()).collect()),
                    _ => None,
                })
                .unwrap_or_else(|| node.values.clone());
            let h = (if node.height > 0.0 { node.height.clamp(24.0, 120.0) } else { 46.0 }) * dpi;
            let accent = parse_hex_argb(&node.accent, 0xFF38_BDF8);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left,
                top,
                right,
                bottom: top + h,
                radius: 10.0 * dpi,
                fill_argb: 0x12FF_FFFF,
                border_argb: 0,
                border_width: 0.0,
            }));
            if vals.len() >= 2 {
                let mut min_v = f64::MAX;
                let mut max_v = f64::MIN;
                for &v in &vals {
                    min_v = min_v.min(v);
                    max_v = max_v.max(v);
                }
                if (max_v - min_v).abs() < 1e-4 {
                    min_v -= 1.0;
                    max_v += 1.0;
                }
                let inner_l = left + 6.0 * dpi;
                let inner_w = (right - left - 12.0 * dpi).max(16.0);
                let inner_t = top + 5.0 * dpi;
                let inner_h = (h - 10.0 * dpi).max(10.0);
                let pts: Vec<(f32, f32)> = vals
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let x = inner_l + (i as f32 / (vals.len() - 1) as f32) * inner_w;
                        let norm = ((v - min_v) / (max_v - min_v)) as f32;
                        let y = inner_t + inner_h - norm * (inner_h - 4.0) - 2.0;
                        (x, y)
                    })
                    .collect();
                for w_pair in pts.windows(2) {
                    prims.push(OverlayPrimitive::Line(OverlayLine {
                        x1: w_pair[0].0,
                        y1: w_pair[0].1,
                        x2: w_pair[1].0,
                        y2: w_pair[1].1,
                        color_argb: accent,
                        stroke_width: 2.0 * dpi,
                    }));
                }
            }
        }
        "button" => {
            let label = if !node.bind.is_empty() {
                resolve_path(state, &node.bind)
                    .map(|v| v.to_display_string())
                    .unwrap_or_default()
            } else {
                resolve_template(if node.text.is_empty() { "操作" } else { &node.text }, state)
            };
            let solid = node.variant.eq_ignore_ascii_case("solid");
            let bg = if solid {
                parse_hex_argb(&node.accent, 0xD702_84C7)
            } else {
                0x1EFF_FFFF
            };
            let btn_bot = (top + 26.0 * dpi).min(bottom);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left,
                top,
                right,
                bottom: btn_bot,
                radius: 10.0 * dpi,
                fill_argb: bg,
                border_argb: 0x40FF_FFFF,
                border_width: 1.0,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: label,
                left,
                top,
                right,
                bottom: btn_bot,
                font_size: 11.5 * dpi,
                bold: true,
                color_argb: 0xFFFF_FFFF,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
            let action = resolve_template(&node.action, state);
            if !action.is_empty() {
                hits.push(HitRegion {
                    left,
                    top,
                    right,
                    bottom: btn_bot,
                    kind: HitRegionKind::Button {
                        action,
                        payload_tpl: node.payload.clone(),
                    },
                });
            }
        }
        "input" | "textarea" => {
            let is_textarea = node.node_type == "textarea";
            let key = if !node.name.trim().is_empty() {
                node.name.trim().to_string()
            } else if !node.bind.trim().is_empty() {
                node.bind.trim().to_string()
            } else {
                "input".to_string()
            };
            let initial = if !node.bind.is_empty() {
                resolve_path(state, &node.bind)
                    .map(|v| v.to_display_string())
                    .unwrap_or_default()
            } else {
                resolve_template(&node.text, state)
            };
            let edit_opt = inputs.get(&key);
            let focused = focused_input == Some(key.as_str());
            let (full_display, comp_start, comp_end, caret_byte, sel_range) =
                if let Some(ed) = edit_opt {
                    let (disp, cs, ce) = ed.display_text_with_composition();
                    let cb = ed.caret_byte_in_display().min(disp.len());
                    let sel = if focused && ed.composition.is_empty() {
                        ed.selection_range()
                    } else {
                        None
                    };
                    (disp, cs, ce, cb, sel)
                } else {
                    let len = initial.len();
                    (initial, len, len, len, None)
                };

            let box_h = if is_textarea {
                (if node.height > 0.0 { node.height.clamp(60.0, 360.0) } else { 120.0 }) * dpi
            } else {
                30.0 * dpi
            };
            let has_submit = !is_textarea && !node.submit_text.trim().is_empty();
            let submit_w = if has_submit { 56.0 * dpi } else { 0.0 };
            let box_r = if has_submit {
                (right - submit_w - 6.0 * dpi).max(left + 40.0)
            } else {
                right
            };
            let box_bot = (top + box_h).min(bottom);

            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left,
                top,
                right: box_r,
                bottom: box_bot,
                radius: 10.0 * dpi,
                fill_argb: 0x7D0F_172A,
                border_argb: if focused { 0xA038_BDF8 } else { 0x30FF_FFFF },
                border_width: if focused { 1.3 } else { 1.0 },
            }));
            let ph = if !node.placeholder.is_empty() {
                resolve_template(&node.placeholder, state)
            } else {
                "输入内容...".to_string()
            };
            let tx_l = left + 8.0 * dpi;
            let tx_t = top + 5.0 * dpi;
            let tx_r = (box_r - 8.0 * dpi).max(tx_l + 12.0);
            let tx_b = (box_bot - 5.0 * dpi).max(tx_t + 12.0);
            let font_sz = 11.8 * dpi;

            // Selection highlight (single-line exact span; multiline subtle highlight overlay)
            if focused && !full_display.is_empty() {
                if let Some((sel_s, sel_e)) = sel_range {
                    let sc = sel_s.min(full_display.len());
                    let ec = sel_e.min(full_display.len());
                    if sc < ec {
                        if !is_textarea {
                            let sx0 = (tx_l
                                + measure_text_size(
                                    &full_display[..sc],
                                    font_sz,
                                    false,
                                    4096.0,
                                    false,
                                )
                                .0)
                            .min(tx_r);
                            let sx1 = (tx_l
                                + measure_text_size(
                                    &full_display[..ec],
                                    font_sz,
                                    false,
                                    4096.0,
                                    false,
                                )
                                .0)
                            .min(tx_r);
                            if sx1 > sx0 + 0.5 {
                                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                                    left: sx0,
                                    top: top + 5.0 * dpi,
                                    right: sx1,
                                    bottom: box_bot - 5.0 * dpi,
                                    radius: 3.0 * dpi,
                                    fill_argb: 0x5538_BDF8,
                                    border_argb: 0,
                                    border_width: 0.0,
                                }));
                            }
                        } else {
                            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                                left: left + 3.0 * dpi,
                                top: top + 3.0 * dpi,
                                right: box_r - 3.0 * dpi,
                                bottom: box_bot - 3.0 * dpi,
                                radius: 7.0 * dpi,
                                fill_argb: 0x2638_BDF8,
                                border_argb: 0,
                                border_width: 0.0,
                            }));
                        }
                    }
                }
            }

            if full_display.is_empty() {
                if !focused {
                    prims.push(OverlayPrimitive::Text(OverlayRichText {
                        text: ph,
                        left: tx_l,
                        top: tx_t,
                        right: tx_r,
                        bottom: tx_b,
                        font_size: font_sz,
                        bold: false,
                        color_argb: 0x96CB_D5E1,
                        align: OverlayTextAlign::Leading,
                        valign_top: is_textarea,
                        wrap: is_textarea,
                        ellipsis: !is_textarea,
                    }));
                }
            } else {
                prims.push(OverlayPrimitive::Text(OverlayRichText {
                    text: full_display.clone(),
                    left: tx_l,
                    top: tx_t,
                    right: tx_r,
                    bottom: tx_b,
                    font_size: font_sz,
                    bold: false,
                    color_argb: 0xFFFF_FFFF,
                    align: OverlayTextAlign::Leading,
                    valign_top: is_textarea,
                    wrap: is_textarea,
                    ellipsis: !is_textarea,
                }));
            }

            if focused {
                let inner_w = (tx_r - tx_l).max(16.0);
                // Live IME composition underline
                if comp_start < comp_end && comp_end <= full_display.len() {
                    if !is_textarea {
                        let ux0 = (tx_l
                            + measure_text_size(
                                &full_display[..comp_start],
                                font_sz,
                                false,
                                4096.0,
                                false,
                            )
                            .0)
                        .min(tx_r);
                        let ux1 = (tx_l
                            + measure_text_size(
                                &full_display[..comp_end],
                                font_sz,
                                false,
                                4096.0,
                                false,
                            )
                            .0)
                        .min(tx_r);
                        if ux1 > ux0 + 0.5 {
                            let uy = box_bot - 5.0 * dpi;
                            prims.push(OverlayPrimitive::Line(OverlayLine {
                                x1: ux0,
                                y1: uy,
                                x2: ux1,
                                y2: uy,
                                color_argb: 0xFF38_BDF8,
                                stroke_width: (1.5 * dpi).max(1.2),
                            }));
                        }
                    } else {
                        let (sx, sy, lh) =
                            compute_multiline_caret_offset(&full_display, comp_start, font_sz, inner_w);
                        let (ex, ey, _) =
                            compute_multiline_caret_offset(&full_display, comp_end, font_sz, inner_w);
                        let ux0 = (tx_l + if (ey - sy).abs() < 1.0 { sx } else { 0.0 }).min(tx_r);
                        let ux1 = (tx_l + ex).min(tx_r);
                        let uy = (tx_t + ey + lh - 1.0 * dpi).min(tx_b);
                        if ux1 > ux0 + 0.5 && uy >= tx_t && uy <= tx_b {
                            prims.push(OverlayPrimitive::Line(OverlayLine {
                                x1: ux0,
                                y1: uy,
                                x2: ux1,
                                y2: uy,
                                color_argb: 0xFF38_BDF8,
                                stroke_width: (1.5 * dpi).max(1.2),
                            }));
                        }
                    }
                }

                // Caret line at exact cursor/composition end
                if !is_textarea {
                    let cdx = measure_text_size(
                        &full_display[..caret_byte],
                        font_sz,
                        false,
                        4096.0,
                        false,
                    )
                    .0;
                    let cx = (tx_l + cdx).min(tx_r - 1.0 * dpi);
                    prims.push(OverlayPrimitive::Line(OverlayLine {
                        x1: cx,
                        y1: top + 6.0 * dpi,
                        x2: cx,
                        y2: box_bot - 6.0 * dpi,
                        color_argb: 0xFFFF_FFFF,
                        stroke_width: (1.4 * dpi).max(1.2),
                    }));
                } else {
                    let (dx, dy, lh) =
                        compute_multiline_caret_offset(&full_display, caret_byte, font_sz, inner_w);
                    let cx = (tx_l + dx).min(tx_r - 1.0 * dpi);
                    let cy0 = (tx_t + dy + 1.0 * dpi).min(tx_b - 2.0 * dpi);
                    let cy1 = (tx_t + dy + lh - 1.0 * dpi).min(tx_b);
                    if cy1 > cy0 + 2.0 {
                        prims.push(OverlayPrimitive::Line(OverlayLine {
                            x1: cx,
                            y1: cy0,
                            x2: cx,
                            y2: cy1,
                            color_argb: 0xFFFF_FFFF,
                            stroke_width: (1.4 * dpi).max(1.2),
                        }));
                    }
                }
            }
            let action = resolve_template(&node.action, state);
            hits.push(HitRegion {
                left,
                top,
                right: box_r,
                bottom: box_bot,
                kind: HitRegionKind::Input {
                    key: key.clone(),
                    action: action.clone(),
                    is_textarea,
                },
            });
            if has_submit {
                let sl = box_r + 6.0 * dpi;
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: sl,
                    top,
                    right,
                    bottom: box_bot,
                    radius: 9.0 * dpi,
                    fill_argb: parse_hex_argb(&node.accent, 0xDC02_84C7),
                    border_argb: 0x4BFF_FFFF,
                    border_width: 1.0,
                }));
                prims.push(OverlayPrimitive::Text(OverlayRichText {
                    text: resolve_template(&node.submit_text, state),
                    left: sl,
                    top,
                    right,
                    bottom: box_bot,
                    font_size: 11.5 * dpi,
                    bold: true,
                    color_argb: 0xFFFF_FFFF,
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                }));
                if !action.is_empty() {
                    hits.push(HitRegion {
                        left: sl,
                        top,
                        right,
                        bottom: box_bot,
                        kind: HitRegionKind::Button {
                            action,
                            payload_tpl: format!("@{}", key),
                        },
                    });
                }
            }
        }
        "list" => {
            let max_items = if node.max_items > 0 { node.max_items.min(12) } else { 5 };
            let arr = resolve_path(state, &node.bind).and_then(|v| match v {
                JsonVal::Arr(a) => Some(a.as_slice()),
                _ => None,
            });
            let Some(items) = arr.filter(|a| !a.is_empty()) else {
                let empty = if node.empty_text.is_empty() { "暂无条目" } else { &node.empty_text };
                prims.push(OverlayPrimitive::Text(OverlayRichText {
                    text: empty.to_string(),
                    left,
                    top,
                    right,
                    bottom: top + 26.0 * dpi,
                    font_size: 11.5 * dpi,
                    bold: false,
                    color_argb: 0xBECB_D5E1,
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                }));
                return;
            };
            let mut y = top;
            let row_h = 30.0 * dpi;
            for item in items.iter().take(max_items) {
                if y + row_h > bottom + 2.0 {
                    break;
                }
                let title = item.get("title").map(|x| x.to_display_string()).unwrap_or_default();
                let sub = item.get("subtitle").map(|x| x.to_display_string()).unwrap_or_default();
                let badge = item.get("badge").map(|x| x.to_display_string()).unwrap_or_default();
                let act = item
                    .get("action")
                    .map(|x| x.to_display_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| resolve_template(&node.action, state));
                let payload = item.get("payload").map(|x| x.to_display_string()).unwrap_or_default();

                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left,
                    top: y,
                    right,
                    bottom: y + row_h,
                    radius: 9.0 * dpi,
                    fill_argb: 0x14FF_FFFF,
                    border_argb: 0x1EFF_FFFF,
                    border_width: 0.8,
                }));
                let text_r = if badge.is_empty() {
                    right - 8.0 * dpi
                } else {
                    let bl = (right - 58.0 * dpi).max(left + 40.0);
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: bl,
                        top: y + 5.0 * dpi,
                        right: right - 6.0 * dpi,
                        bottom: y + row_h - 5.0 * dpi,
                        radius: 6.0 * dpi,
                        fill_argb: 0x22FF_FFFF,
                        border_argb: 0,
                        border_width: 0.0,
                    }));
                    prims.push(OverlayPrimitive::Text(OverlayRichText {
                        text: badge,
                        left: bl,
                        top: y + 5.0 * dpi,
                        right: right - 6.0 * dpi,
                        bottom: y + row_h - 5.0 * dpi,
                        font_size: 9.8 * dpi,
                        bold: true,
                        color_argb: 0xFFFF_FFFF,
                        align: OverlayTextAlign::Center,
                        valign_top: false,
                        wrap: false,
                        ellipsis: true,
                    }));
                    bl - 6.0 * dpi
                };
                prims.push(OverlayPrimitive::Text(OverlayRichText {
                    text: if sub.is_empty() { title } else { format!("{} · {}", title, sub) },
                    left: left + 9.0 * dpi,
                    top: y,
                    right: text_r,
                    bottom: y + row_h,
                    font_size: 11.4 * dpi,
                    bold: false,
                    color_argb: 0xFFFF_FFFF,
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                }));
                if !act.is_empty() {
                    hits.push(HitRegion {
                        left,
                        top: y,
                        right,
                        bottom: y + row_h,
                        kind: HitRegionKind::Button {
                            action: act,
                            payload_tpl: payload,
                        },
                    });
                }
                y += row_h + 4.0 * dpi;
            }
        }
        _ => {}
    }
}
