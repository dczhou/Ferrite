//! Fonts for the PDF exporter.
//!
//! The bundled Inter + JetBrains Mono faces cover Latin text.  krilla's
//! `draw_text` deliberately performs no font fallback, so a mixed
//! `"Hello 世界"` run would otherwise be shaped entirely with Inter and every
//! CJK code point would become a missing-glyph box (the "乱码" seen in exported
//! PDFs and print preview).
//!
//! This module therefore:
//!
//! 1. loads the same bundled faces as before,
//! 2. lazily finds CJK system faces through `font-kit` (respecting the user's
//!    regional preference / system locale and the scripts present in the
//!    document), and
//! 3. exposes a [`PdfFace::has_char`] probe so the renderer can split text into
//!    runs that each use a font which actually contains the glyphs.
//!
//! Fonts are subset by krilla on export, so only the glyphs that are actually
//! used end up in the PDF.

use crate::config::CjkFontPreference;
use crate::fonts::{
    detect_cjk_scripts, detect_system_cjk_locale, load_cjk_system_font, load_cjk_system_font_bold,
    needs_cjk, SystemFontFace,
};
use harfrust::{BufferFlags, FontRef as HarfFontRef, ShaperData, UnicodeBuffer};
use krilla::text::{Font, KrillaGlyph};
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

// Bundled Inter (proportional)
const INTER_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
const INTER_BOLD: &[u8] = include_bytes!("../../../assets/fonts/Inter-Bold.ttf");
const INTER_ITALIC: &[u8] = include_bytes!("../../../assets/fonts/Inter-Italic.ttf");
const INTER_BOLD_ITALIC: &[u8] = include_bytes!("../../../assets/fonts/Inter-BoldItalic.ttf");

// Bundled JetBrains Mono (monospace, used for code blocks and inline code)
const JETBRAINS_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");
const JETBRAINS_BOLD: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Bold.ttf");
const JETBRAINS_ITALIC: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Italic.ttf");
const JETBRAINS_BOLD_ITALIC: &[u8] =
    include_bytes!("../../../assets/fonts/JetBrainsMono-BoldItalic.ttf");

/// Logical text style needed by the markdown renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FontStyle {
    Regular,
    Bold,
    Italic,
    BoldItalic,
}

/// A font face usable by both krilla (drawing) and HarfRust (coverage /
/// shaping).
///
/// `bytes` and `index` are kept alongside the krilla handle so the renderer can
/// ask whether a face contains a given code point.  krilla does not expose a
/// glyph-coverage query, and its `draw_text` does not do fallback.
#[derive(Clone)]
pub(crate) struct PdfFace {
    pub font: Font,
    bytes: Arc<Vec<u8>>,
    index: u32,
    /// Whether the underlying font face itself carries a bold/semibold weight.
    /// Regular-weight fallback faces have `is_bold == false` so the renderer
    /// can apply synthetic bold stroke when `FontStyle::Bold` is requested.
    pub is_bold: bool,
}

fn face_is_bold(bytes: &[u8], index: u32) -> bool {
    ttf_parser::Face::parse(bytes, index)
        .ok()
        .is_some_and(|face| face.is_bold() || face.weight().to_number() >= 600)
}

impl PdfFace {
    fn from_bytes(
        bytes: &'static [u8],
        index: u32,
        name: &'static str,
    ) -> Result<Self, FontLoadError> {
        let is_bold = face_is_bold(bytes, index);
        let bytes: Arc<Vec<u8>> = Arc::new(bytes.to_vec());
        let font =
            Font::new(Arc::clone(&bytes).into(), index).ok_or(FontLoadError::Invalid(name))?;
        Ok(Self {
            font,
            bytes,
            index,
            is_bold,
        })
    }

    fn from_system(face: SystemFontFace) -> Option<Self> {
        let is_bold = face_is_bold(face.bytes.as_slice(), face.index);
        let font = Font::new(Arc::clone(&face.bytes).into(), face.index)?;
        Some(Self {
            font,
            bytes: face.bytes,
            index: face.index,
            is_bold,
        })
    }

    /// Font units per em, exposed for tests / diagnostics.
    pub fn units_per_em(&self) -> f32 {
        self.font.units_per_em()
    }

    /// Whether this face has a nominal glyph for `c`.
    ///
    /// This is a cmap lookup, not full shaping coverage: it is exactly what we
    /// need to decide which face a run should be shaped with.
    fn has_char(&self, c: char) -> bool {
        if c == '\n' || c == '\r' {
            return true;
        }
        ttf_parser::Face::parse(self.bytes.as_slice(), self.index)
            .ok()
            .and_then(|face| face.glyph_index(c))
            .is_some()
    }

    /// Shape a single run with this face into krilla glyphs.
    ///
    /// Advances are normalized by units-per-em because krilla's `Glyph`
    /// implementation multiplies them by the font size at draw time.
    pub(crate) fn shape(&self, text: &str) -> Vec<KrillaGlyph> {
        let Ok(font) = HarfFontRef::from_index(self.bytes.as_slice(), self.index) else {
            return Vec::new();
        };
        let data = ShaperData::new(&font);
        let shaper = data.shaper(&font).build();
        let units_per_em = shaper.units_per_em() as f32;
        if units_per_em <= 0.0 {
            return Vec::new();
        }

        let mut buffer = UnicodeBuffer::new();
        buffer.set_flags(BufferFlags::BEGINNING_OF_TEXT | BufferFlags::END_OF_TEXT);
        buffer.push_str(text);
        buffer.guess_segment_properties();

        let output = shaper.shape(buffer, &[]);
        let infos = output.glyph_infos();
        let positions = output.glyph_positions();
        let mut glyphs = Vec::with_capacity(infos.len());

        for (i, (info, pos)) in infos.iter().zip(positions.iter()).enumerate() {
            let start = info.cluster as usize;
            // Cluster ranges are used for the PDF ToUnicode map.  For LTR
            // runs (all CJK runs are LTR), the next glyph with a larger
            // cluster offset marks the end of this cluster.
            let end = infos
                .iter()
                .skip(i + 1)
                .find(|next| next.cluster as usize > start)
                .map(|next| next.cluster as usize)
                .unwrap_or(text.len())
                .min(text.len());

            glyphs.push(KrillaGlyph {
                glyph_id: krilla::text::GlyphId::new(info.glyph_id),
                text_range: start..end,
                x_advance: pos.x_advance as f32 / units_per_em,
                x_offset: pos.x_offset as f32 / units_per_em,
                y_offset: pos.y_offset as f32 / units_per_em,
                y_advance: pos.y_advance as f32 / units_per_em,
                location: None,
            });
        }

        glyphs
    }
}

/// All four variants of a single font family (regular, bold, italic, bold-italic).
#[derive(Clone)]
pub(crate) struct FontFamily {
    pub regular: PdfFace,
    pub bold: PdfFace,
    pub italic: PdfFace,
    pub bold_italic: PdfFace,
}

impl FontFamily {
    pub fn pick_face(&self, style: FontStyle) -> &PdfFace {
        match style {
            FontStyle::Regular => &self.regular,
            FontStyle::Bold => &self.bold,
            FontStyle::Italic => &self.italic,
            FontStyle::BoldItalic => &self.bold_italic,
        }
    }
}

impl PdfFonts {
    /// Width of `text` in PDF points, using the same font fallback selection
    /// as [`split_text_runs`] / the PDF drawing path.
    pub(crate) fn text_width(
        &self,
        text: &str,
        style: FontStyle,
        mono: bool,
        font_size: f32,
    ) -> f32 {
        self.grapheme_widths(text, style, mono, font_size)
            .into_iter()
            .sum()
    }

    /// Per-grapheme widths for `text` in PDF points.
    ///
    /// The renderer uses these to split an unbreakable token (a long URL, a
    /// CJK paragraph without spaces, …) at grapheme boundaries without
    /// re-measuring progressively growing prefixes.
    pub(crate) fn grapheme_widths(
        &self,
        text: &str,
        style: FontStyle,
        mono: bool,
        font_size: f32,
    ) -> Vec<f32> {
        let family = if mono { &self.mono } else { &self.body };
        let primary = family.pick_face(style);
        let fallbacks = if matches!(style, FontStyle::Bold | FontStyle::BoldItalic)
            && !self.cjk_bold.is_empty()
        {
            &self.cjk_bold
        } else {
            &self.cjk
        };

        let primary_face = ttf_parser::Face::parse(primary.bytes.as_slice(), primary.index).ok();
        let fallback_faces: Vec<_> = fallbacks
            .iter()
            .map(|face| ttf_parser::Face::parse(face.bytes.as_slice(), face.index).ok())
            .collect();

        let mut widths = Vec::new();
        for grapheme in text.graphemes(true) {
            let mut width = 0.0;
            for c in grapheme.chars() {
                let mut advance = None;
                if let Some(face) = primary_face.as_ref() {
                    advance = glyph_advance(face, c, font_size);
                }
                if advance.is_none() {
                    for face in fallback_faces.iter().flatten() {
                        if let Some(value) = glyph_advance(face, c, font_size) {
                            advance = Some(value);
                            break;
                        }
                    }
                }

                width += advance.unwrap_or_else(|| {
                    // Last-resort estimate if the font cannot be parsed.
                    if c.is_ascii() {
                        font_size * 0.5
                    } else {
                        font_size
                    }
                });
            }
            widths.push(width);
        }
        widths
    }
}

/// Advance of one code point in PDF points, or `None` when the face has no
/// glyph or exposes unusable units-per-em metadata.
fn glyph_advance(face: &ttf_parser::Face<'_>, c: char, font_size: f32) -> Option<f32> {
    let units_per_em = face.units_per_em() as f32;
    if units_per_em <= 0.0 {
        return None;
    }
    let glyph = face.glyph_index(c)?;
    let advance = face.glyph_hor_advance(glyph)?;
    Some(advance as f32 / units_per_em * font_size)
}

/// Fonts available to the PDF exporter.
#[derive(Clone)]
pub(crate) struct PdfFonts {
    pub body: FontFamily,
    pub mono: FontFamily,
    /// CJK fallback faces, in priority order.  Empty when the document and the
    /// system contain no CJK material.
    pub cjk: Vec<PdfFace>,
    /// Bold CJK fallback faces, in priority order, followed by the regular
    /// faces as a coverage fallback.  Empty when the document has no bold
    /// content (headings, `**strong**`, table headers).
    pub cjk_bold: Vec<PdfFace>,
}

/// Errors produced while loading a bundled font into krilla.
#[derive(Debug)]
pub enum FontLoadError {
    /// krilla rejected the embedded TTF bytes.
    Invalid(&'static str),
}

impl std::fmt::Display for FontLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FontLoadError::Invalid(name) => {
                write!(f, "Failed to load bundled PDF font: {}", name)
            }
        }
    }
}

impl std::error::Error for FontLoadError {}

/// Load all four bundled font families into krilla handles.
///
/// This allocates roughly 5–7 MB of font data per export (one shared copy per
/// face), which is dropped as soon as `document.finish()` returns. We do not
/// cache it across calls: PDF export is a user‑initiated, infrequent action.
pub(crate) fn load_bundled_fonts() -> Result<PdfFonts, FontLoadError> {
    Ok(PdfFonts {
        body: FontFamily {
            regular: PdfFace::from_bytes(INTER_REGULAR, 0, "Inter-Regular")?,
            bold: PdfFace::from_bytes(INTER_BOLD, 0, "Inter-Bold")?,
            italic: PdfFace::from_bytes(INTER_ITALIC, 0, "Inter-Italic")?,
            bold_italic: PdfFace::from_bytes(INTER_BOLD_ITALIC, 0, "Inter-BoldItalic")?,
        },
        mono: FontFamily {
            regular: PdfFace::from_bytes(JETBRAINS_REGULAR, 0, "JetBrainsMono-Regular")?,
            bold: PdfFace::from_bytes(JETBRAINS_BOLD, 0, "JetBrainsMono-Bold")?,
            italic: PdfFace::from_bytes(JETBRAINS_ITALIC, 0, "JetBrainsMono-Italic")?,
            bold_italic: PdfFace::from_bytes(JETBRAINS_BOLD_ITALIC, 0, "JetBrainsMono-BoldItalic")?,
        },
        cjk: Vec::new(),
        cjk_bold: Vec::new(),
    })
}

/// Load bundled fonts plus the CJK fallback faces needed by `markdown`.
pub(crate) fn load_pdf_fonts(
    markdown: &str,
    preference: CjkFontPreference,
) -> Result<PdfFonts, FontLoadError> {
    let mut fonts = load_bundled_fonts()?;
    fonts.cjk = load_cjk_fallbacks(markdown, preference, false);
    if document_uses_bold(markdown) {
        let mut bold = load_cjk_fallbacks(markdown, preference, true);
        // If the system has no true bold CJK face (or it lacks a character),
        // fall back to the regular faces.  Clones share the underlying font
        // data, so this costs no extra bytes.
        bold.extend(fonts.cjk.iter().cloned());
        fonts.cjk_bold = bold;
    }
    Ok(fonts)
}

/// Resolve `Auto` to the system locale, defaulting to Simplified Chinese.
fn effective_cjk_preference(preference: CjkFontPreference) -> CjkFontPreference {
    match preference {
        CjkFontPreference::Auto => {
            detect_system_cjk_locale().unwrap_or(CjkFontPreference::SimplifiedChinese)
        }
        other => other,
    }
}

/// Determine which CJK faces the document needs, in priority order.
///
/// Script detection keeps this cheap: a Chinese-only document loads one
/// regional face plus the other Chinese variant for missing glyphs, not all
/// four CJK families (~80 MB of font data).
fn cjk_fallback_order(markdown: &str, preference: CjkFontPreference) -> Vec<CjkFontPreference> {
    let detection = detect_cjk_scripts(markdown);
    let preferred = effective_cjk_preference(preference);
    let mut order = Vec::new();

    if detection.has_korean {
        order.push(CjkFontPreference::Korean);
    }
    if detection.has_japanese {
        order.push(CjkFontPreference::Japanese);
    }
    if detection.has_han || needs_cjk(markdown) {
        order.push(preferred);
        // A Han-only document can still contain characters missing from the
        // preferred regional face.  Keep the other Chinese variant as a
        // secondary fallback.
        order.push(CjkFontPreference::SimplifiedChinese);
        order.push(CjkFontPreference::TraditionalChinese);
    }

    let mut unique = Vec::with_capacity(order.len());
    for preference in order {
        if !unique.contains(&preference) {
            unique.push(preference);
        }
    }
    unique
}

fn load_cjk_fallbacks(markdown: &str, preference: CjkFontPreference, bold: bool) -> Vec<PdfFace> {
    let mut faces = Vec::new();
    for preference in cjk_fallback_order(markdown, preference) {
        let system = if bold {
            load_cjk_system_font_bold(preference)
        } else {
            load_cjk_system_font(preference)
        };
        let Some(system) = system else {
            continue;
        };
        if let Some(face) = PdfFace::from_system(system) {
            // The same physical TTC file can back multiple candidates; avoid
            // registering the same (bytes, index) pair twice.
            let duplicate = faces.iter().any(|existing: &PdfFace| {
                existing.index == face.index && Arc::ptr_eq(&existing.bytes, &face.bytes)
            });
            if !duplicate {
                faces.push(face);
            }
        }
    }
    faces
}

/// Whether the markdown contains any construct rendered with `FontStyle::Bold`.
///
/// Headings, strong emphasis, and table headers are the only bold call sites in
/// the renderer.  Checking before loading avoids paying for a second CJK face
/// on documents that never use bold text.
fn document_uses_bold(markdown: &str) -> bool {
    markdown.lines().any(|line| {
        let trimmed = line.trim_start();
        let setext_underline = trimmed.len() >= 2
            && (trimmed.chars().all(|c| c == '=') || trimmed.chars().all(|c| c == '-'));
        trimmed.starts_with('#')
            || trimmed.starts_with('|')
            || setext_underline
            || line.contains("**")
            || line.contains("__")
            || line.contains("<strong")
            || line.contains("<b>")
    })
}

/// Split `text` into runs that can each be shaped by a single face.
///
/// The returned index is `0` for `primary`, or `n + 1` for
/// `fallbacks[n]`.  Contiguous characters that resolve to the same face stay in
/// one run so HarfRust can apply kerning/ligatures normally.
pub(crate) fn split_text_runs<'a>(
    text: &'a str,
    primary: &PdfFace,
    fallbacks: &[PdfFace],
) -> Vec<(usize, &'a str)> {
    if text.is_empty() {
        return Vec::new();
    }
    if text.is_ascii() {
        return vec![(0, text)];
    }

    let mut runs: Vec<(usize, &str)> = Vec::new();
    let mut run_face: Option<usize> = None;
    let mut run_start = 0usize;

    for (byte_idx, c) in text.char_indices() {
        let face = if primary.has_char(c) {
            0
        } else {
            fallbacks
                .iter()
                .position(|fallback| fallback.has_char(c))
                .map(|i| i + 1)
                // No CJK face covers this code point (emoji, rare symbol):
                // keep it on the primary face rather than dropping it.  A
                // .notdef box is still better than silently losing content.
                .unwrap_or(0)
        };

        match run_face {
            None => {
                run_face = Some(face);
                run_start = byte_idx;
            }
            Some(current) if current != face => {
                runs.push((current, &text[run_start..byte_idx]));
                run_face = Some(face);
                run_start = byte_idx;
            }
            _ => {}
        }
    }

    if let Some(face) = run_face {
        runs.push((face, &text[run_start..]));
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_fonts_load() {
        let fonts = load_bundled_fonts().expect("bundled fonts must load");
        // Sanity check via units_per_em.
        assert!(fonts.body.regular.units_per_em() > 0.0);
        assert!(fonts.mono.regular.units_per_em() > 0.0);
    }

    #[test]
    fn cjk_fallback_order_prefers_document_scripts() {
        let japanese = cjk_fallback_order("こんにちは世界", CjkFontPreference::Auto);
        assert_eq!(japanese.first(), Some(&CjkFontPreference::Japanese));

        let korean = cjk_fallback_order("안녕하세요 世界", CjkFontPreference::Auto);
        assert_eq!(korean.first(), Some(&CjkFontPreference::Korean));

        let traditional = cjk_fallback_order("繁體中文", CjkFontPreference::TraditionalChinese);
        assert_eq!(
            traditional.first(),
            Some(&CjkFontPreference::TraditionalChinese)
        );
    }

    #[test]
    fn latin_only_document_loads_no_cjk_fallback() {
        assert!(cjk_fallback_order("Hello, world!", CjkFontPreference::Auto).is_empty());
    }

    #[test]
    fn cjk_font_covers_han_when_available() {
        let fonts = load_pdf_fonts("你好，世界", CjkFontPreference::SimplifiedChinese)
            .expect("bundled fonts must load");
        // CI machines may not have CJK fonts installed; only assert when the
        // host actually provides one.
        if let Some(face) = fonts.cjk.first() {
            assert!(face.has_char('你'), "selected CJK face must cover Han");
            assert!(face.has_char('界'), "selected CJK face must cover Han");
        }
    }

    #[test]
    fn split_text_uses_cjk_face_for_han() {
        let fonts = load_pdf_fonts("Hello 世界", CjkFontPreference::SimplifiedChinese)
            .expect("bundled fonts must load");
        let Some(cjk) = fonts.cjk.first() else {
            return;
        };
        let primary = fonts.body.pick_face(FontStyle::Regular);
        let runs = super::split_text_runs("Hello 世界", primary, std::slice::from_ref(cjk));
        assert!(
            runs.iter()
                .any(|(idx, text)| *idx == 1 && text.contains('世')),
            "Han characters must be assigned to the CJK fallback: {runs:?}"
        );
        assert!(
            runs.iter()
                .any(|(idx, text)| *idx == 0 && text.contains("Hello")),
            "Latin text must stay on Inter: {runs:?}"
        );
    }

    #[test]
    fn document_bold_detection() {
        assert!(document_uses_bold("# 标题\n\n正文"));
        assert!(document_uses_bold("标题\n====\n\n正文"));
        assert!(document_uses_bold("普通 **粗体** 文本"));
        assert!(document_uses_bold("| 列 | 列 |\n| --- | --- |"));
        assert!(!document_uses_bold("只有普通正文，没有任何标题或强调。"));
    }

    #[test]
    fn bold_cjk_face_loads_for_headings_when_available() {
        let fonts = load_pdf_fonts("# 中文标题\n\n正文", CjkFontPreference::SimplifiedChinese)
            .expect("bundled fonts must load");
        let Some(face) = fonts.cjk_bold.first() else {
            // No CJK fonts installed on this host.
            return;
        };
        assert!(face.has_char('中'), "bold CJK face must cover Han");
        for regular in &fonts.cjk {
            assert!(
                fonts
                    .cjk_bold
                    .iter()
                    .any(|bold| bold.index == regular.index
                        && Arc::ptr_eq(&bold.bytes, &regular.bytes)),
                "regular faces must remain in the bold fallback chain"
            );
        }
    }
}
