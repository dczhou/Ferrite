//! End-to-end tests for LaTeX math parsing, layout, painting, and Markdown integration.

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily};

use super::layout::{layout_math, DrawItem, LayoutContext};
use super::parser::{latex_to_mathml, parse_latex};
use crate::config::EditorFont;

fn test_context() -> egui::Context {
    let ctx = egui::Context::default();
    let mut fonts = FontDefinitions::default();
    let bytes = include_bytes!("../../../assets/fonts/DejaVuMathTeXGyre.ttf");
    fonts.font_data.insert(
        crate::fonts::FONT_MATH.to_owned(),
        std::sync::Arc::new(FontData::from_static(bytes)),
    );
    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mut chain = vec![crate::fonts::FONT_MATH.to_owned()];
    chain.extend(fallback);
    fonts
        .families
        .insert(FontFamily::Name(crate::fonts::FONT_MATH.into()), chain);
    for fname in ["Inter", "JetBrainsMono"] {
        fonts.families.insert(
            FontFamily::Name(fname.into()),
            fonts
                .families
                .get(&FontFamily::Proportional)
                .cloned()
                .unwrap_or_default(),
        );
    }
    ctx.set_fonts(fonts);
    ctx
}

#[test]
fn user_reported_bmatrix_formula_lays_out_without_errors() {
    let latex = r"\mathbf{d}(u, v) = (d_x, d_y, d_z)^T = R_{bc} \cdot \begin{bmatrix} (u - c_x) / f_x \\ (v - c_y) / f_y \\ 1 \end{bmatrix}";
    let node = parse_latex(latex, true);
    let text_repr = node.text();
    assert!(
        text_repr.contains('𝐝'),
        "expected bold math '𝐝' from \\mathbf{{d}}, got {text_repr}"
    );
    assert!(
        text_repr.contains('⋅'),
        "expected cdot '⋅' in parsed text, got {text_repr}"
    );
    assert!(
        !format!("{node:?}").contains("Error {"),
        "user formula must parse without error nodes: {node:?}"
    );

    let ctx = test_context();
    let editor_font = EditorFont::Inter;
    let _ = ctx.run_ui(egui::RawInput::default(), |ctx| {
        let lctx = LayoutContext {
            base_font_size: 16.0,
            color: Color32::BLACK,
            editor_font: &editor_font,
        };
        let mbox = layout_math(ctx, &node, &lctx, 16.0);
        assert!(
            mbox.width > 200.0,
            "formula should be wide, got {}",
            mbox.width
        );
        assert!(
            mbox.ascent > 20.0,
            "bmatrix must have height above baseline"
        );
        assert!(
            mbox.descent > 10.0,
            "bmatrix must extend below baseline, got {}",
            mbox.descent
        );
        // Count Galley text items: d, u, v, d_x, etc. and matrix cells must all be present.
        let galley_count = mbox
            .items
            .iter()
            .filter(|it| matches!(it, DrawItem::Galley { .. }))
            .count();
        assert!(
            galley_count >= 20,
            "expected >=20 glyph runs, got {galley_count}"
        );
    });
}

#[test]
fn bold_math_and_delimiters_and_fractions_layout() {
    let ctx = test_context();
    let editor_font = EditorFont::Inter;
    let _ = ctx.run_ui(egui::RawInput::default(), |ctx| {
        let lctx = LayoutContext {
            base_font_size: 16.0,
            color: Color32::WHITE,
            editor_font: &editor_font,
        };
        for src in [
            r"\frac{a}{b} + \sqrt{x^2 + y^2}",
            r"\sum_{i=1}^{n} \frac{1}{i^2} = \frac{\pi^2}{6}",
            r"\begin{pmatrix} a & b \\ c & d \end{pmatrix} \begin{cases} x > 0 \\ x < 0 \end{cases}",
            r"\left( \frac{a}{b} \right) \mathbf{F} = m \mathbf{a}",
        ] {
            let node = parse_latex(src, true);
            let mbox = layout_math(ctx, &node, &lctx, 16.0);
            assert!(mbox.width > 30.0, "non-empty width for {src}");
            assert!(!mbox.items.is_empty(), "draw items for {src}");
        }
    });
}

#[test]
fn mathml_output_contains_expected_tags() {
    let ml = latex_to_mathml(
        r"\mathbf{d}_{x} \cdot \begin{bmatrix} a & b \end{bmatrix}",
        true,
    );
    assert!(ml.contains("<math"), "must emit <math>: {ml}");
    assert!(ml.contains("mtable"), "matrix must emit <mtable>: {ml}");
}

#[test]
fn fraction_numerator_is_above_bar_and_denominator_below() {
    let ctx = test_context();
    let editor_font = EditorFont::Inter;
    let _ = ctx.run_ui(egui::RawInput::default(), |ctx| {
        let lctx = LayoutContext {
            base_font_size: 16.0,
            color: Color32::BLACK,
            editor_font: &editor_font,
        };
        for src in [r"\frac{1}{2\pi}", r"\frac{n(n+1)}{2}"] {
            let node = parse_latex(src, true);
            let mbox = layout_math(ctx, &node, &lctx, 16.0);
            let bar_y = mbox
                .items
                .iter()
                .find_map(|it| match it {
                    DrawItem::Line { from, to, .. } if (from.y - to.y).abs() < 0.01 => Some(from.y),
                    _ => None,
                })
                .expect("fraction bar line present");
            let baselines: Vec<(f32, f32)> = mbox
                .items
                .iter()
                .filter_map(|it| match it {
                    DrawItem::Galley { galley, offset } => {
                        let bl = offset.y
                            + galley
                                .rows
                                .first()
                                .and_then(|r| r.glyphs.first())
                                .map(|g| g.pos.y)
                                .unwrap_or(0.0);
                        Some((offset.y, bl))
                    }
                    _ => None,
                })
                .collect();
            assert!(!baselines.is_empty(), "fraction has glyphs: {src}");
            let first_top = baselines[0].0;
            for (top_y, bl_y) in &baselines {
                if (*top_y - first_top).abs() < 2.0 {
                    assert!(
                        *bl_y < bar_y,
                        "numerator baseline ({bl_y}) must be ABOVE bar ({bar_y}) for {src}"
                    );
                }
            }
            let last_bl = baselines.last().unwrap().1;
            assert!(
                last_bl > bar_y + 5.0,
                "denominator baseline ({last_bl}) must be BELOW bar ({bar_y}) for {src}"
            );
            assert!(
                mbox.ascent > bar_y.abs(),
                "ascent covers numerator above bar"
            );
            let lowest_ink = mbox
                .items
                .iter()
                .filter_map(|it| match it {
                    DrawItem::Galley { galley, offset } => Some(offset.y + galley.mesh_bounds.max.y),
                    _ => None,
                })
                .fold(f32::NEG_INFINITY, f32::max);
            assert!(
                lowest_ink > bar_y + 4.0 && mbox.descent >= lowest_ink - 0.5,
                "denominator ink bottom ({lowest_ink}) below bar ({bar_y}), descent {} covers it for {src}",
                mbox.descent
            );
        }
    });
}

#[test]
fn tall_matrix_delimiters_centered_on_math_axis_and_contain_rows() {
    let ctx = test_context();
    let editor_font = EditorFont::Inter;
    let _ = ctx.run_ui(egui::RawInput::default(), |ctx| {
        let lctx = LayoutContext {
            base_font_size: 16.0,
            color: Color32::BLACK,
            editor_font: &editor_font,
        };
        let node = parse_latex(
            r"\mathbf{d}(u,v) = R_{bc} \cdot \begin{bmatrix} (u - c_x) / f_x \\ (v - c_y) / f_y \\ 1 \end{bmatrix}",
            true,
        );
        assert!(
            !format!("{node:?}").contains("Error {"),
            "no parse errors: {node:?}"
        );
        let mbox = layout_math(ctx, &node, &lctx, 16.0);
        let bracket_bounds: Vec<(f32, f32, f32)> = mbox
            .items
            .iter()
            .filter_map(|it| match it {
                DrawItem::Polyline { points, .. } if points.len() == 4 => {
                    let min_y = points.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
                    let max_y = points.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
                    let min_x = points.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
                    Some((min_x, min_y, max_y))
                }
                _ => None,
            })
            .collect();
        assert_eq!(bracket_bounds.len(), 2, "expected left and right vector brackets");
        let math_axis_y = -(16.0 * 0.25);
        for (_, top, bot) in &bracket_bounds {
            let center_y = (top + bot) * 0.5;
            assert!(
                (center_y - math_axis_y).abs() < 1.0,
                "bracket center {center_y} should be at math axis {math_axis_y}"
            );
        }
        assert!(
            bracket_bounds[0].0 < bracket_bounds[1].0,
            "left bracket must be left of right bracket"
        );
        for it in &mbox.items {
            if let DrawItem::Galley { offset, galley } = it {
                assert!(offset.x >= -1.0, "galley x {} within box", offset.x);
                assert!(offset.x + galley.size().x <= mbox.width + 2.0);
                assert!(offset.y + galley.mesh_bounds.min.y >= -mbox.ascent - 1.0);
                assert!(offset.y + galley.mesh_bounds.max.y <= mbox.descent + 1.0);
            }
        }
    });
}

#[test]
fn inline_math_baseline_matches_adjacent_label_baseline() {
    let ctx = test_context();
    let editor_font = EditorFont::Inter;
    let full = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show_inside(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.label("For pixel coordinates");
                    crate::markdown::math::render_inline_math_widget(
                        ui,
                        "(u, v)",
                        16.0,
                        &editor_font,
                        Color32::BLACK,
                        Color32::BLUE,
                    );
                    ui.label("are mapped");
                });
            });
        },
    );
    let mut label_baselines = Vec::new();
    fn collect_text(sh: &egui::epaint::Shape, out: &mut Vec<(String, f32)>) {
        match sh {
            egui::epaint::Shape::Vec(items) => {
                for s in items {
                    collect_text(s, out);
                }
            }
            egui::epaint::Shape::Text(t) => {
                let txt: String = t
                    .galley
                    .rows
                    .iter()
                    .flat_map(|r| r.glyphs.iter().map(|g| g.chr))
                    .collect();
                let first_row_y = t.galley.rows.first().map(|r| r.pos.y).unwrap_or(0.0);
                let glyph_bl = t
                    .galley
                    .rows
                    .first()
                    .and_then(|r| r.glyphs.first())
                    .map(|g| g.pos.y)
                    .unwrap_or(0.0);
                out.push((txt, t.pos.y + first_row_y + glyph_bl));
            }
            _ => {}
        }
    }
    for cs in &full.shapes {
        collect_text(&cs.shape, &mut label_baselines);
    }
    assert!(label_baselines.len() >= 3, "expected prose + math glyphs");
    let prose_y = label_baselines[0].1;
    for (txt, y) in &label_baselines {
        assert!(
            (y - prose_y).abs() <= 1.5,
            "baseline mismatch: {txt} at y={y} vs prose at y={prose_y}"
        );
    }
}
