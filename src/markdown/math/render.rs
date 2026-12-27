//! egui painting, caching, and click-to-edit widgets for math expressions.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};

use eframe::egui::{self, Color32, FontId, Pos2, Stroke, Vec2};

use super::layout::{layout_math, DrawItem, LayoutContext, MathBox};
use super::parser::parse_latex;
use crate::config::EditorFont;

/// Laid-out formula plus whether LaTeX parsing reported recoverable errors.
#[derive(Debug, Clone)]
pub struct PreparedMath {
    pub mbox: Arc<MathBox>,
    pub has_errors: bool,
}

/// Maximum number of cached laid-out formulas (bounded memory).
const CACHE_CAPACITY: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    literal_hash: u64,
    display: bool,
    font_size_bits: u32,
    color: [u8; 4],
}

static MATH_CACHE: LazyLock<RwLock<HashMap<CacheKey, (Arc<MathBox>, bool)>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Parse + layout `literal` with caching by (source, display, font size, color).
pub fn prepare_math(
    ctx: &egui::Context,
    literal: &str,
    display: bool,
    font_size: f32,
    color: Color32,
    editor_font: &EditorFont,
) -> PreparedMath {
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        literal.hash(&mut h);
        CacheKey {
            literal_hash: h.finish(),
            display,
            font_size_bits: font_size.to_bits(),
            color: color.to_array(),
        }
    };
    if let Some((mbox, has_errors)) = MATH_CACHE.read().ok().and_then(|c| c.get(&key).cloned()) {
        return PreparedMath { mbox, has_errors };
    }

    let (mbox, has_errors) = build_math_box(ctx, literal, display, font_size, color, editor_font);
    let arc = Arc::new(mbox);
    if let Ok(mut cache) = MATH_CACHE.write() {
        if cache.len() >= CACHE_CAPACITY {
            let drop_count = cache.len() / 2;
            let keys: Vec<CacheKey> = cache.keys().take(drop_count).cloned().collect();
            for k in keys {
                cache.remove(&k);
            }
        }
        cache.insert(key, (Arc::clone(&arc), has_errors));
    }
    PreparedMath {
        mbox: arc,
        has_errors,
    }
}

fn build_math_box(
    ctx: &egui::Context,
    literal: &str,
    display: bool,
    font_size: f32,
    color: Color32,
    editor_font: &EditorFont,
) -> (MathBox, bool) {
    let node = parse_latex(literal, display);
    let has_errors = math_has_errors(&node);
    let lctx = LayoutContext {
        base_font_size: font_size,
        color,
        editor_font,
    };
    let mbox = layout_math(ctx, &node, &lctx, font_size);
    (mbox, has_errors)
}

fn math_has_errors(node: &super::ast::MathNode) -> bool {
    match node {
        super::ast::MathNode::Error { .. } => true,
        super::ast::MathNode::Row(items) => items.iter().any(math_has_errors),
        super::ast::MathNode::Fraction { num, den, .. } => {
            math_has_errors(num) || math_has_errors(den)
        }
        super::ast::MathNode::Radical { radicand, index } => {
            math_has_errors(radicand) || index.as_deref().is_some_and(math_has_errors)
        }
        super::ast::MathNode::Scripts { base, sub, sup, .. } => {
            math_has_errors(base)
                || sub.as_deref().is_some_and(math_has_errors)
                || sup.as_deref().is_some_and(math_has_errors)
        }
        super::ast::MathNode::Delimited { body, .. } | super::ast::MathNode::Negation(body) => {
            math_has_errors(body)
        }
        super::ast::MathNode::Matrix { rows, .. } => rows.iter().flatten().any(math_has_errors),
        _ => false,
    }
}

/// Paint a laid-out [`MathBox`] whose baseline origin sits at `origin`.
pub fn paint_math_box(ui: &egui::Painter, origin: Pos2, mbox: &MathBox, fallback_color: Color32) {
    for item in &mbox.items {
        match item {
            DrawItem::Galley { galley, offset } => {
                let pos = origin + *offset;
                ui.galley(pos, Arc::clone(galley), fallback_color);
            }
            DrawItem::Line { from, to, width } => {
                ui.line_segment(
                    [origin + from.to_vec2(), origin + to.to_vec2()],
                    Stroke::new(*width, fallback_color),
                );
            }
            DrawItem::Polyline { points, width } => {
                let pts: Vec<Pos2> = points.iter().map(|p| origin + p.to_vec2()).collect();
                for w in pts.windows(2) {
                    ui.line_segment([w[0], w[1]], Stroke::new(*width, fallback_color));
                }
            }
        }
    }
}

/// Measure prose line metrics (`"X"`) so inline math aligns on the same baseline
/// as adjacent `ui.label` widgets inside `ui.horizontal_wrapped`.
pub fn prose_baseline_metrics(
    ctx: &egui::Context,
    font_size: f32,
    editor_font: &EditorFont,
) -> (f32, f32) {
    let family = crate::fonts::get_styled_font_family(false, false, editor_font);
    ctx.fonts_mut(|f| {
        let g = f.layout_no_wrap(
            "X".to_owned(),
            FontId::new(font_size, family),
            Color32::BLACK,
        );
        let h = g.size().y.max(font_size);
        let b = g
            .rows
            .first()
            .map(|r| r.pos.y + r.glyphs.first().map(|g| g.pos.y).unwrap_or(0.0))
            .unwrap_or(h * 0.8);
        (h, b)
    })
}

/// Render an inline formula inside a text flow. Its baseline aligns with adjacent
/// prose labels (`cross_align = Center` in a row of standard line height).
///
/// Returns the `egui::Response` so the caller can wire click-to-edit.
pub fn render_inline_math_widget(
    ui: &mut egui::Ui,
    literal: &str,
    font_size: f32,
    editor_font: &EditorFont,
    text_color: Color32,
    accent: Color32,
) -> egui::Response {
    let prepared = prepare_math(ui.ctx(), literal, false, font_size, text_color, editor_font);
    let (row_h, row_baseline) = prose_baseline_metrics(ui.ctx(), font_size, editor_font);
    // Baseline relative to widget center under `cross_align = Center`:
    // a text galley of height `row_h` and baseline `row_baseline` has its baseline
    // at `center_y + (row_baseline - row_h / 2)`. Keeping our widget height == row_h
    // puts our baseline on the exact same pixel row as neighboring `ui.label`s.
    // Allocate the exact same height as a standard `ui.label` row so
    // `horizontal_wrapped` never stretches the line box or shifts neighbor baselines.
    // Taller ink (fractions, scripts) paints cleanly above/below without changing layout.
    let width = (prepared.mbox.width + font_size * 0.14).max(font_size * 0.5);
    let height = row_h;
    let sense = if crate::markdown::preview_locked_from_ui(ui) {
        egui::Sense::hover()
    } else {
        egui::Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), sense);

    if ui.is_rect_visible(rect) {
        let baseline_y = rect.min.y + row_baseline;
        // Draw a subtle background highlight on hover when editable.
        if response.hovered() && !crate::markdown::preview_locked_from_ui(ui) {
            ui.painter()
                .rect_filled(rect.expand(1.0), 3.0, accent.gamma_multiply(0.12));
        }
        let origin = Pos2::new(rect.min.x + font_size * 0.04, baseline_y);
        paint_math_box(ui.painter(), origin, &prepared.mbox, text_color);
        if prepared.has_errors {
            // Underline recoverable parse errors subtly in warning color.
            ui.painter().line_segment(
                [
                    Pos2::new(rect.min.x + 2.0, baseline_y + 4.0),
                    Pos2::new(rect.right() - 2.0, baseline_y + 4.0),
                ],
                Stroke::new(1.0, Color32::from_rgb(210, 90, 50)),
            );
        }
    }

    let tip = if crate::markdown::preview_locked_from_ui(ui) {
        format!("LaTeX: {literal}")
    } else {
        format!("LaTeX: {literal}\nClick to edit")
    };
    response.on_hover_text(tip)
}

/// Render a display formula (`$$...$$`) on its own centered line, scaled down
/// uniformly if it is wider than the available pane width.
pub fn render_display_math_widget(
    ui: &mut egui::Ui,
    literal: &str,
    font_size: f32,
    editor_font: &EditorFont,
    text_color: Color32,
    accent: Color32,
) -> egui::Response {
    let available = ui.available_width().max(80.0);
    let mut prepared = prepare_math(ui.ctx(), literal, true, font_size, text_color, editor_font);
    if prepared.mbox.width > available - 8.0 && prepared.mbox.width > 0.0 {
        let scale = ((available - 16.0) / prepared.mbox.width).clamp(0.45, 1.0);
        if scale < 0.99 {
            prepared = prepare_math(
                ui.ctx(),
                literal,
                true,
                font_size * scale,
                text_color,
                editor_font,
            );
        }
    }

    let pad_y = font_size * 0.45;
    let height = (prepared.mbox.ascent + prepared.mbox.descent + pad_y * 2.0).max(font_size * 1.8);
    let sense = if crate::markdown::preview_locked_from_ui(ui) {
        egui::Sense::hover()
    } else {
        egui::Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(available, height), sense);

    if ui.is_rect_visible(rect) {
        if response.hovered() && !crate::markdown::preview_locked_from_ui(ui) {
            ui.painter()
                .rect_filled(rect, 4.0, accent.gamma_multiply(0.08));
        }
        let math_w = prepared.mbox.width;
        let x0 = rect.min.x + ((available - math_w) * 0.5).max(4.0);
        // Top ink is at baseline_y - ascent, bottom ink at baseline_y + descent.
        // Centering both in rect: (baseline_y - ascent + baseline_y + descent) / 2 = rect.center().y
        let baseline_y = rect.center().y + (prepared.mbox.ascent - prepared.mbox.descent) * 0.5;
        paint_math_box(
            ui.painter(),
            Pos2::new(x0, baseline_y),
            &prepared.mbox,
            text_color,
        );
    }

    let tip = if crate::markdown::preview_locked_from_ui(ui) {
        format!("LaTeX:\n{literal}")
    } else {
        format!("LaTeX:\n{literal}\nClick to edit")
    };
    response.on_hover_text(tip)
}
