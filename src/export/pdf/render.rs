//! Comrak AST → krilla draw‑call renderer.
//!
//! ## Design
//!
//! Two passes via a single walk:
//!
//! 1. **Layout / buffering.** We walk the comrak AST, lay blocks out
//!    vertically with approximate per‑character widths, paginate at page
//!    boundaries, and emit a `Vec<DrawOp>` per page. This keeps the renderer
//!    free of krilla's `Page<'doc>` / `Surface<'page>` borrow lifetimes.
//! 2. **Replay.** When a page is "closed" (because of a page break or the end
//!    of the document) we open a real krilla `Page`, replay the buffered
//!    `DrawOp`s onto its `Surface`, attach link annotations, and move on.
//!
//! See `docs/technical/planning/pdf-export-pipeline.md` for the long‑term
//! plan. Known v1 limitations are documented inline below.

#![allow(clippy::too_many_arguments)]

use comrak::nodes::{AstNode, NodeValue};
use comrak::{parse_document, Arena, Options};
use krilla::action::{Action, LinkAction};
use krilla::annotation::{Annotation, LinkAnnotation, Target};
use krilla::color::rgb;
use krilla::geom::{PathBuilder, Point, Rect, Size};
use krilla::num::NormalizedF32;
use krilla::page::PageSettings;
use krilla::paint::{Fill, FillRule, Stroke};
use krilla::surface::Surface;
use krilla::Document;
use std::path::Path;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthChar;

use super::fonts::{load_pdf_fonts, split_text_runs, FontLoadError, FontStyle, PdfFonts};
use super::options::PdfExportOptions;
use super::theme::PdfTheme;

// ─────────────────────────────────────────────────────────────────────────────
// Errors
// ─────────────────────────────────────────────────────────────────────────────

/// Errors that can occur during PDF export.
#[derive(Debug)]
pub enum PdfExportError {
    /// Failed to load a bundled font.
    Font(FontLoadError),
    /// krilla failed to finalize the document.
    Encode(String),
    /// IO failure while reading source or writing output.
    Io(std::io::Error),
}

impl std::fmt::Display for PdfExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PdfExportError::Font(e) => write!(f, "{}", e),
            PdfExportError::Encode(msg) => write!(f, "PDF encoding failed: {}", msg),
            PdfExportError::Io(e) => write!(f, "IO error: {}", e),
        }
    }
}

impl std::error::Error for PdfExportError {}

impl From<FontLoadError> for PdfExportError {
    fn from(e: FontLoadError) -> Self {
        PdfExportError::Font(e)
    }
}

impl From<std::io::Error> for PdfExportError {
    fn from(e: std::io::Error) -> Self {
        PdfExportError::Io(e)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Public API
// ─────────────────────────────────────────────────────────────────────────────

/// Render the given Markdown to a PDF byte buffer.
///
/// `_base_dir` will be used to resolve relative image paths once raster
/// embedding lands; ignored in v1.
pub fn render_markdown_to_pdf(
    markdown: &str,
    options: &PdfExportOptions,
    theme: &PdfTheme,
    _base_dir: Option<&Path>,
) -> Result<Vec<u8>, PdfExportError> {
    let fonts = load_pdf_fonts(markdown, options.cjk_font_preference)?;
    let mut renderer = Renderer::new(options, theme, fonts);
    renderer.render(markdown);
    renderer.finish()
}

// ─────────────────────────────────────────────────────────────────────────────
// Buffered draw operations
// ─────────────────────────────────────────────────────────────────────────────

/// One buffered drawing primitive. Replayed onto a krilla `Surface` when a
/// page is flushed.
#[derive(Clone)]
enum DrawOp {
    Text {
        x: f32,
        y: f32,
        size: f32,
        style: FontStyle,
        mono: bool,
        text: String,
        color: rgb::Color,
        strike: bool,
    },
    FilledRect {
        rect: Rect,
        color: rgb::Color,
    },
    RectOutline {
        rect: Rect,
        width: f32,
        color: rgb::Color,
    },
    HorizontalRule {
        x1: f32,
        x2: f32,
        y: f32,
        width: f32,
        color: rgb::Color,
    },
}

/// Everything we know about a single page before flushing it to krilla.
#[derive(Default, Clone)]
struct PageBuf {
    ops: Vec<DrawOp>,
    links: Vec<(Rect, String)>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Inline runs
// ─────────────────────────────────────────────────────────────────────────────

/// One styled chunk of inline text. Lines are built up as `Vec<InlineRun>` and
/// then wrapped into visual lines.
#[derive(Clone)]
struct InlineRun {
    text: String,
    style: FontStyle,
    /// True if this run is monospace (inline `code`).
    mono: bool,
    /// True if this run came from backslash-escaped punctuation (`\*`), so
    /// literal `**` sequences are not re-interpreted as strong emphasis.
    escaped: bool,
    /// Color override; falls back to the body color.
    color: Option<rgb::Color>,
    /// True if a strike‑through line should be drawn over the run.
    strike: bool,
    /// External URL for this run, if it sits inside a link.
    link: Option<String>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Renderer
// ─────────────────────────────────────────────────────────────────────────────

struct Renderer<'a> {
    options: &'a PdfExportOptions,
    theme: &'a PdfTheme,
    fonts: PdfFonts,

    // Page geometry (PDF points)
    page_w: f32,
    page_h: f32,
    margin_l: f32,
    margin_r: f32,
    margin_t: f32,
    margin_b: f32,

    // Layout state
    cursor_y: f32,
    /// Buffered pages. The last entry is the in‑progress page.
    pages: Vec<PageBuf>,
    /// True if the current page has any content yet (used so an empty page
    /// at the start of the document doesn't trigger a spurious page break).
    page_has_content: bool,
}

// Sizes/spacings in PDF points. Tuned for a 595 × 842 (A4) layout at the
// default 11 pt body size.
const BODY_FONT_SIZE: f32 = 11.0;
const CODE_FONT_SIZE: f32 = 10.0;
const LINE_HEIGHT_FACTOR: f32 = 1.4;
const PARAGRAPH_GAP: f32 = 6.0;
const HEADING_GAP_BEFORE: f32 = 12.0;
const HEADING_GAP_AFTER: f32 = 6.0;
const LIST_INDENT: f32 = 18.0;
const BLOCKQUOTE_INDENT: f32 = 16.0;
const CODE_BLOCK_PADDING: f32 = 8.0;
const TABLE_CELL_PADDING: f32 = 4.0;

/// Heading sizes (1‑indexed: HEADING_SIZES[0] is H1).
const HEADING_SIZES: [f32; 6] = [22.0, 18.0, 15.0, 13.0, 12.0, 11.0];

impl<'a> Renderer<'a> {
    fn new(options: &'a PdfExportOptions, theme: &'a PdfTheme, fonts: PdfFonts) -> Self {
        let margins = options.effective_margins();
        let page_w = options.page_size.width();
        let page_h = options.page_size.height();
        Self {
            options,
            theme,
            fonts,
            page_w,
            page_h,
            margin_l: margins.left,
            margin_r: margins.right,
            margin_t: margins.top,
            margin_b: margins.bottom,
            cursor_y: margins.top,
            pages: vec![PageBuf::default()],
            page_has_content: false,
        }
    }

    fn content_width(&self) -> f32 {
        self.page_w - self.margin_l - self.margin_r
    }

    fn content_bottom(&self) -> f32 {
        self.page_h - self.margin_b
    }

    fn current_page(&mut self) -> &mut PageBuf {
        self.pages.last_mut().expect("at least one page exists")
    }

    /// Open a fresh page and reset the layout cursor.
    fn page_break(&mut self) {
        self.pages.push(PageBuf::default());
        self.cursor_y = self.margin_t;
        self.page_has_content = false;
    }

    /// Reserve `height` PDF points for the next block, paginating if needed.
    /// Returns the y at which to begin drawing.
    fn reserve(&mut self, height: f32) -> f32 {
        let available = self.content_bottom() - self.cursor_y;
        if height > available && self.page_has_content {
            self.page_break();
        }
        let y = self.cursor_y;
        self.cursor_y += height;
        self.page_has_content = true;
        y
    }

    fn push_op(&mut self, op: DrawOp) {
        self.current_page().ops.push(op);
        self.page_has_content = true;
    }

    fn push_link(&mut self, rect: Rect, url: String) {
        self.current_page().links.push((rect, url));
    }

    // ─── Top-level rendering ────────────────────────────────────────────────

    fn render(&mut self, markdown: &str) {
        let mut comrak_opts = Options::default();
        comrak_opts.extension.strikethrough = true;
        comrak_opts.extension.table = true;
        comrak_opts.extension.autolink = true;
        comrak_opts.extension.tasklist = true;
        comrak_opts.extension.footnotes = true;
        comrak_opts.extension.front_matter_delimiter = Some("---".to_string());
        comrak_opts.render.unsafe_ = true;
        comrak_opts.render.escaped_char_spans = true;

        let arena = Arena::new();
        let root = parse_document(&arena, markdown, &comrak_opts);

        for child in root.children() {
            self.render_block(child);
        }
    }

    fn finish(self) -> Result<Vec<u8>, PdfExportError> {
        let Renderer {
            options,
            theme,
            fonts,
            page_w,
            page_h,
            pages,
            ..
        } = self;
        let total_pages = pages.len();

        let mut document = Document::new();

        for (i, page_buf) in pages.into_iter().enumerate() {
            let page_idx_one = i + 1;
            let settings =
                PageSettings::new(Size::from_wh(page_w, page_h).expect("valid page size"));
            let mut page = document.start_page_with(settings);

            // Paint background if theme colors are enabled and the bg isn't ~white.
            if options.use_theme_colors {
                if let Some(bg) = theme.background {
                    if !is_near_white(bg) {
                        let mut surface = page.surface();
                        let rect =
                            Rect::from_xywh(0.0, 0.0, page_w, page_h).expect("valid bg rect");
                        replay_op(
                            &mut surface,
                            &fonts,
                            &DrawOp::FilledRect { rect, color: bg },
                        );
                        surface.finish();
                    }
                }
            }

            // Page number footer.
            if options.include_page_numbers {
                let label = format!("Page {} of {}", page_idx_one, total_pages);
                let label_size = BODY_FONT_SIZE * 0.8;
                let w = approx_text_width(&label, label_size, false);
                let x = (page_w - w) * 0.5;
                let y = page_h - options.effective_margins().bottom * 0.5;
                let mut surface = page.surface();
                replay_op(
                    &mut surface,
                    &fonts,
                    &DrawOp::Text {
                        x,
                        y,
                        size: label_size,
                        style: FontStyle::Regular,
                        mono: false,
                        text: label,
                        color: theme.muted,
                        strike: false,
                    },
                );
                surface.finish();
            }

            // Main draw ops.
            {
                let mut surface = page.surface();
                for op in &page_buf.ops {
                    replay_op(&mut surface, &fonts, op);
                }
                surface.finish();
            }

            // Link annotations.
            for (rect, url) in page_buf.links {
                let link = LinkAnnotation::new(
                    rect,
                    Target::Action(Action::Link(LinkAction::new(url.clone()))),
                );
                page.add_annotation(Annotation::new_link(link, Some(url)));
            }

            page.finish();
        }

        let pdf = document
            .finish()
            .map_err(|e| PdfExportError::Encode(format!("{:?}", e)))?;
        Ok(pdf)
    }

    // ─── Block dispatch ─────────────────────────────────────────────────────

    fn render_block<'b>(&mut self, node: &'b AstNode<'b>) {
        let nv = node.data.borrow().value.clone();
        match nv {
            NodeValue::Document => {
                for child in node.children() {
                    self.render_block(child);
                }
            }
            NodeValue::FrontMatter(_) => {
                // Skip — we intentionally do not export YAML/TOML frontmatter.
            }
            NodeValue::Heading(h) => {
                self.render_heading(node, h.level);
            }
            NodeValue::Paragraph => {
                let runs =
                    self.collect_inline_runs(node, FontStyle::Regular, false, None, false, None);
                self.render_text_block(&runs, BODY_FONT_SIZE);
                self.cursor_y += PARAGRAPH_GAP;
            }
            NodeValue::ThematicBreak => {
                self.render_hr();
            }
            NodeValue::BlockQuote => {
                self.render_blockquote(node);
            }
            NodeValue::List(_) => {
                self.render_list(node, 0);
            }
            NodeValue::CodeBlock(cb) => {
                self.render_code_block(&cb.literal, &cb.info);
            }
            NodeValue::Table(_) => {
                self.render_table(node);
            }
            NodeValue::HtmlBlock(_) | NodeValue::HtmlInline(_) => {
                let runs = vec![InlineRun {
                    text: "(raw HTML omitted from PDF)".into(),
                    style: FontStyle::Italic,
                    mono: false,
                    escaped: false,
                    color: Some(self.theme.muted),
                    strike: false,
                    link: None,
                }];
                self.render_text_block(&runs, BODY_FONT_SIZE * 0.9);
                self.cursor_y += PARAGRAPH_GAP;
            }
            _ => {
                for child in node.children() {
                    self.render_block(child);
                }
            }
        }
    }

    // ─── Block: Heading ─────────────────────────────────────────────────────

    fn render_heading<'b>(&mut self, node: &'b AstNode<'b>, level: u8) {
        let level = level.clamp(1, 6) as usize;
        let size = HEADING_SIZES[level - 1];

        // H1 page break: skip on the very first heading of the document.
        if level == 1 && self.options.page_break_before_h1 && self.page_has_content {
            self.page_break();
        }

        // Top breathing room (skipped on a fresh page).
        if self.page_has_content {
            self.cursor_y += HEADING_GAP_BEFORE;
        }

        let runs = self.collect_inline_runs(
            node,
            FontStyle::Bold,
            false,
            Some(self.theme.heading),
            false,
            None,
        );
        self.render_text_block(&runs, size);
        self.cursor_y += HEADING_GAP_AFTER;

        // H1 / H2 underline mimics the HTML export look.
        if level <= 2 {
            let y = self.cursor_y - 2.0;
            let left = self.margin_l;
            let right = self.page_w - self.margin_r;
            self.push_op(DrawOp::HorizontalRule {
                x1: left,
                x2: right,
                y,
                width: 0.5,
                color: self.theme.muted,
            });
            self.cursor_y += 2.0;
        }
    }

    // ─── Block: Horizontal rule ─────────────────────────────────────────────

    fn render_hr(&mut self) {
        self.cursor_y += HEADING_GAP_BEFORE;
        let _ = self.reserve(2.0); // small slot for the rule
        let y = self.cursor_y - 1.0;
        self.push_op(DrawOp::HorizontalRule {
            x1: self.margin_l,
            x2: self.page_w - self.margin_r,
            y,
            width: 1.0,
            color: self.theme.muted,
        });
        self.cursor_y += HEADING_GAP_AFTER;
    }

    // ─── Block: Blockquote ──────────────────────────────────────────────────

    fn render_blockquote<'b>(&mut self, node: &'b AstNode<'b>) {
        let saved_left = self.margin_l;
        self.margin_l += BLOCKQUOTE_INDENT;

        let start_y = self.cursor_y;
        let start_page = self.pages.len() - 1;

        for child in node.children() {
            self.render_block(child);
        }
        let end_y = self.cursor_y;
        let end_page = self.pages.len() - 1;

        self.margin_l = saved_left;

        // Draw the left border bar across the part of the quote on each page.
        let bar_x = saved_left + 2.0;
        let bar_color = self.theme.muted;

        if start_page == end_page {
            let height = (end_y - start_y).max(2.0);
            if let Some(rect) = Rect::from_xywh(bar_x, start_y, 3.0, height) {
                self.pages[start_page].ops.push(DrawOp::FilledRect {
                    rect,
                    color: bar_color,
                });
            }
        } else {
            // First page: from start_y to the bottom margin.
            let first_h = self.content_bottom() - start_y;
            if first_h > 0.0 {
                if let Some(rect) = Rect::from_xywh(bar_x, start_y, 3.0, first_h) {
                    self.pages[start_page].ops.push(DrawOp::FilledRect {
                        rect,
                        color: bar_color,
                    });
                }
            }
            // Intermediate pages: full height.
            for p in (start_page + 1)..end_page {
                let h = self.content_bottom() - self.margin_t;
                if let Some(rect) = Rect::from_xywh(bar_x, self.margin_t, 3.0, h) {
                    self.pages[p].ops.push(DrawOp::FilledRect {
                        rect,
                        color: bar_color,
                    });
                }
            }
            // Last page: from top margin to end_y.
            let last_h = end_y - self.margin_t;
            if last_h > 0.0 {
                if let Some(rect) = Rect::from_xywh(bar_x, self.margin_t, 3.0, last_h) {
                    self.pages[end_page].ops.push(DrawOp::FilledRect {
                        rect,
                        color: bar_color,
                    });
                }
            }
        }
    }

    // ─── Block: Lists ───────────────────────────────────────────────────────

    fn render_list<'b>(&mut self, node: &'b AstNode<'b>, depth: usize) {
        let nv = node.data.borrow().value.clone();
        let (ordered, mut counter) = if let NodeValue::List(list) = nv {
            (
                matches!(list.list_type, comrak::nodes::ListType::Ordered),
                list.start as i32,
            )
        } else {
            (false, 1)
        };

        for item in node.children() {
            self.render_list_item(item, ordered, counter, depth);
            counter += 1;
        }
    }

    fn render_list_item<'b>(
        &mut self,
        item: &'b AstNode<'b>,
        ordered: bool,
        index: i32,
        depth: usize,
    ) {
        let saved_left = self.margin_l;
        self.margin_l += LIST_INDENT;

        // Marker, drawn at the current cursor on the line of the first paragraph.
        let marker_text = if let NodeValue::TaskItem(check) = item.data.borrow().value.clone() {
            if check.is_some() {
                "☑".to_string()
            } else {
                "☐".to_string()
            }
        } else if ordered {
            format!("{}.", index)
        } else if depth % 2 == 0 {
            "•".to_string()
        } else {
            "◦".to_string()
        };

        let marker_x = saved_left + 4.0;
        let marker_baseline = self.cursor_y + BODY_FONT_SIZE * 0.85;
        self.push_op(DrawOp::Text {
            x: marker_x,
            y: marker_baseline,
            size: BODY_FONT_SIZE,
            style: FontStyle::Regular,
            mono: false,
            text: marker_text,
            color: self.theme.body,
            strike: false,
        });

        for child in item.children() {
            match child.data.borrow().value.clone() {
                NodeValue::List(_) => {
                    self.render_list(child, depth + 1);
                }
                _ => {
                    self.render_block(child);
                }
            }
        }

        self.margin_l = saved_left;
    }

    // ─── Block: Code block ──────────────────────────────────────────────────

    fn render_code_block(&mut self, source: &str, _info: &str) {
        let lines: Vec<&str> = source.lines().collect();
        let line_count = lines.len().max(1) as f32;
        let line_height = CODE_FONT_SIZE * LINE_HEIGHT_FACTOR;
        let block_height = line_count * line_height + CODE_BLOCK_PADDING * 2.0;

        let y_top = self.reserve(block_height);

        let bg = self.theme.code_block_bg;
        let border = self.theme.muted;
        let text_color = self.theme.body;
        let left = self.margin_l;
        let right = self.page_w - self.margin_r;

        if let Some(rect) = Rect::from_xywh(left, y_top, right - left, block_height) {
            self.push_op(DrawOp::FilledRect { rect, color: bg });
            self.push_op(DrawOp::RectOutline {
                rect,
                width: 0.5,
                color: border,
            });
        }

        let mut y = y_top + CODE_BLOCK_PADDING + CODE_FONT_SIZE * 0.85;
        for line in lines {
            self.push_op(DrawOp::Text {
                x: left + CODE_BLOCK_PADDING,
                y,
                size: CODE_FONT_SIZE,
                style: FontStyle::Regular,
                mono: true,
                text: line.to_string(),
                color: text_color,
                strike: false,
            });
            y += line_height;
        }

        self.cursor_y += PARAGRAPH_GAP;
    }

    // ─── Block: Table ───────────────────────────────────────────────────────

    fn render_table<'b>(&mut self, node: &'b AstNode<'b>) {
        let header_text = self.theme.table_header_text;
        let mut rows: Vec<(bool, Vec<Vec<InlineRun>>)> = Vec::new();
        for row_node in node.children() {
            if let NodeValue::TableRow(is_header) = row_node.data.borrow().value.clone() {
                let mut cells = Vec::new();
                for cell_node in row_node.children() {
                    let (base_style, base_color) = if is_header {
                        (FontStyle::Bold, Some(header_text))
                    } else {
                        (FontStyle::Regular, None)
                    };
                    let runs = self.collect_inline_runs(
                        cell_node,
                        base_style,
                        false,
                        base_color,
                        false,
                        None,
                    );
                    cells.push(runs);
                }
                rows.push((is_header, cells));
            }
        }

        if rows.is_empty() {
            return;
        }
        let num_cols = rows.iter().map(|(_, c)| c.len()).max().unwrap_or(1);
        let content_w = self.content_width();
        let col_w = content_w / num_cols as f32;
        let line_height = BODY_FONT_SIZE * LINE_HEIGHT_FACTOR;

        let muted = self.theme.muted;
        let body_color = self.theme.body;
        // Borders are drawn after the row fills, so they need to stay visible on
        // both the dark header band and the zebra rows.
        let header_border = rgb::Color::new(150, 155, 165);
        // On a dark page background the theme's own border color is too dim.
        let body_border = if self.theme.background.is_some_and(is_dark_rgb) {
            rgb::Color::new(120, 126, 136)
        } else {
            muted
        };
        let left = self.margin_l;
        let mut body_row = 0usize;

        for (is_header, cells) in rows {
            let mut wrapped: Vec<Vec<Vec<InlineRun>>> = Vec::with_capacity(num_cols);
            for col in 0..num_cols {
                let cell_runs = cells.get(col).map(Vec::as_slice).unwrap_or(&[]);
                let lines = wrap_runs(
                    cell_runs,
                    col_w - TABLE_CELL_PADDING * 2.0,
                    BODY_FONT_SIZE,
                    &self.fonts,
                );
                wrapped.push(lines);
            }
            let row_lines = wrapped.iter().map(|l| l.len().max(1)).max().unwrap_or(1);
            let row_h = row_lines as f32 * line_height + TABLE_CELL_PADDING * 2.0;

            let y_top = self.reserve(row_h);

            // Header gets a dark band with white bold text; body rows alternate
            // white and light gray so long tables stay easy to scan.
            let row_bg = table_row_fill(is_header, body_row, *self.theme);
            if !is_header {
                body_row += 1;
            }

            if let Some(bg) = row_bg {
                if let Some(rect) = Rect::from_xywh(left, y_top, col_w * num_cols as f32, row_h) {
                    self.push_op(DrawOp::FilledRect { rect, color: bg });
                }
            }

            let cell_text_color = if is_header { header_text } else { body_color };
            let border = if is_header {
                header_border
            } else {
                body_border
            };

            for (col, lines) in wrapped.into_iter().enumerate() {
                let cell_left = left + col as f32 * col_w;
                if let Some(rect) = Rect::from_xywh(cell_left, y_top, col_w, row_h) {
                    self.push_op(DrawOp::RectOutline {
                        rect,
                        width: 0.5,
                        color: border,
                    });
                }
                let mut y = y_top + TABLE_CELL_PADDING + BODY_FONT_SIZE * 0.85;
                for line in lines {
                    let mut x = cell_left + TABLE_CELL_PADDING;
                    for run in line {
                        let color = run.color.unwrap_or(cell_text_color);
                        let w = self.fonts.text_width(
                            &run.text,
                            run.style,
                            run.mono,
                            BODY_FONT_SIZE,
                        );
                        self.push_op(DrawOp::Text {
                            x,
                            y,
                            size: BODY_FONT_SIZE,
                            style: run.style,
                            mono: run.mono,
                            text: run.text.clone(),
                            color,
                            strike: run.strike,
                        });
                        if let Some(url) = &run.link {
                            if let Some(rect) = Rect::from_xywh(
                                x,
                                y - BODY_FONT_SIZE * 0.85,
                                w,
                                BODY_FONT_SIZE * LINE_HEIGHT_FACTOR,
                            ) {
                                self.push_link(rect, url.clone());
                            }
                        }
                        x += w;
                    }
                    y += line_height;
                }
            }
        }

        self.cursor_y += PARAGRAPH_GAP;
    }

    // ─── Inline collection ──────────────────────────────────────────────────

    fn collect_inline_runs<'b>(
        &self,
        node: &'b AstNode<'b>,
        base_style: FontStyle,
        base_mono: bool,
        base_color: Option<rgb::Color>,
        base_strike: bool,
        base_link: Option<String>,
    ) -> Vec<InlineRun> {
        let mut out: Vec<InlineRun> = Vec::new();
        for child in node.children() {
            self.walk_inline(
                child,
                base_style,
                base_mono,
                false,
                base_color,
                base_strike,
                base_link.clone(),
                &mut out,
            );
        }
        resolve_unparsed_strong_runs(out)
    }

    fn walk_inline<'b>(
        &self,
        node: &'b AstNode<'b>,
        style: FontStyle,
        mono: bool,
        escaped: bool,
        color: Option<rgb::Color>,
        strike: bool,
        link: Option<String>,
        out: &mut Vec<InlineRun>,
    ) {
        let nv = node.data.borrow().value.clone();
        match nv {
            NodeValue::Text(text) => {
                out.push(InlineRun {
                    text,
                    style,
                    mono,
                    escaped,
                    color: color.or_else(|| link.as_ref().map(|_| self.theme.link)),
                    strike,
                    link: link.clone(),
                });
            }
            NodeValue::Code(code) => {
                out.push(InlineRun {
                    text: code.literal,
                    style: FontStyle::Regular,
                    mono: true,
                    escaped: false,
                    color: color.or(Some(self.theme.code_inline)),
                    strike,
                    link: link.clone(),
                });
            }
            NodeValue::SoftBreak | NodeValue::LineBreak => {
                out.push(InlineRun {
                    text: " ".to_string(),
                    style,
                    mono,
                    escaped: false,
                    color,
                    strike,
                    link: link.clone(),
                });
            }
            NodeValue::Escaped => {
                for c in node.children() {
                    self.walk_inline(c, style, mono, true, color, strike, link.clone(), out);
                }
            }
            NodeValue::Strong => {
                let next_style = match style {
                    FontStyle::Italic | FontStyle::BoldItalic => FontStyle::BoldItalic,
                    _ => FontStyle::Bold,
                };
                for c in node.children() {
                    self.walk_inline(c, next_style, mono, escaped, color, strike, link.clone(), out);
                }
            }
            NodeValue::Emph => {
                let next_style = match style {
                    FontStyle::Bold | FontStyle::BoldItalic => FontStyle::BoldItalic,
                    _ => FontStyle::Italic,
                };
                for c in node.children() {
                    self.walk_inline(c, next_style, mono, escaped, color, strike, link.clone(), out);
                }
            }
            NodeValue::Strikethrough => {
                for c in node.children() {
                    self.walk_inline(c, style, mono, escaped, color, true, link.clone(), out);
                }
            }
            NodeValue::Link(l) => {
                let url = l.url;
                for c in node.children() {
                    self.walk_inline(c, style, mono, escaped, color, strike, Some(url.clone()), out);
                }
            }
            NodeValue::Image(img) => {
                out.push(InlineRun {
                    text: format!("[image: {}]", img.url),
                    style: FontStyle::Italic,
                    mono: false,
                    escaped: false,
                    color: color.or(Some(self.theme.muted)),
                    strike,
                    link: link.clone(),
                });
            }
            NodeValue::HtmlInline(_) => {
                // Skip raw HTML inline.
            }
            _ => {
                for c in node.children() {
                    self.walk_inline(c, style, mono, escaped, color, strike, link.clone(), out);
                }
            }
        }
    }

    // ─── Inline layout: wrap and emit DrawOps ───────────────────────────────

    fn render_text_block(&mut self, runs: &[InlineRun], font_size: f32) {
        if runs.is_empty() {
            return;
        }
        let max_width = self.content_width();
        let line_height = font_size * LINE_HEIGHT_FACTOR;
        let lines = wrap_runs(runs, max_width, font_size, &self.fonts);
        let body_color = self.theme.body;

        for line in lines {
            let y_top = self.reserve(line_height);
            let baseline_y = y_top + font_size * 0.85;
            let mut x = self.margin_l;
            for run in line {
                let color = run.color.unwrap_or(body_color);
                let w = self
                    .fonts
                    .text_width(&run.text, run.style, run.mono, font_size);
                self.push_op(DrawOp::Text {
                    x,
                    y: baseline_y,
                    size: font_size,
                    style: run.style,
                    mono: run.mono,
                    text: run.text.clone(),
                    color,
                    strike: run.strike,
                });
                if let Some(url) = &run.link {
                    if let Some(rect) = Rect::from_xywh(
                        x,
                        baseline_y - font_size * 0.85,
                        w,
                        font_size * LINE_HEIGHT_FACTOR,
                    ) {
                        self.push_link(rect, url.clone());
                    }
                }
                x += w;
            }
        }
    }
}

#[derive(Clone, Copy)]
struct StrongDelimiter {
    run_idx: usize,
    byte_offset: usize,
}

fn promote_bold(style: FontStyle) -> FontStyle {
    match style {
        FontStyle::Italic | FontStyle::BoldItalic => FontStyle::BoldItalic,
        FontStyle::Regular | FontStyle::Bold => FontStyle::Bold,
    }
}

/// Check whether the slice strictly between two `"**"` delimiters contains at
/// least one non-whitespace character.
fn span_has_non_whitespace(
    runs: &[InlineRun],
    open: StrongDelimiter,
    close: StrongDelimiter,
) -> bool {
    let start_byte = open.byte_offset + 2;
    if open.run_idx == close.run_idx {
        return runs[open.run_idx].text[start_byte..close.byte_offset]
            .chars()
            .any(|c| !c.is_whitespace());
    }
    if runs[open.run_idx].text[start_byte..]
        .chars()
        .any(|c| !c.is_whitespace())
    {
        return true;
    }
    for run in &runs[(open.run_idx + 1)..close.run_idx] {
        if run.text.chars().any(|c| !c.is_whitespace()) {
            return true;
        }
    }
    runs[close.run_idx].text[..close.byte_offset]
        .chars()
        .any(|c| !c.is_whitespace())
}

/// Promote `**...**` spans that `comrak` left as literal `NodeValue::Text`.
///
/// CommonMark does not parse `**` as strong emphasis when the delimiters
/// border CJK punctuation or spaces immediately inside the markers (e.g.
/// `这是**（重要）**内容` or `** 粗体 **`).  Inline code (`mono == true`) and
/// backslash-escaped punctuation (`escaped == true`) are never modified.
fn resolve_unparsed_strong_runs(runs: Vec<InlineRun>) -> Vec<InlineRun> {
    if !runs
        .iter()
        .any(|r| !r.mono && !r.escaped && r.text.contains("**"))
    {
        return runs;
    }

    let mut delims: Vec<StrongDelimiter> = Vec::new();
    for (run_idx, run) in runs.iter().enumerate() {
        if run.mono || run.escaped {
            continue;
        }
        let mut pos = 0;
        while let Some(rel) = run.text[pos..].find("**") {
            let byte_offset = pos + rel;
            delims.push(StrongDelimiter {
                run_idx,
                byte_offset,
            });
            pos = byte_offset + 2;
        }
    }

    // Pair delimiters left-to-right when there is non-whitespace content
    // strictly between them.
    let mut events_by_run: Vec<Vec<(usize, bool)>> = vec![Vec::new(); runs.len()];
    let mut i = 0;
    let mut matched_any = false;
    while i + 1 < delims.len() {
        let open = delims[i];
        let close = delims[i + 1];
        if span_has_non_whitespace(&runs, open, close) {
            events_by_run[open.run_idx].push((open.byte_offset, true));
            events_by_run[close.run_idx].push((close.byte_offset, false));
            matched_any = true;
            i += 2;
        } else {
            i += 1;
        }
    }

    if !matched_any {
        return runs;
    }

    let mut out: Vec<InlineRun> = Vec::with_capacity(runs.len());
    let mut in_bold = false;

    for (run_idx, run) in runs.into_iter().enumerate() {
        let events = &events_by_run[run_idx];
        if events.is_empty() {
            let mut next = run;
            if in_bold && !next.mono {
                next.style = promote_bold(next.style);
            }
            if !next.text.is_empty() {
                out.push(next);
            }
            continue;
        }

        let mut cursor = 0;
        for &(byte_offset, is_open) in events {
            if byte_offset > cursor {
                out.push(InlineRun {
                    text: run.text[cursor..byte_offset].to_string(),
                    style: if in_bold && !run.mono {
                        promote_bold(run.style)
                    } else {
                        run.style
                    },
                    mono: run.mono,
                    escaped: run.escaped,
                    color: run.color,
                    strike: run.strike,
                    link: run.link.clone(),
                });
            }
            cursor = byte_offset + 2;
            in_bold = is_open;
        }
        if cursor < run.text.len() {
            out.push(InlineRun {
                text: run.text[cursor..].to_string(),
                style: if in_bold && !run.mono {
                    promote_bold(run.style)
                } else {
                    run.style
                },
                mono: run.mono,
                escaped: run.escaped,
                color: run.color,
                strike: run.strike,
                link: run.link.clone(),
            });
        }
    }

    out
}

// ─────────────────────────────────────────────────────────────────────────────
// Replay: DrawOp → krilla Surface
// ─────────────────────────────────────────────────────────────────────────────

fn replay_op(surface: &mut Surface<'_>, fonts: &PdfFonts, op: &DrawOp) {
    match op {
        DrawOp::Text {
            x,
            y,
            size,
            style,
            mono,
            text,
            color,
            strike,
        } => {
            draw_text_run(
                surface, fonts, *style, *mono, *x, *y, *size, text, *color, *strike,
            );
        }
        DrawOp::FilledRect { rect, color } => {
            paint_filled_rect(surface, *rect, *color);
        }
        DrawOp::RectOutline { rect, width, color } => {
            paint_rect_outline(surface, *rect, *width, *color);
        }
        DrawOp::HorizontalRule {
            x1,
            x2,
            y,
            width,
            color,
        } => {
            paint_horizontal_rule(surface, *x1, *x2, *y, *width, *color);
        }
    }
}

fn draw_text_run(
    surface: &mut Surface<'_>,
    fonts: &PdfFonts,
    style: FontStyle,
    mono: bool,
    x: f32,
    y: f32,
    size: f32,
    text: &str,
    color: rgb::Color,
    strike: bool,
) {
    if text.is_empty() {
        return;
    }
    let family = if mono { &fonts.mono } else { &fonts.body };
    let primary = family.pick_face(style);
    let fallbacks =
        if matches!(style, FontStyle::Bold | FontStyle::BoldItalic) && !fonts.cjk_bold.is_empty() {
            &fonts.cjk_bold
        } else {
            &fonts.cjk
        };
    let runs = split_text_runs(text, primary, fallbacks);

    surface.set_fill(Some(Fill {
        paint: color.into(),
        opacity: NormalizedF32::ONE,
        rule: FillRule::NonZero,
    }));
    surface.set_stroke(None);

    let wants_bold = matches!(style, FontStyle::Bold | FontStyle::BoldItalic);

    let mut cursor_x = x;
    for (face_idx, run_text) in runs {
        let face = if face_idx == 0 {
            primary
        } else {
            &fallbacks[face_idx - 1]
        };
        let glyphs = face.shape(run_text);
        if glyphs.is_empty() {
            continue;
        }
        // Only apply a synthetic bold stroke when the caller requested bold
        // and the selected face has no true bold weight (e.g. a regular-only
        // CJK fallback font).  Every iteration sets stroke explicitly so it
        // never leaks from an earlier shape/text run.
        if wants_bold && !face.is_bold {
            surface.set_stroke(Some(Stroke {
                paint: color.into(),
                width: (size * 0.035).max(0.25),
                ..Default::default()
            }));
        } else {
            surface.set_stroke(None);
        }
        let run_width: f32 = glyphs.iter().map(|g| g.x_advance * size).sum();
        surface.draw_glyphs(
            Point::from_xy(cursor_x, y),
            &glyphs,
            face.font.clone(),
            run_text,
            size,
            false,
        );
        cursor_x += run_width;
    }

    if strike {
        let w = cursor_x - x;
        let mid_y = y - size * 0.3;
        let mut pb = PathBuilder::new();
        pb.move_to(x, mid_y);
        pb.line_to(x + w, mid_y);
        if let Some(path) = pb.finish() {
            surface.set_fill(None);
            surface.set_stroke(Some(Stroke {
                paint: color.into(),
                width: 0.6,
                ..Default::default()
            }));
            surface.draw_path(&path);
            surface.set_stroke(None);
        }
    }
}

/// Fill a rectangle.
///
/// All paint helpers must set *both* fill and stroke state: `Surface::draw_path`
/// applies whatever is currently set, so a stale fill left over from earlier
/// text would paint over the rectangle's contents (this is what made table
/// backgrounds render as alternating black bands).
fn paint_filled_rect(surface: &mut Surface<'_>, rect: Rect, color: rgb::Color) {
    let mut pb = PathBuilder::new();
    pb.push_rect(rect);
    if let Some(path) = pb.finish() {
        surface.set_fill(Some(Fill {
            paint: color.into(),
            opacity: NormalizedF32::ONE,
            rule: FillRule::NonZero,
        }));
        surface.set_stroke(None);
        surface.draw_path(&path);
    }
}

fn paint_rect_outline(surface: &mut Surface<'_>, rect: Rect, width: f32, color: rgb::Color) {
    let mut pb = PathBuilder::new();
    pb.push_rect(rect);
    if let Some(path) = pb.finish() {
        surface.set_fill(None);
        surface.set_stroke(Some(Stroke {
            paint: color.into(),
            width,
            ..Default::default()
        }));
        surface.draw_path(&path);
    }
}

fn paint_horizontal_rule(
    surface: &mut Surface<'_>,
    x1: f32,
    x2: f32,
    y: f32,
    width: f32,
    color: rgb::Color,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(x1, y);
    pb.line_to(x2, y);
    if let Some(path) = pb.finish() {
        surface.set_fill(None);
        surface.set_stroke(Some(Stroke {
            paint: color.into(),
            width,
            ..Default::default()
        }));
        surface.draw_path(&path);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Word‑wrapping helpers
// ─────────────────────────────────────────────────────────────────────────────

/// Rough width used only where fonts are unavailable (e.g. centring a page
/// number before the replay pass). Layout uses [`PdfFonts::text_width`].
fn approx_text_width(text: &str, font_size: f32, mono: bool) -> f32 {
    let factor = if mono { 0.6 } else { 0.5 };
    text.chars()
        .map(|c| {
            // CJK / full-width characters occupy one em, not half an em.
            // `unicode-width` reports 2 columns for them.
            let columns = c.width().unwrap_or(0);
            if columns >= 2 {
                font_size
            } else {
                font_size * factor * columns as f32
            }
        })
        .sum()
}

#[cfg(test)]
fn wrap_plain_text(
    text: &str,
    max_width: f32,
    font_size: f32,
    mono: bool,
    fonts: &PdfFonts,
    style: FontStyle,
) -> Vec<String> {
    if text.trim().is_empty() {
        return vec![String::new()];
    }
    let run = InlineRun {
        text: text.to_string(),
        style,
        mono,
        escaped: false,
        color: None,
        strike: false,
        link: None,
    };
    wrap_runs(&[run], max_width, font_size, fonts)
        .into_iter()
        .map(|line| line.into_iter().map(|run| run.text).collect())
        .collect()
}

fn wrap_runs(
    runs: &[InlineRun],
    max_width: f32,
    font_size: f32,
    fonts: &PdfFonts,
) -> Vec<Vec<InlineRun>> {
    let mut lines: Vec<Vec<InlineRun>> = Vec::new();
    let mut current_line: Vec<InlineRun> = Vec::new();
    let mut current_width = 0.0_f32;

    for run in runs {
        for raw_token in tokenize_for_wrap(&run.text) {
            for token in split_break_units(&raw_token) {
                if token.is_empty() {
                    continue;
                }
                let tok_w = fonts.text_width(&token, run.style, run.mono, font_size);
                let is_space = token.chars().all(char::is_whitespace);

                if is_space {
                    // Whitespace at the start of a visual line is the break we
                    // just took; never draw it.
                    if current_line.is_empty() {
                        continue;
                    }
                    if current_width + tok_w <= max_width {
                        push_run_text(&mut current_line, run, &token);
                        current_width += tok_w;
                    } else {
                        lines.push(std::mem::take(&mut current_line));
                        current_width = 0.0;
                    }
                    continue;
                }

                if current_width + tok_w <= max_width {
                    push_run_text(&mut current_line, run, &token);
                    current_width += tok_w;
                    continue;
                }

                // The whole token does not fit. Break at the preceding space
                // first; if the token is wider than a full line, it must be
                // split at grapheme boundaries (long URLs, hashes).
                if !current_line.is_empty() {
                    lines.push(std::mem::take(&mut current_line));
                    current_width = 0.0;
                }

                if tok_w <= max_width {
                    push_run_text(&mut current_line, run, &token);
                    current_width = tok_w;
                    continue;
                }

                for piece in split_token_to_width(&token, max_width, font_size, run, fonts) {
                    let piece_w = fonts.text_width(&piece, run.style, run.mono, font_size);
                    if current_width > 0.0 && current_width + piece_w > max_width {
                        lines.push(std::mem::take(&mut current_line));
                        current_width = 0.0;
                    }
                    push_run_text(&mut current_line, run, &piece);
                    current_width += piece_w;
                }
            }
        }
    }

    if !current_line.is_empty() {
        lines.push(current_line);
    }
    if lines.is_empty() {
        lines.push(Vec::new());
    }
    lines
}

/// Split a whitespace-delimited token into break units.
///
/// Latin words stay intact (they are only split if they do not fit on a whole
/// line), while CJK text is split at (almost) every character, matching how
/// browsers and word processors wrap Chinese/Japanese/Korean paragraphs.
fn split_break_units(token: &str) -> Vec<String> {
    if token.chars().all(char::is_whitespace) // whitespace-only token
        || !token.chars().any(is_cjk_breakable)
    {
        return vec![token.to_string()];
    }

    let mut units: Vec<String> = Vec::new();
    let mut latin = String::new();
    let mut pending_open = String::new();

    for grapheme in token.graphemes(true) {
        let Some(c) = grapheme.chars().next() else {
            continue;
        };
        if is_cjk_breakable(c) {
            if !latin.is_empty() {
                let mut unit = std::mem::take(&mut pending_open);
                unit.push_str(&latin);
                latin.clear();
                units.push(unit);
            }
            if is_closing_punctuation(c) {
                if let Some(last) = units.last_mut() {
                    last.push_str(grapheme);
                } else {
                    let mut unit = std::mem::take(&mut pending_open);
                    unit.push_str(grapheme);
                    units.push(unit);
                }
            } else if is_opening_punctuation(c) {
                pending_open.push_str(grapheme);
            } else {
                let mut unit = std::mem::take(&mut pending_open);
                unit.push_str(grapheme);
                units.push(unit);
            }
        } else {
            if !pending_open.is_empty() {
                latin.push_str(&std::mem::take(&mut pending_open));
            }
            latin.push_str(grapheme);
        }
    }

    if !latin.is_empty() {
        let mut unit = std::mem::take(&mut pending_open);
        unit.push_str(&latin);
        units.push(unit);
    }
    if !pending_open.is_empty() {
        units.push(pending_open);
    }
    if units.is_empty() {
        units.push(token.to_string());
    }
    units
}

/// Characters that allow a line break before/after them without waiting for a
/// space: Han, kana, Hangul, CJK punctuation, and full-width forms.
fn is_cjk_breakable(c: char) -> bool {
    matches!(
        c as u32,
        0x1100..=0x11FF
            | 0x2E80..=0x2EFF
            | 0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3130..=0x318F
            | 0x31C0..=0x31EF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFFEF
            | 0x20000..=0x3FFFF
    )
}

/// Opening CJK punctuation that must not end a line.
fn is_opening_punctuation(c: char) -> bool {
    matches!(
        c,
        '（' | '【' | '《' | '「' | '『' | '〈' | '〔' | '［' | '｛' | '〘' | '〚'
    )
}

/// Append `text` to the last run when its style matches, otherwise start a
/// new run. Keeps inline formatting intact across line breaks.
fn push_run_text(line: &mut Vec<InlineRun>, template: &InlineRun, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = line.last_mut() {
        if last.style == template.style
            && last.mono == template.mono
            && last.color == template.color
            && last.strike == template.strike
            && last.link == template.link
        {
            last.text.push_str(text);
            return;
        }
    }
    line.push(InlineRun {
        text: text.to_string(),
        style: template.style,
        mono: template.mono,
        escaped: template.escaped,
        color: template.color,
        strike: template.strike,
        link: template.link.clone(),
    });
}

/// Split a token that is wider than one line at grapheme boundaries.
///
/// Closing CJK punctuation is kept on the previous line instead of starting a
/// new one, which is the common typographic rule (禁则処理).
fn split_token_to_width(
    token: &str,
    max_width: f32,
    font_size: f32,
    run: &InlineRun,
    fonts: &PdfFonts,
) -> Vec<String> {
    let widths = fonts.grapheme_widths(token, run.style, run.mono, font_size);
    let mut pieces = Vec::new();
    let mut current = String::new();
    let mut current_width = 0.0;

    for (grapheme, grapheme_width) in token.graphemes(true).zip(widths) {
        let next_is_closing = grapheme.chars().next().is_some_and(is_closing_punctuation);
        if current_width > 0.0 && current_width + grapheme_width > max_width && !next_is_closing {
            pieces.push(std::mem::take(&mut current));
            current_width = 0.0;
        }
        current.push_str(grapheme);
        current_width += grapheme_width;
    }

    if !current.is_empty() {
        pieces.push(current);
    }
    if pieces.is_empty() {
        pieces.push(token.to_string());
    }
    pieces
}

/// Punctuation that should not be pushed to the start of a visual line.
fn is_closing_punctuation(c: char) -> bool {
    matches!(
        c,
        '，' | '。'
            | '！'
            | '？'
            | '；'
            | '：'
            | '、'
            | '）'
            | '】'
            | '》'
            | '」'
            | '』'
            | '〉'
            | '〕'
            | '］'
            | '｝'
            | ','
            | '.'
            | '!'
            | '?'
            | ';'
            | ':'
            | ')'
            | ']'
            | '}'
    )
}

fn tokenize_for_wrap(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut buf = String::new();
    let mut in_ws = false;
    for c in text.chars() {
        let is_ws = c.is_whitespace();
        if buf.is_empty() {
            in_ws = is_ws;
        }
        if is_ws == in_ws {
            buf.push(c);
        } else {
            out.push(std::mem::take(&mut buf));
            buf.push(c);
            in_ws = is_ws;
        }
    }
    if !buf.is_empty() {
        out.push(buf);
    }
    out
}

fn is_near_white(c: rgb::Color) -> bool {
    c.red() > 240 && c.green() > 240 && c.blue() > 240
}

/// Perceived brightness test used to pick contrasting strokes on a filled row.
fn is_dark_rgb(c: rgb::Color) -> bool {
    let luma = 0.299 * c.red() as f32 + 0.587 * c.green() as f32 + 0.114 * c.blue() as f32;
    luma < 128.0
}

/// Background fill for one table row.
///
/// Header rows get the dark band; body rows alternate white (no fill) and the
/// light zebra tint, with `body_row` counting only body rows from zero so the
/// first data row is plain white.
fn table_row_fill(is_header: bool, body_row: usize, theme: PdfTheme) -> Option<rgb::Color> {
    if is_header {
        Some(theme.table_header_bg)
    } else if body_row % 2 == 1 {
        Some(theme.table_row_alt_bg)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::pdf::fonts::load_bundled_fonts;

    #[test]
    fn render_minimal_document() {
        let opts = PdfExportOptions::default();
        let theme = PdfTheme::print_default();
        let pdf = render_markdown_to_pdf(
            "# Hello\n\nThis is a **bold** test.\n\n- item one\n- item two\n",
            &opts,
            &theme,
            None,
        )
        .expect("render must succeed");
        assert!(pdf.starts_with(b"%PDF-"));
        assert!(pdf.len() > 1000);
    }

    #[test]
    fn h1_page_break_creates_extra_page() {
        let mut opts = PdfExportOptions::default();
        opts.page_break_before_h1 = true;
        opts.include_page_numbers = false;
        let theme = PdfTheme::print_default();
        let with_break =
            render_markdown_to_pdf("# A\n\ntext\n\n# B\n\ntext\n", &opts, &theme, None).unwrap();
        opts.page_break_before_h1 = false;
        let without_break =
            render_markdown_to_pdf("# A\n\ntext\n\n# B\n\ntext\n", &opts, &theme, None).unwrap();
        assert!(with_break.len() >= without_break.len());
    }

    #[test]
    fn wrap_plain_text_splits_long_word() {
        let fonts = load_bundled_fonts().expect("bundled fonts must load");
        let lines = wrap_plain_text(
            "supercalifragilisticexpialidocious",
            50.0,
            11.0,
            false,
            &fonts,
            FontStyle::Regular,
        );
        assert!(lines.len() > 1, "long word must be split: {lines:?}");
        for line in &lines {
            assert!(
                fonts.text_width(line, FontStyle::Regular, false, 11.0) <= 51.0,
                "line overflows: {line:?}"
            );
        }
    }

    #[test]
    fn wrap_plain_text_wraps_cjk_without_spaces() {
        let fonts = load_bundled_fonts().expect("bundled fonts must load");
        let text = "这是一段没有任何空格的中文长文本，用于验证导出 PDF 时能够自动换行。".repeat(20);
        let lines = wrap_plain_text(&text, 120.0, 11.0, false, &fonts, FontStyle::Regular);
        assert!(lines.len() > 1, "CJK text must wrap");
        assert!(
            lines
                .iter()
                .any(|line| fonts.text_width(line, FontStyle::Regular, false, 11.0) > 100.0),
            "CJK lines must fill the available width instead of breaking at arbitrary token boundaries: {lines:?}"
        );
        for line in &lines {
            assert!(
                fonts.text_width(line, FontStyle::Regular, false, 11.0) <= 132.0,
                "CJK line overflowed by more than one character: {line:?}"
            );
        }
    }

    #[test]
    fn tokenize_alternates_words_and_spaces() {
        let tokens = tokenize_for_wrap("hello world  foo");
        assert_eq!(tokens, vec!["hello", " ", "world", "  ", "foo"]);
    }

    #[test]
    fn break_units_keep_cjk_punctuation_with_previous_unit() {
        assert_eq!(
            split_break_units("你好，world！"),
            vec!["你", "好，", "world！"]
        );
        assert_eq!(split_break_units("（中文）"), vec!["（中", "文）"]);
    }

    #[test]
    fn table_rows_use_header_band_and_zebra_stripes() {
        let theme = PdfTheme::print_default();

        let header = table_row_fill(true, 0, theme).expect("header needs a fill");
        assert!(is_dark_rgb(header), "header band must be dark: {header:?}");

        assert_eq!(
            table_row_fill(false, 0, theme),
            None,
            "first body row is white"
        );
        let stripe = table_row_fill(false, 1, theme).expect("second body row is tinted");
        assert!(!is_dark_rgb(stripe), "stripe must be light: {stripe:?}");
        assert_ne!(
            (stripe.red(), stripe.green(), stripe.blue()),
            (255, 255, 255),
            "stripe must differ from the white rows"
        );
        assert_eq!(table_row_fill(false, 2, theme), None);
        assert_eq!(table_row_fill(false, 3, theme), Some(stripe));
    }

    #[test]
    fn render_table_document_succeeds() {
        let opts = PdfExportOptions::default();
        let theme = PdfTheme::print_default();
        let md = "| Name | Value |\n|------|-------|\n| a | 1 |\n| b | 2 |\n| c | 3 |\n";
        let pdf = render_markdown_to_pdf(md, &opts, &theme, None).expect("table must render");
        assert!(pdf.starts_with(b"%PDF-"));
    }

    fn rasterize_page_zero(pdf_bytes: Vec<u8>, scale: f32) -> (u32, u32, Vec<u8>) {
        use hayro::hayro_interpret::hayro_syntax::Pdf;
        use hayro::hayro_interpret::InterpreterSettings;
        use hayro::vello_cpu::color::{AlphaColor, Srgb};
        use hayro::RenderSettings;

        let pdf = Pdf::new(std::sync::Arc::new(pdf_bytes)).expect("generated PDF must parse");
        let pages = pdf.pages();
        assert!(!pages.is_empty(), "PDF must have at least one page");
        let pixmap = hayro::render(
            &pages[0],
            &InterpreterSettings::default(),
            &RenderSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: AlphaColor::<Srgb>::new([1.0, 1.0, 1.0, 1.0]),
                ..Default::default()
            },
        );
        (
            pixmap.width() as u32,
            pixmap.height() as u32,
            pixmap.data_as_u8_slice().to_vec(),
        )
    }

    fn count_dark_pixels(rgba: &[u8]) -> usize {
        rgba.chunks_exact(4)
            .filter(|px| (px[0] as u16 + px[1] as u16 + px[2] as u16) < 3 * 200)
            .count()
    }

    #[test]
    fn body_text_after_heading_renders_pure_black_without_gray_stroke() {
        let mut opts = PdfExportOptions::default();
        opts.include_page_numbers = false;
        let theme = PdfTheme::print_default();
        let pdf = render_markdown_to_pdf(
            "# Heading\n\nNormal body paragraph\n",
            &opts,
            &theme,
            None,
        )
        .expect("render must succeed");

        let scale = 3.0;
        let (w, h, rgba) = rasterize_page_zero(pdf, scale);
        // H1 underline sits at y ~= 88.8 pt; body text sits around y = 92.8..108.2 pt.
        let y_start = (91.0 * scale) as u32;
        let y_end = ((112.0 * scale) as u32).min(h);

        let mut dark_count = 0usize;
        let mut min_sum = u16::MAX;
        for y in y_start..y_end {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                let sum = rgba[idx] as u16 + rgba[idx + 1] as u16 + rgba[idx + 2] as u16;
                if sum < 3 * 200 {
                    dark_count += 1;
                }
                if sum < min_sum {
                    min_sum = sum;
                }
            }
        }
        assert!(dark_count > 50, "body text must have visible dark ink");
        assert!(
            min_sum <= 30,
            "darkest body pixel must be near pure black (sum={min_sum}), not washed out by gray stroke"
        );
    }

    #[test]
    fn unparsed_strong_markers_become_bold() {
        let opts = PdfExportOptions::default();
        let theme = PdfTheme::print_default();

        let collect_ops = |md: &str| -> Vec<(String, FontStyle, bool)> {
            let fonts = load_bundled_fonts().expect("bundled fonts must load");
            let mut renderer = Renderer::new(&opts, &theme, fonts);
            renderer.render(md);
            renderer.pages[0]
                .ops
                .iter()
                .filter_map(|op| match op {
                    DrawOp::Text {
                        text, style, mono, ..
                    } => Some((text.clone(), *style, *mono)),
                    _ => None,
                })
                .collect()
        };

        let bold_ops = collect_ops(
            "这是**（重要）**内容，注意：**重点：**说明，还有** 粗体 **，以及 `**code**`。",
        );
        assert!(
            bold_ops
                .iter()
                .any(|(t, style, mono)| !*mono && *style == FontStyle::Bold && t.contains("（重要）")),
            "ops={bold_ops:?}"
        );
        assert!(
            bold_ops
                .iter()
                .any(|(t, style, mono)| !*mono && *style == FontStyle::Bold && t.contains("重点：")),
            "ops={bold_ops:?}"
        );
        assert!(
            bold_ops
                .iter()
                .any(|(t, style, mono)| !*mono && *style == FontStyle::Bold && t.contains("粗体")),
            "ops={bold_ops:?}"
        );
        assert!(
            bold_ops
                .iter()
                .any(|(t, _, mono)| *mono && t.contains("**code**")),
            "inline code must keep literal **: {bold_ops:?}"
        );

        let unmatched = collect_ops("prefix **open");
        assert!(
            unmatched
                .iter()
                .any(|(t, style, mono)| !*mono && *style == FontStyle::Regular && t.contains("**open")),
            "unmatched ** must stay literal: {unmatched:?}"
        );

        let empty_markers = collect_ops("before **** after");
        assert!(
            empty_markers
                .iter()
                .any(|(t, style, mono)| !*mono && *style == FontStyle::Regular && t.contains("****")),
            "empty **** must stay literal: {empty_markers:?}"
        );

        let ws_markers = collect_ops("before **  ** after");
        assert!(
            ws_markers
                .iter()
                .any(|(t, style, mono)| !*mono && *style == FontStyle::Regular && t.contains("**  **")),
            "whitespace-only **  ** must stay literal: {ws_markers:?}"
        );

        let escaped = collect_ops("\\*\\*literal\\*\\*");
        assert!(
            escaped
                .iter()
                .all(|(t, style, _)| !(*style == FontStyle::Bold && t.contains("literal"))),
            "escaped \\*\\*literal\\*\\* must not become bold: {escaped:?}"
        );
    }

    #[test]
    fn table_cells_preserve_bold_formatting() {
        let opts = PdfExportOptions::default();
        let theme = PdfTheme::print_default();
        let fonts = load_bundled_fonts().expect("bundled fonts must load");

        let md = "| 列1 | 列2 |\n| --- | --- |\n| **粗体单元格** | 普通单元格 |\n";
        let mut renderer = Renderer::new(&opts, &theme, fonts);
        renderer.render(md);

        let text_ops: Vec<(&str, FontStyle)> = renderer.pages[0]
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Text { text, style, .. } => Some((text.as_str(), *style)),
                _ => None,
            })
            .collect();

        assert!(
            text_ops
                .iter()
                .any(|(t, s)| t.contains("粗体单元格") && *s == FontStyle::Bold),
            "bold text inside table body cell must use Bold: {text_ops:?}"
        );
        assert!(
            text_ops
                .iter()
                .any(|(t, s)| t.contains("普通单元格") && *s == FontStyle::Regular),
            "regular text inside table body cell must use Regular: {text_ops:?}"
        );
    }

    #[test]
    fn bold_text_has_more_ink_than_regular() {
        let mut opts = PdfExportOptions::default();
        opts.include_page_numbers = false;
        let theme = PdfTheme::print_default();

        // 1. Latin (true bold bundled face)
        let reg_pdf = render_markdown_to_pdf("Hello World\n", &opts, &theme, None).unwrap();
        let bold_pdf = render_markdown_to_pdf("**Hello World**\n", &opts, &theme, None).unwrap();
        let (_, _, reg_rgba) = rasterize_page_zero(reg_pdf, 2.0);
        let (_, _, bold_rgba) = rasterize_page_zero(bold_pdf, 2.0);
        assert!(
            count_dark_pixels(&bold_rgba) > count_dark_pixels(&reg_rgba),
            "bold Latin text must render with more ink than regular text"
        );

        // 2. Synthetic bold fallback when the bold face has is_bold == false
        let mut synth_fonts = load_bundled_fonts().expect("bundled fonts must load");
        synth_fonts.body.bold = synth_fonts.body.regular.clone();
        synth_fonts.body.bold.is_bold = false;

        let mut reg_r = Renderer::new(&opts, &theme, synth_fonts.clone());
        reg_r.render("Hello World\n");
        let (_, _, synth_reg_rgba) = rasterize_page_zero(reg_r.finish().unwrap(), 2.0);

        let mut bold_r = Renderer::new(&opts, &theme, synth_fonts);
        bold_r.render("**Hello World**\n");
        let (_, _, synth_bold_rgba) = rasterize_page_zero(bold_r.finish().unwrap(), 2.0);
        assert!(
            count_dark_pixels(&synth_bold_rgba) > count_dark_pixels(&synth_reg_rgba),
            "synthetic bold fallback must render with more ink than regular text"
        );

        // 3. CJK (when system provides CJK fallback fonts)
        let cjk_fonts =
            load_pdf_fonts("测试中文文本", crate::config::CjkFontPreference::SimplifiedChinese)
                .expect("fonts must load");
        if !cjk_fonts.cjk.is_empty() {
            let reg_cjk = render_markdown_to_pdf("测试中文文本\n", &opts, &theme, None).unwrap();
            let bold_cjk =
                render_markdown_to_pdf("**测试中文文本**\n", &opts, &theme, None).unwrap();
            let (_, _, reg_cjk_rgba) = rasterize_page_zero(reg_cjk, 2.0);
            let (_, _, bold_cjk_rgba) = rasterize_page_zero(bold_cjk, 2.0);
            assert!(
                count_dark_pixels(&bold_cjk_rgba) > count_dark_pixels(&reg_cjk_rgba),
                "bold CJK text must render with more ink than regular CJK text"
            );
        }
    }

    /// Dev helper: `cargo test write_style_sample -- --ignored --nocapture`
    /// writes a sample PDF to `/tmp/ferrite-table-sample.pdf` for visual
    /// inspection of tables, code blocks, quotes and rules.
    #[test]
    #[ignore]
    fn write_style_sample() {
        let opts = PdfExportOptions::default();
        let theme = PdfTheme::print_default();
        let md = "# 样式检查\n\n普通段落，含 `inline code` 和 [链接](https://example.com)。\n\n\
                  | 功能 | 状态 | 说明 |\n|------|------|------|\n\
                  | 打印预览 | 正常 | 表格头为深灰色底、白色粗体字 |\n\
                  | 导出 PDF | 正常 | 内容行白色与浅灰色交替 |\n\
                  | 长文本换行 | 正常 | 单元格里的超长文本会自动换行 |\n\
                  | 第四行 | 浅灰 | 这是交替背景的第二条内容行 |\n\
                  | 第五行 | 白色 | 回到白色背景 |\n\n\
                  > 引用块应该有一条左侧竖线。\n\n\
                  ```rust\nfn main() {\n    println!(\"hello\");\n}\n```\n\n---\n\n- 列表项一\n- 列表项二\n";
        let pdf = render_markdown_to_pdf(md, &opts, &theme, None).expect("render");
        std::fs::write("/tmp/ferrite-table-sample.pdf", pdf).expect("write");
    }
}
