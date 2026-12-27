//! Native pure-Rust LaTeX math rendering for Ferrite's Rendered / Split preview.
//!
//! - LaTeX parsing: `pulldown-latex` (no JavaScript runtime, no WebView)
//! - Layout: TeX box model (`ast` / `layout`) using real egui font metrics
//! - Painting & editing: egui widgets (`render`) with embedded math font
//! - HTML export: MathML Core (`parser::latex_to_mathml`)

mod ast;
mod glyphs;
pub(crate) mod layout;
pub(crate) mod parser;
mod render;

#[cfg(test)]
mod tests;

pub use parser::latex_to_mathml;
pub use render::{render_display_math_widget, render_inline_math_widget};

/// Font family name registered for the embedded mathematical typeface.
pub(crate) const FAMILY_MATH: &str = "DejaVuMath";

pub(crate) fn family_math() -> eframe::egui::FontFamily {
    eframe::egui::FontFamily::Name(FAMILY_MATH.into())
}
