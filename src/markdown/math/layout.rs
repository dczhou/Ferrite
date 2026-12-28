//! TeX box-model layout engine for egui.
//!
//! Converts a [`MathNode`] tree into positioned glyphs and vector strokes using
//! real `egui` font metrics. No JavaScript runtime, HTML widget, or WebView.

use std::sync::Arc;

use eframe::egui::{self, Color32, FontId, Galley};

use super::ast::{AtomClass, ColAlign, GlyphStyle, MathNode, RuleLine, ScriptPos};
use super::family_math;

/// A drawable primitive in a laid-out formula, in parent baseline coordinates
/// (origin = left end of baseline; `y` increases downward).
#[derive(Debug, Clone)]
pub enum DrawItem {
    Galley {
        galley: Arc<Galley>,
        /// Offset of galley top-left from baseline origin.
        offset: egui::Vec2,
    },
    Line {
        from: egui::Pos2,
        to: egui::Pos2,
        width: f32,
    },
    Polyline {
        points: Vec<egui::Pos2>,
        width: f32,
    },
}

/// A laid-out box with TeX baseline metrics.
#[derive(Debug, Clone)]
pub struct MathBox {
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    pub items: Vec<DrawItem>,
}

impl MathBox {
    pub fn empty() -> Self {
        Self {
            width: 0.0,
            ascent: 0.0,
            descent: 0.0,
            items: Vec::new(),
        }
    }

    pub fn total_height(&self) -> f32 {
        self.ascent + self.descent
    }

    pub fn shift(&mut self, dx: f32, dy: f32) {
        for item in &mut self.items {
            match item {
                DrawItem::Galley { offset, .. } => {
                    offset.x += dx;
                    offset.y += dy;
                }
                DrawItem::Line { from, to, .. } => {
                    from.x += dx;
                    from.y += dy;
                    to.x += dx;
                    to.y += dy;
                }
                DrawItem::Polyline { points, .. } => {
                    for p in points {
                        p.x += dx;
                        p.y += dy;
                    }
                }
            }
        }
    }
}

/// Layout parameters (base font size, default text color, editor font choice).
pub struct LayoutContext<'a> {
    pub base_font_size: f32,
    pub color: Color32,
    pub editor_font: &'a crate::config::EditorFont,
}

#[derive(Clone, Copy)]
pub struct BoxStyle {
    pub size_scale: f32,
    pub color: Option<(u8, u8, u8)>,
}

impl BoxStyle {
    pub fn root() -> Self {
        Self {
            size_scale: 1.0,
            color: None,
        }
    }
}

fn resolve_color(lctx: &LayoutContext<'_>, style: BoxStyle) -> Color32 {
    style
        .color
        .map(|(r, g, b)| Color32::from_rgb(r, g, b))
        .unwrap_or(lctx.color)
}

fn measure_text(
    ctx: &egui::Context,
    text: &str,
    font_size: f32,
    glyph_style: GlyphStyle,
    color: Color32,
    editor_font: &crate::config::EditorFont,
) -> MathBox {
    if text.is_empty() {
        return MathBox::empty();
    }
    let family = match glyph_style {
        GlyphStyle::Upright | GlyphStyle::Italic => family_math(),
        GlyphStyle::Text => crate::fonts::get_styled_font_family(false, false, editor_font),
        GlyphStyle::Monospace => egui::FontFamily::Monospace,
    };
    let galley =
        ctx.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), FontId::new(font_size, family), color));
    let baseline_offset = galley
        .rows
        .first()
        .map(|r| r.pos.y + r.glyphs.first().map(|g| g.pos.y).unwrap_or(0.0))
        .unwrap_or(font_size * 0.8);
    let mesh = galley.mesh_bounds;
    let ascent = (baseline_offset - mesh.min.y).max(font_size * 0.4);
    let descent = (mesh.max.y - baseline_offset).clamp(0.0, font_size * 0.45);
    let adv: f32 = galley
        .rows
        .first()
        .map(|r| r.glyphs.iter().map(|gl| gl.advance_width).sum())
        .unwrap_or(0.0);
    let width = if adv > 0.0 { adv } else { galley.size().x }.max(font_size * 0.2);
    MathBox {
        width,
        ascent,
        descent,
        items: vec![DrawItem::Galley {
            galley,
            offset: egui::vec2(0.0, -baseline_offset),
        }],
    }
}

fn ink_bounds(items: &[DrawItem]) -> (f32, f32, f32) {
    // (left, top, bottom) relative to box origin
    let mut left = 0.0_f32;
    let mut top = 0.0_f32;
    let mut bottom = 0.0_f32;
    for it in items {
        match it {
            DrawItem::Galley { offset, galley, .. } => {
                let m = galley.mesh_bounds;
                left = left.min(offset.x + m.min.x);
                top = top.min(offset.y + m.min.y);
                bottom = bottom.max(offset.y + m.max.y);
            }
            DrawItem::Line { from, to, width } => {
                let hw = width * 0.5;
                top = top.min(from.y.min(to.y) - hw);
                bottom = bottom.max(from.y.max(to.y) + hw);
            }
            DrawItem::Polyline { points, width } => {
                for p in points {
                    top = top.min(p.y - width * 0.5);
                    bottom = bottom.max(p.y + width * 0.5);
                }
            }
        }
    }
    (left, top, bottom)
}

/// TeX inter-atom glue in em units (The TeXbook Ch. 18).
fn mu_spacing(left: AtomClass, right: AtomClass) -> f32 {
    use AtomClass::*;
    // Standard TeX inter-math spacing (The TeXbook, Ch. 18):
    // thin = 3mu, medium = 4mu, thick = 5mu (1em = 18mu).
    let mu = match (left, right) {
        (Ordinary, Operator)
        | (Operator, Ordinary)
        | (Operator, Operator)
        | (Operator, Opening)
        | (Opening, Operator)
        | (Closing, Operator)
        | (Closing, Ordinary)
        | (Punctuation, Ordinary)
        | (Punctuation, Operator)
        | (Punctuation, Relation)
        | (Punctuation, Opening)
        | (Punctuation, Closing)
        | (Punctuation, Punctuation)
        | (Inner, Operator)
        | (Inner, Ordinary)
        | (Inner, Opening)
        | (Inner, Punctuation)
        | (Inner, Inner) => 3.0,
        (Ordinary, Binary)
        | (Binary, Ordinary)
        | (Binary, Operator)
        | (Operator, Binary)
        | (Binary, Opening)
        | (Closing, Binary)
        | (Binary, Closing)
        | (Inner, Binary) => 4.0,
        (Ordinary, Relation)
        | (Relation, Ordinary)
        | (Operator, Relation)
        | (Relation, Operator)
        | (Relation, Opening)
        | (Closing, Relation)
        | (Relation, Closing)
        | (Inner, Relation)
        | (Relation, Inner) => 5.0,
        _ => 0.0,
    };
    mu / 18.0
}

fn is_accent_char(text: &str) -> bool {
    matches!(
        text.trim(),
        "^" | "ˆ" | "‾" | "¯" | "→" | "˙" | "~" | "˜" | "¨" | "⃗"
    )
}

pub fn layout_math(
    ctx: &egui::Context,
    node: &MathNode,
    lctx: &LayoutContext<'_>,
    font_size: f32,
) -> MathBox {
    let lctx_scaled = LayoutContext {
        base_font_size: font_size,
        color: lctx.color,
        editor_font: lctx.editor_font,
    };
    layout_node(ctx, node, &lctx_scaled, BoxStyle::root(), false, 0)
}

fn layout_row(
    ctx: &egui::Context,
    items: &[MathNode],
    lctx: &LayoutContext<'_>,
    style: BoxStyle,
    cramped: bool,
    depth: usize,
) -> MathBox {
    let em = lctx.base_font_size * style.size_scale;
    let mut placed: Vec<(MathBox, f32)> = Vec::new();
    let mut prev_atom: Option<AtomClass> = None;
    let mut prev_spacing_break = true;
    let mut pending_space: Option<f32> = None;

    for node in items {
        if let MathNode::Row(inner) = node {
            if inner.is_empty() {
                continue;
            }
        }
        if let MathNode::Space(w) = node {
            let px = em * *w;
            pending_space = Some(pending_space.unwrap_or(0.0) + px);
            prev_spacing_break = true;
            continue;
        }

        let mut atom = node.atom_class();
        if let MathNode::Symbol { text, .. } = node {
            if text == "/" {
                atom = AtomClass::Ordinary;
            }
        }
        if matches!(
            node,
            MathNode::Symbol {
                atom: AtomClass::Binary,
                text,
                ..
            } if text != "/"
        ) {
            let unary = prev_spacing_break
                || matches!(
                    prev_atom,
                    Some(AtomClass::Binary | AtomClass::Relation | AtomClass::Opening)
                );
            if unary {
                atom = AtomClass::Ordinary;
            }
        }

        let auto_gap = if prev_spacing_break || prev_atom.is_none() {
            0.0
        } else {
            let factor = if cramped { 0.5 } else { 1.0 };
            mu_spacing(prev_atom.unwrap_or(AtomClass::Ordinary), atom) * em * factor
        };
        let gap = pending_space.take().map_or(auto_gap, |sp| sp + auto_gap);
        let b = layout_node(ctx, node, lctx, style, cramped, depth + 1);
        placed.push((b, gap));
        prev_atom = Some(atom);
        prev_spacing_break = false;
    }

    let mut out = MathBox::empty();
    let leading = pending_space.unwrap_or(0.0).max(0.0);
    let mut x_cursor = leading;
    for (mut b, gap) in placed {
        let x = x_cursor + gap;
        out.width = x + b.width;
        out.ascent = out.ascent.max(b.ascent);
        out.descent = out.descent.max(b.descent);
        b.shift(x, 0.0);
        out.items.extend(b.items);
        x_cursor = out.width;
    }
    out
}

fn layout_node(
    ctx: &egui::Context,
    node: &MathNode,
    lctx: &LayoutContext<'_>,
    style: BoxStyle,
    cramped: bool,
    depth: usize,
) -> MathBox {
    if depth > 128 {
        return MathBox::empty();
    }
    let em = lctx.base_font_size * style.size_scale;
    let color = resolve_color(lctx, style);

    match node {
        MathNode::Row(items) => layout_row(ctx, items, lctx, style, cramped, depth + 1),
        MathNode::Text {
            text,
            style: gs,
            color: c,
        } => {
            let col = c
                .map(|(r, g, b)| Color32::from_rgb(r, g, b))
                .unwrap_or(color);
            measure_text(ctx, text, em, *gs, col, lctx.editor_font)
        }
        MathNode::Symbol {
            text,
            style: gs,
            color: c,
            large_op,
            ..
        } => {
            let col = c
                .map(|(r, g, b)| Color32::from_rgb(r, g, b))
                .unwrap_or(color);
            let scale = if *large_op { 1.22 } else { 1.0 };
            measure_text(ctx, text, em * scale, *gs, col, lctx.editor_font)
        }
        MathNode::Space(w) => MathBox {
            width: (em * *w).max(0.0),
            ascent: 0.0,
            descent: 0.0,
            items: Vec::new(),
        },
        MathNode::Fraction {
            num,
            den,
            rule,
            bar_thickness,
        } => {
            let child_scale = if style.size_scale >= 0.95 { 0.85 } else { 1.0 };
            let cstyle = BoxStyle {
                size_scale: style.size_scale * child_scale,
                ..style
            };
            let num_b = layout_node(ctx, num, lctx, cstyle, false, depth + 1);
            let den_b = layout_node(ctx, den, lctx, cstyle, true, depth + 1);
            let bar = bar_thickness
                .map(|t| em * t)
                .unwrap_or((em * 0.06).max(0.8));
            let width = num_b.width.max(den_b.width) + em * 0.1;
            // Math axis height is ABOVE the baseline, so its screen y is `-axis`.
            let axis = em * 0.25;

            let (num_dy, den_dy) = if *rule {
                (
                    -axis - bar * 0.5 - em * 0.22 - num_b.descent,
                    -axis + bar * 0.5 + em * 0.2 + den_b.ascent,
                )
            } else {
                (-(num_b.descent + em * 0.14), den_b.ascent + em * 0.14)
            };

            let mut items = Vec::new();
            let mut nb = num_b;
            nb.shift((width - nb.width) * 0.5, num_dy);
            items.extend(nb.items);
            if *rule {
                items.push(DrawItem::Line {
                    from: egui::pos2(0.0, -axis),
                    to: egui::pos2(width, -axis),
                    width: bar,
                });
            }
            let mut db = den_b;
            db.shift((width - db.width) * 0.5, den_dy);
            items.extend(db.items);

            let (_, top, bottom) = ink_bounds(&items);
            MathBox {
                width,
                ascent: (-top).max(0.0),
                descent: bottom.max(0.0),
                items,
            }
        }
        MathNode::Radical { radicand, index } => {
            let rad_b = layout_node(ctx, radicand, lctx, style, cramped, depth + 1);
            let pad = (em * 0.08).max(0.8);
            let line_w = (em * 0.055).max(0.8);
            let surd_width = (em * 0.58).max(rad_b.width * 0.1).min(em * 0.85);
            let top_line_y = -rad_b.ascent - pad;
            let bottom_y = rad_b.descent.min(em * 0.4);
            let content_x = surd_width;
            let content_width = content_x + rad_b.width + pad * 0.4;

            let radical_pts = vec![
                egui::pos2(0.0, -em * 0.2),
                egui::pos2(surd_width * 0.28, -em * 0.05),
                egui::pos2(surd_width * 0.58, bottom_y + line_w),
                egui::pos2(surd_width, top_line_y),
            ];
            let mut items = vec![
                DrawItem::Polyline {
                    points: radical_pts,
                    width: line_w,
                },
                DrawItem::Line {
                    from: egui::pos2(surd_width, top_line_y),
                    to: egui::pos2(content_width, top_line_y),
                    width: line_w,
                },
            ];
            let mut rb = rad_b;
            rb.shift(content_x, 0.0);
            let mut ascent = -top_line_y + line_w * 0.5;
            let descent = rb.descent.max(bottom_y);
            items.extend(rb.items);

            if let Some(idx) = index {
                let istyle = BoxStyle {
                    size_scale: style.size_scale * 0.6,
                    ..style
                };
                let mut ib = layout_node(ctx, idx, lctx, istyle, true, depth + 1);
                let idx_col_w = ib.width + em * 0.06;
                let iy = -(ascent * 0.7);
                ib.shift(0.0, iy);
                for it in &mut items {
                    shift_item(it, idx_col_w, 0.0);
                }
                let mut combined = ib.items;
                combined.extend(items);
                items = combined;
                ascent = ascent.max(-(iy - ib.ascent));
                let (_, top, bottom) = ink_bounds(&items);
                return MathBox {
                    width: idx_col_w + content_width,
                    ascent: (-top).max(ascent),
                    descent: bottom.max(descent),
                    items,
                };
            }
            MathBox {
                width: content_width,
                ascent,
                descent,
                items,
            }
        }
        MathNode::Scripts {
            base,
            sub,
            sup,
            pos,
        } => {
            // Accent script? (`Script { AboveBelow }` with `^`, `‾`, `→`, etc.)
            if matches!(pos, ScriptPos::AboveBelow) {
                if let Some(sup_n) = sup {
                    let accent_text = match sup_n.as_ref() {
                        MathNode::Symbol { text, .. } => Some(text.as_str()),
                        _ => None,
                    };
                    if let Some(t) = accent_text {
                        if is_accent_char(t) {
                            return layout_accent(ctx, base, sub, t, lctx, style, em, depth);
                        }
                    }
                }
            }

            let base_b = layout_node(ctx, base, lctx, style, cramped, depth + 1);
            let sstyle = BoxStyle {
                size_scale: style.size_scale * 0.7,
                ..style
            };
            match pos {
                ScriptPos::AboveBelow => {
                    layout_limits(ctx, base_b, sub, sup, lctx, sstyle, em, depth)
                }
                ScriptPos::Right => {
                    let sub_b = sub
                        .as_ref()
                        .map(|n| layout_node(ctx, n, lctx, sstyle, true, depth + 1));
                    let sup_b = sup
                        .as_ref()
                        .map(|n| layout_node(ctx, n, lctx, sstyle, true, depth + 1));
                    let script_x = base_b.width + em * 0.02;
                    let script_w = sub_b
                        .as_ref()
                        .map(|b| b.width)
                        .unwrap_or(0.0)
                        .max(sup_b.as_ref().map(|b| b.width).unwrap_or(0.0));
                    let sup_shift = -(base_b.ascent * 0.45).max(em * 0.42);
                    let sub_shift = (em * 0.24).max(1.0);

                    let mut items = base_b.items;
                    let mut ascent = base_b.ascent;
                    let mut descent = base_b.descent;
                    if let Some(mut sb) = sup_b {
                        sb.shift(script_x, sup_shift);
                        ascent = ascent.max(sb.ascent - sup_shift);
                        items.extend(sb.items);
                    }
                    if let Some(mut bb) = sub_b {
                        bb.shift(script_x, sub_shift);
                        descent = descent.max(bb.descent + sub_shift);
                        items.extend(bb.items);
                    }
                    MathBox {
                        width: script_x + script_w + em * 0.03,
                        ascent,
                        descent,
                        items,
                    }
                }
            }
        }
        MathNode::Delimited {
            left,
            right,
            body,
            stretchy,
            ..
        } => {
            let body_b = layout_node(ctx, body, lctx, style, cramped, depth + 1);
            layout_delimited(
                ctx, *left, *right, body_b, *stretchy, lctx, em, color, depth,
            )
        }
        MathNode::Matrix {
            rows,
            alignments,
            row_gaps,
            hlines,
            vlines,
            ..
        } => layout_matrix(
            ctx, rows, alignments, row_gaps, hlines, vlines, lctx, style, depth,
        ),
        MathNode::Negation(inner) => {
            let b = layout_node(ctx, inner, lctx, style, cramped, depth + 1);
            let w = (em * 0.05).max(0.8);
            let mut items = b.items;
            items.push(DrawItem::Polyline {
                points: vec![
                    egui::pos2(b.width * 0.12, -em * 0.22),
                    egui::pos2(b.width * 0.88, em * 0.02),
                ],
                width: w,
            });
            MathBox {
                width: b.width,
                ascent: b.ascent,
                descent: b.descent,
                items,
            }
        }
        MathNode::Error { message } => measure_text(
            ctx,
            &format!("⚠ {message}"),
            em * 0.78,
            GlyphStyle::Text,
            Color32::from_rgb(205, 75, 55),
            lctx.editor_font,
        ),
    }
}

fn layout_accent(
    ctx: &egui::Context,
    base: &MathNode,
    sub: &Option<Box<MathNode>>,
    accent: &str,
    lctx: &LayoutContext<'_>,
    style: BoxStyle,
    em: f32,
    depth: usize,
) -> MathBox {
    let base_b = layout_node(ctx, base, lctx, style, cramped_for_sub(base), depth + 1);
    let stroke = (em * 0.055).max(0.8);
    let w = base_b.width;
    let y = -base_b.ascent - em * 0.08;
    let mut items = Vec::new();
    let mut extra_ascent = em * 0.22;

    match accent.trim() {
        "‾" | "¯" => {
            items.push(DrawItem::Line {
                from: egui::pos2(0.0, y),
                to: egui::pos2(w, y),
                width: stroke,
            });
        }
        "→" | "⃗" => {
            items.push(DrawItem::Line {
                from: egui::pos2(0.0, y),
                to: egui::pos2(w, y),
                width: stroke,
            });
            let head = em * 0.18;
            items.push(DrawItem::Polyline {
                points: vec![
                    egui::pos2(w - head, y - head * 0.65),
                    egui::pos2(w, y),
                    egui::pos2(w - head, y + head * 0.65),
                ],
                width: stroke,
            });
            extra_ascent = em * 0.26;
        }
        "^" | "ˆ" => {
            let cw = (w * 0.7).min(em * 0.65);
            let x0 = (w - cw) * 0.5;
            items.push(DrawItem::Polyline {
                points: vec![
                    egui::pos2(x0, y + em * 0.12),
                    egui::pos2(x0 + cw * 0.5, y - em * 0.02),
                    egui::pos2(x0 + cw, y + em * 0.12),
                ],
                width: stroke,
            });
        }
        "˙" => {
            items.push(DrawItem::Line {
                from: egui::pos2(w * 0.5, y + em * 0.02),
                to: egui::pos2(w * 0.5, y),
                width: stroke * 1.6,
            });
        }
        "~" | "˜" => {
            let tw = (w * 0.6).min(em * 0.7);
            let x0 = (w - tw) * 0.5;
            let ty = y + em * 0.04;
            items.push(DrawItem::Polyline {
                points: vec![
                    egui::pos2(x0, ty + em * 0.03),
                    egui::pos2(x0 + tw * 0.25, ty - em * 0.05),
                    egui::pos2(x0 + tw * 0.75, ty + em * 0.05),
                    egui::pos2(x0 + tw, ty - em * 0.03),
                ],
                width: stroke,
            });
        }
        _ => {
            let gs = style.color;
            let acol = gs
                .map(|(r, g, b)| Color32::from_rgb(r, g, b))
                .unwrap_or(lctx.color);
            let ab = measure_text(
                ctx,
                accent,
                em * 0.85,
                GlyphStyle::Upright,
                acol,
                lctx.editor_font,
            );
            for mut item in ab.items {
                if let DrawItem::Galley { ref mut offset, .. } = item {
                    offset.x += (w - ab.width) * 0.5;
                    offset.y += y - ab.ascent;
                }
                items.push(item);
            }
        }
    }

    if let Some(sub_n) = sub {
        let sstyle = BoxStyle {
            size_scale: style.size_scale * 0.7,
            ..style
        };
        let mut sb = layout_node(ctx, sub_n, lctx, sstyle, true, depth + 1);
        let sx = (w - sb.width) * 0.5;
        let sy = base_b.descent + em * 0.2 + sb.ascent;
        sb.shift(sx, sy);
        items.extend(sb.items);
    }

    let mut all = items;
    all.extend(base_b.items);
    let (_, top, bottom) = ink_bounds(&all);
    MathBox {
        width: w.max(em * 0.6),
        ascent: (-top).max(base_b.ascent + extra_ascent * 0.4),
        descent: bottom.max(base_b.descent),
        items: all,
    }
}

fn cramped_for_sub(_n: &MathNode) -> bool {
    true
}

fn layout_limits(
    ctx: &egui::Context,
    base_b: MathBox,
    sub: &Option<Box<MathNode>>,
    sup: &Option<Box<MathNode>>,
    lctx: &LayoutContext<'_>,
    sstyle: BoxStyle,
    em: f32,
    depth: usize,
) -> MathBox {
    let mut items = Vec::new();
    let mut width = base_b.width;
    let gap = em * 0.2;

    if let Some(sup_n) = sup {
        let mut sb = layout_node(ctx, sup_n, lctx, sstyle, true, depth + 1);
        let sx = (base_b.width - sb.width) * 0.5;
        let sy = -(base_b.ascent + gap + sb.descent);
        sb.shift(sx, sy);
        width = width.max(sx + sb.width).max(sb.width);
        items.extend(sb.items);
    }
    if let Some(sub_n) = sub {
        let mut bb = layout_node(ctx, sub_n, lctx, sstyle, true, depth + 1);
        let bx = (base_b.width - bb.width) * 0.5;
        let by = base_b.descent + gap + bb.ascent;
        bb.shift(bx, by);
        width = width.max(bx + bb.width).max(bb.width);
        items.extend(bb.items);
    }
    let mut base_shifted = base_b;
    base_shifted.shift((width - base_shifted.width) * 0.5, 0.0);
    items.extend(base_shifted.items);
    let (_, top, bottom) = ink_bounds(&items);
    MathBox {
        width,
        ascent: (-top).max(0.0),
        descent: bottom.max(0.0),
        items,
    }
}

fn layout_delimited(
    ctx: &egui::Context,
    left: Option<char>,
    right: Option<char>,
    body_b: MathBox,
    stretchy: bool,
    _lctx: &LayoutContext<'_>,
    em: f32,
    color: Color32,
    _depth: usize,
) -> MathBox {
    let body_total = body_b
        .total_height()
        .max(if stretchy { em * 0.9 } else { em * 1.05 });
    let left_glyph = left.and_then(|c| match c {
        '.' | '\0' => None,
        other => Some(other),
    });
    let right_glyph = right.and_then(|c| match c {
        '.' | '\0' => None,
        other => Some(other),
    });

    let target_total = if stretchy {
        // TeX \delimitershortfall: aim to cover body extent with small margin.
        body_total * 1.02
    } else {
        em
    };

    let pad = em * 0.08;
    let mut items = Vec::new();
    let mut x = 0.0_f32;

    if let Some(c) = left_glyph {
        let (dw, dl_items) = draw_delimiter(ctx, c, target_total, em, color);
        for mut it in dl_items {
            shift_item(&mut it, x, 0.0);
            items.push(it);
        }
        x += dw;
    } else if left.is_some() {
        x += em * 0.03;
    }

    // Center body vertically on the math axis (screen y = -axis) when stretchy.
    let axis = em * 0.25;
    let body_center_y = (body_b.descent - body_b.ascent) * 0.5;
    let body_dy = if stretchy {
        (-axis) - body_center_y
    } else {
        0.0
    };
    let mut shifted_body = body_b.clone();
    shifted_body.shift(x + pad, body_dy);
    let body_x = x + pad;
    items.extend(shifted_body.items);
    let body_right = body_x + body_b.width;

    let mut end_x = body_right + pad;
    if let Some(c) = right_glyph {
        let (dw, dr_items) = draw_delimiter(ctx, c, target_total, em, color);
        for mut it in dr_items {
            shift_item(&mut it, end_x, 0.0);
            items.push(it);
        }
        end_x += dw;
    } else if right.is_some() {
        end_x += em * 0.03;
    }

    let (left_ink, top, bottom) = ink_bounds(&items);
    let left_clip = (-left_ink).max(0.0);
    if left_clip > 0.0 {
        for it in &mut items {
            shift_item(it, left_clip, 0.0);
        }
    }
    MathBox {
        width: end_x + left_clip,
        ascent: (-top).max(0.0),
        descent: bottom.max(0.0),
        items,
    }
}

fn shift_item(item: &mut DrawItem, dx: f32, dy: f32) {
    match item {
        DrawItem::Galley { offset, .. } => {
            offset.x += dx;
            offset.y += dy;
        }
        DrawItem::Line { from, to, .. } => {
            from.x += dx;
            from.y += dy;
            to.x += dx;
            to.y += dy;
        }
        DrawItem::Polyline { points, .. } => {
            for p in points {
                p.x += dx;
                p.y += dy;
            }
        }
    }
}

/// Draw a delimiter centered on the math axis with total vertical extent
/// `target_total` (scaled up via glyph size up to a cap, then vector segments).
fn draw_delimiter(
    ctx: &egui::Context,
    c: char,
    target_total: f32,
    em: f32,
    color: Color32,
) -> (f32, Vec<DrawItem>) {
    let axis = em * 0.25; // screen y of math axis = -axis
    let family = family_math();

    let measure_glyph = |size: f32| -> (MathBox, f32) {
        let g = ctx.fonts_mut(|f| {
            f.layout_no_wrap(c.to_string(), FontId::new(size, family.clone()), color)
        });
        let bl = g
            .rows
            .first()
            .map(|r| r.pos.y + r.glyphs.first().map(|g| g.pos.y).unwrap_or(0.0))
            .unwrap_or(size * 0.8);
        let m = g.mesh_bounds;
        // Advance width from glyph advance_width (not row box width, which has trailing padding).
        let adv = g
            .rows
            .first()
            .map(|r| r.glyphs.iter().map(|gl| gl.advance_width).sum::<f32>())
            .unwrap_or(size * 0.6);
        let ascent = (bl - m.min.y).max(0.0);
        let descent = (m.max.y - bl).max(0.0);
        (
            MathBox {
                width: adv.max(m.width()),
                ascent,
                descent,
                items: vec![DrawItem::Galley {
                    galley: g,
                    offset: egui::vec2(0.0, -bl),
                }],
            },
            m.height(),
        )
    };

    // Moderate sizes: scale the font glyph (up to 1.75em) so it blends naturally with text.
    let max_font_size = em * 1.75;
    let mut size = em;
    while size < max_font_size {
        let (_, ink_h) = measure_glyph(size);
        if ink_h >= target_total {
            break;
        }
        size *= 1.15;
    }
    let (gb, ink_h) = measure_glyph(size);

    if target_total <= ink_h * 1.06 {
        // Center glyph around math axis (-axis) by its ink bounds.
        let center_y = (gb.descent - gb.ascent) * 0.5;
        let dy = (-axis) - center_y;
        let mut items = gb.items;
        for it in &mut items {
            shift_item(it, 0.0, dy);
        }
        return (gb.width, items);
    }

    // Tall delimiters (matrices, tall fractions): exact vector geometry centered on -axis.
    let total = target_total;
    let mid_y = -axis;
    let top_y = mid_y - total * 0.5;
    let bot_y = mid_y + total * 0.5;
    let stroke = (em * 0.058).max(0.9);

    let poly = |pts: Vec<egui::Pos2>, w: f32| -> (f32, Vec<DrawItem>) {
        (
            w,
            vec![DrawItem::Polyline {
                points: pts,
                width: stroke,
            }],
        )
    };

    match c {
        '[' | ']' => {
            let w = em * 0.34;
            let pts = if c == '[' {
                vec![
                    egui::pos2(w, top_y),
                    egui::pos2(0.0, top_y),
                    egui::pos2(0.0, bot_y),
                    egui::pos2(w, bot_y),
                ]
            } else {
                vec![
                    egui::pos2(0.0, top_y),
                    egui::pos2(w, top_y),
                    egui::pos2(w, bot_y),
                    egui::pos2(0.0, bot_y),
                ]
            };
            return poly(pts, w + stroke);
        }
        '(' | ')' => {
            // Smooth parabolic curve: x(t) = w * (2t - 1)^2, y(t) = top + t*(bot - top).
            let w = em * 0.36;
            let steps = 16;
            let mut pts = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let u = 2.0 * t - 1.0;
                let x = w * u * u;
                let y = top_y + t * (bot_y - top_y);
                pts.push(egui::pos2(if c == '(' { x } else { w - x }, y));
            }
            return poly(pts, w + stroke);
        }
        '{' | '}' => {
            // TeX-style brace with left-pointing middle cusp for `{` (mirrored for `}`).
            let w = em * 0.42;
            let cusp_y = mid_y;
            let hook = (total * 0.09).min(em * 0.35);
            let raw = [
                (w, top_y),
                (w * 0.55, top_y),
                (w * 0.4, top_y + hook * 0.45),
                (w * 0.4, cusp_y - hook * 1.8),
                (w * 0.28, cusp_y - hook * 0.7),
                (0.0, cusp_y),
                (w * 0.28, cusp_y + hook * 0.7),
                (w * 0.4, cusp_y + hook * 1.8),
                (w * 0.4, bot_y - hook * 0.45),
                (w * 0.55, bot_y),
                (w, bot_y),
            ];
            let pts: Vec<egui::Pos2> = raw
                .iter()
                .map(|(x, y)| egui::pos2(if c == '{' { *x } else { w - x }, *y))
                .collect();
            return poly(pts, w + stroke);
        }
        _ => {
            // Fallback (e.g. angled brackets): single stretched glyph centered on math axis.
            let max_s = em * 4.0;
            let mut fs = size;
            while fs < max_s {
                let (_, ih) = measure_glyph(fs);
                if ih >= target_total {
                    break;
                }
                fs *= 1.2;
            }
            let (gb2, _) = measure_glyph(fs);
            let center_y = (gb2.descent - gb2.ascent) * 0.5;
            let dy = mid_y - center_y;
            let mut items = gb2.items;
            for it in &mut items {
                shift_item(it, 0.0, dy);
            }
            return (gb2.width, items);
        }
    }
}

fn layout_matrix(
    ctx: &egui::Context,
    rows: &[Vec<MathNode>],
    alignments: &[ColAlign],
    row_gaps: &[f32],
    hlines: &[(usize, RuleLine)],
    vlines: &[RuleLine],
    lctx: &LayoutContext<'_>,
    style: BoxStyle,
    depth: usize,
) -> MathBox {
    if rows.is_empty() {
        return MathBox::empty();
    }
    let em = lctx.base_font_size * style.size_scale;
    let num_cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let mut col_widths = vec![0.0_f32; num_cols];
    let mut cell_boxes: Vec<Vec<MathBox>> = Vec::with_capacity(rows.len());
    let mut row_ascent = vec![0.0_f32; rows.len()];
    let mut row_descent = vec![0.0_f32; rows.len()];

    for (r_idx, row) in rows.iter().enumerate() {
        let mut cells = Vec::with_capacity(num_cols);
        for c_idx in 0..num_cols {
            let node = row.get(c_idx).cloned().unwrap_or(MathNode::Row(Vec::new()));
            let cb = layout_node(ctx, &node, lctx, style, false, depth + 1);
            col_widths[c_idx] = col_widths[c_idx].max(cb.width);
            row_ascent[r_idx] = row_ascent[r_idx].max(cb.ascent);
            row_descent[r_idx] = row_descent[r_idx].max(cb.descent);
            cells.push(cb);
        }
        // Minimum cell row height for empty cells
        row_ascent[r_idx] = row_ascent[r_idx].max(em * 0.5);
        row_descent[r_idx] = row_descent[r_idx].max(em * 0.2);
        cell_boxes.push(cells);
    }

    let col_gap = em * 0.85;
    let mut col_x = vec![0.0_f32; num_cols];
    let mut x = 0.0_f32;
    for c in 0..num_cols {
        col_x[c] = x;
        x += col_widths[c] + col_gap;
    }
    let grid_width = (x - col_gap).max(0.0);

    let default_gap = em * 0.32;
    let mut row_y = vec![0.0_f32; rows.len()];
    let mut y_baseline = row_ascent[0];
    row_y[0] = y_baseline;
    for r in 1..rows.len() {
        let extra = row_gaps.get(r - 1).map(|g| em * *g).unwrap_or(0.0);
        y_baseline += row_descent[r - 1] + default_gap + extra + row_ascent[r];
        row_y[r] = y_baseline;
    }

    let mut items = Vec::new();
    for (r_idx, cells) in cell_boxes.iter().enumerate() {
        for (c_idx, cb) in cells.iter().enumerate() {
            if cb.items.is_empty() {
                continue;
            }
            let align = alignments.get(c_idx).copied().unwrap_or(ColAlign::Center);
            let inner_dx = match align {
                ColAlign::Left => 0.0,
                ColAlign::Center => (col_widths[c_idx] - cb.width) * 0.5,
                ColAlign::Right => col_widths[c_idx] - cb.width,
            };
            let mut shifted = cb.clone();
            let cx = col_x[c_idx] + inner_dx;
            let cy = row_y[r_idx];
            shifted.shift(cx, cy);
            items.extend(shifted.items);
        }
    }

    // Horizontal lines (\hline) at boundaries between rows (or bottom of last).
    let rule_w = (em * 0.045).max(0.7);
    for &(row_idx, kind) in hlines {
        let line_y = if row_idx == 0 {
            (row_y[0] - row_ascent[0]) - default_gap * 0.4
        } else if row_idx >= rows.len() {
            (row_y[rows.len() - 1] + row_descent[rows.len() - 1]) + default_gap * 0.4
        } else {
            let prev_bot = row_y[row_idx - 1] + row_descent[row_idx - 1];
            let next_top = row_y[row_idx] - row_ascent[row_idx];
            (prev_bot + next_top) * 0.5
        };
        draw_rule_line(&mut items, 0.0, line_y, grid_width, line_y, rule_w, kind);
    }

    let top_y = row_y[0] - row_ascent[0] - em * 0.14;
    let bot_y = (row_y[rows.len() - 1] + row_descent[rows.len() - 1]) + em * 0.14;
    let grid_height = bot_y - top_y;

    // Vertical lines from array column spec (approximate even distribution).
    if !vlines.is_empty() && num_cols > 0 {
        let count = vlines.len();
        for (i, kind) in vlines.iter().enumerate() {
            let vx = if num_cols == 1 {
                if i == 0 {
                    -em * 0.15
                } else {
                    grid_width + em * 0.15
                }
            } else {
                let t = i as f32 / (count as f32).max(1.0);
                -em * 0.12 + t * (grid_width + em * 0.24)
            };
            draw_rule_line(&mut items, vx, top_y, vx, bot_y, rule_w, *kind);
        }
    }

    // Center matrix on the math axis (screen y = -axis).
    let axis = em * 0.25;
    let center_y = (top_y + bot_y) * 0.5;
    let shift_dy = (-axis) - center_y;
    for it in &mut items {
        shift_item(it, 0.0, shift_dy);
    }
    let _ = grid_height;

    let (_, top, bottom) = ink_bounds(&items);
    MathBox {
        width: grid_width.max(em * 0.2),
        ascent: (-top).max(0.0),
        descent: bottom.max(0.0),
        items,
    }
}

fn draw_rule_line(
    items: &mut Vec<DrawItem>,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    width: f32,
    kind: RuleLine,
) {
    match kind {
        RuleLine::Solid => items.push(DrawItem::Line {
            from: egui::pos2(x0, y0),
            to: egui::pos2(x1, y1),
            width,
        }),
        RuleLine::Dashed => {
            let len = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
            let dash = width * 4.0;
            let gap = width * 3.0;
            let mut d = 0.0;
            while d < len {
                let end = (d + dash).min(len);
                let t0 = d / len.max(0.001);
                let t1 = end / len.max(0.001);
                items.push(DrawItem::Line {
                    from: egui::pos2(x0 + (x1 - x0) * t0, y0 + (y1 - y0) * t0),
                    to: egui::pos2(x0 + (x1 - x0) * t1, y0 + (y1 - y0) * t1),
                    width,
                });
                d += dash + gap;
            }
        }
    }
}
