//! Adapter from Ferrite's `ThemeColors` to the colors the PDF renderer uses.
//!
//! By default the PDF exporter renders on a clean white page with dark text
//! (the "print default" theme) regardless of whether the editor is in dark
//! mode, because most users print on white paper. The `use_theme_colors`
//! option in `PdfExportOptions` opts in to using the active editor theme.

use krilla::color::rgb;

use crate::theme::ThemeColors;

/// Colors the PDF renderer needs.
#[derive(Debug, Clone, Copy)]
pub struct PdfTheme {
    /// Optional background fill for the page. None ⇒ leave page white.
    pub background: Option<rgb::Color>,
    /// Body text color.
    pub body: rgb::Color,
    /// Heading text color.
    pub heading: rgb::Color,
    /// Hyperlink color.
    pub link: rgb::Color,
    /// Inline `code` color.
    pub code_inline: rgb::Color,
    /// Background tint behind code blocks (and table headers).
    pub code_block_bg: rgb::Color,
    /// Background fill for table header cells (dark gray band).
    pub table_header_bg: rgb::Color,
    /// Text color inside table header cells (white on the dark band).
    pub table_header_text: rgb::Color,
    /// Background fill for every other table body row (zebra striping).
    pub table_row_alt_bg: rgb::Color,
    /// Color for muted UI affordances (HR, blockquote bar, table borders, footers).
    pub muted: rgb::Color,
}

/// Dark gray used behind table headers in every theme, so the white bold
/// header text always has enough contrast.
fn table_header_bg() -> rgb::Color {
    rgb::Color::new(64, 68, 76)
}

/// Very light gray used for zebra striping on white paper.
fn table_alt_row_bg() -> rgb::Color {
    rgb::Color::new(242, 244, 247)
}

impl PdfTheme {
    /// Print‑friendly defaults: white page, black text, classic blue links.
    pub fn print_default() -> Self {
        Self {
            background: None,
            body: rgb::Color::new(0, 0, 0),
            heading: rgb::Color::new(0, 0, 0),
            link: rgb::Color::new(0, 102, 204),
            code_inline: rgb::Color::new(199, 37, 78),
            code_block_bg: rgb::Color::new(245, 246, 248),
            table_header_bg: table_header_bg(),
            table_header_text: rgb::Color::new(255, 255, 255),
            table_row_alt_bg: table_alt_row_bg(),
            muted: rgb::Color::new(170, 170, 170),
        }
    }

    /// Build a `PdfTheme` from Ferrite's active `ThemeColors` (used when the
    /// user opts in via `PdfExportOptions::use_theme_colors`).
    pub fn from_theme_colors(colors: &ThemeColors) -> Self {
        let dark = colors.is_dark();
        Self {
            background: Some(rgb_from_color32(colors.base.background)),
            body: rgb_from_color32(colors.text.primary),
            heading: rgb_from_color32(colors.editor.heading),
            link: rgb_from_color32(colors.text.link),
            code_inline: rgb_from_color32(colors.text.code),
            code_block_bg: rgb_from_color32(colors.editor.code_block_bg),
            // Keep a dark header band with white text on every theme; only the
            // zebra stripe follows the page background.
            table_header_bg: table_header_bg(),
            table_header_text: rgb::Color::new(255, 255, 255),
            table_row_alt_bg: if dark {
                blend(
                    rgb_from_color32(colors.base.background),
                    rgb::Color::new(255, 255, 255),
                    0.08,
                )
            } else {
                table_alt_row_bg()
            },
            muted: rgb_from_color32(colors.base.border),
        }
    }
}

/// Linear blend between two colors (`t` = 0 keeps `a`, `t` = 1 gives `b`).
fn blend(a: rgb::Color, b: rgb::Color, t: f32) -> rgb::Color {
    let mix = |x: u8, y: u8| {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    rgb::Color::new(
        mix(a.red(), b.red()),
        mix(a.green(), b.green()),
        mix(a.blue(), b.blue()),
    )
}

fn rgb_from_color32(c: eframe::egui::Color32) -> rgb::Color {
    rgb::Color::new(c.r(), c.g(), c.b())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_default_has_no_background() {
        let theme = PdfTheme::print_default();
        assert!(theme.background.is_none());
    }

    #[test]
    fn print_default_uses_pure_black_text() {
        let theme = PdfTheme::print_default();
        assert_eq!(
            (theme.body.red(), theme.body.green(), theme.body.blue()),
            (0, 0, 0)
        );
        assert_eq!(
            (
                theme.heading.red(),
                theme.heading.green(),
                theme.heading.blue()
            ),
            (0, 0, 0)
        );
    }

    #[test]
    fn table_header_is_dark_with_white_text() {
        let theme = PdfTheme::print_default();
        let bg = theme.table_header_bg;
        assert!(
            bg.red() < 100 && bg.green() < 100 && bg.blue() < 100,
            "header background must be dark: {bg:?}"
        );
        let fg = theme.table_header_text;
        assert_eq!((fg.red(), fg.green(), fg.blue()), (255, 255, 255));
    }

    #[test]
    fn table_alt_row_is_light_but_not_white() {
        let theme = PdfTheme::print_default();
        let alt = theme.table_row_alt_bg;
        assert!(alt.red() > 235 && alt.red() < 255, "alt row: {alt:?}");
        assert_ne!((alt.red(), alt.green(), alt.blue()), (255, 255, 255));
    }

    #[test]
    fn dark_theme_keeps_readable_table_colors() {
        let theme = PdfTheme::from_theme_colors(&ThemeColors::dark());
        // White bold header text needs a dark band in every palette.
        let header = theme.table_header_bg;
        assert!(
            header.red() < 100 && header.green() < 100 && header.blue() < 100,
            "header band: {header:?}"
        );
        // The stripe must be visible against the dark page, i.e. lighter.
        let alt = theme.table_row_alt_bg;
        let bg = theme.background.expect("dark theme has a page background");
        assert!(
            alt.red() > bg.red() && alt.green() > bg.green() && alt.blue() > bg.blue(),
            "stripe {alt:?} must be lighter than the page {bg:?}"
        );
    }
}
