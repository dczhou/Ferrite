//! Internal math AST and Unicode math alphanumeric glyph mapping.
//!
//! Pure Rust, backend-agnostic representation produced from `pulldown-latex`
//! events and consumed by both the native egui layout engine and the MathML
//! serializer used for HTML export.

use pulldown_latex::event::{ColorChange, ColorTarget, ColumnAlignment, RelationContent};

/// TeX atom category used for inter-atom spacing (The TeXbook, Ch. 18).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtomClass {
    Ordinary,
    Operator,
    Binary,
    Relation,
    Opening,
    Closing,
    Punctuation,
    Inner,
}

/// Horizontal alignment of a matrix/array column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColAlign {
    Left,
    Center,
    Right,
}

impl From<ColumnAlignment> for ColAlign {
    fn from(value: ColumnAlignment) -> Self {
        match value {
            ColumnAlignment::Left => Self::Left,
            ColumnAlignment::Center => Self::Center,
            ColumnAlignment::Right => Self::Right,
        }
    }
}

/// Position of scripts relative to their base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptPos {
    /// Sub/superscripts to the right of the base.
    Right,
    /// Sub/superscripts stacked above and below the base (limits / accents).
    AboveBelow,
}

/// Font variant carried by a glyph run (already resolved to concrete glyphs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlyphStyle {
    /// Standard math typeface (DejaVu Math TeX Gyre) upright glyph.
    Upright,
    /// Standard math typeface italic math glyph.
    Italic,
    /// Text-mode content (`\text{...}`) rendered with the UI prose font.
    Text,
    /// Monospace content (`\texttt{...}`).
    Monospace,
}

/// Horizontal rule style for array environments (`\hline` / `|`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleLine {
    Solid,
    Dashed,
}

/// Mathematical expression node.
#[derive(Debug, Clone, PartialEq)]
pub enum MathNode {
    /// Horizontal sequence of nodes.
    Row(Vec<MathNode>),
    /// Styled text run.
    Text {
        text: String,
        style: GlyphStyle,
        color: Option<(u8, u8, u8)>,
    },
    /// A single symbol / glyph run with its TeX atom category.
    Symbol {
        text: String,
        style: GlyphStyle,
        atom: AtomClass,
        color: Option<(u8, u8, u8)>,
        /// Whether the character is a large operator (`\sum`, `\int`, ...).
        large_op: bool,
        /// Whether a stretchy delimiter or accent should stretch.
        stretchy: bool,
    },
    /// Whitespace (in em units relative to current font size).
    Space(f32),
    /// Fraction (`rule = false` for `\binom` / `\atop`).
    Fraction {
        num: Box<MathNode>,
        den: Box<MathNode>,
        rule: bool,
        bar_thickness: Option<f32>,
    },
    /// Square root or nth root.
    Radical {
        radicand: Box<MathNode>,
        index: Option<Box<MathNode>>,
    },
    /// Base with optional subscript and superscript.
    Scripts {
        base: Box<MathNode>,
        sub: Option<Box<MathNode>>,
        sup: Option<Box<MathNode>>,
        pos: ScriptPos,
    },
    /// Parenthesized / bracketed / `\left...\right` group.
    Delimited {
        left: Option<char>,
        right: Option<char>,
        body: Box<MathNode>,
        stretchy: bool,
        atom: AtomClass,
    },
    /// Matrix, array, aligned equations, or cases.
    Matrix {
        rows: Vec<Vec<MathNode>>,
        alignments: Vec<ColAlign>,
        row_gaps: Vec<f32>,
        hlines: Vec<(usize, RuleLine)>,
        vlines: Vec<RuleLine>,
        row_open_brace: Option<char>,
        atom: AtomClass,
    },
    /// Logical negation of a relation or symbol (`\not`).
    Negation(Box<MathNode>),
    /// Recoverable LaTeX parse error; rendered as inline error text and source.
    Error { message: String },
}

impl MathNode {
    pub fn row(items: Vec<MathNode>) -> Self {
        let mut flat = Vec::new();
        for item in items {
            match item {
                MathNode::Row(inner) => flat.extend(inner),
                other => flat.push(other),
            }
        }
        match flat.len() {
            0 => MathNode::Row(Vec::new()),
            1 => flat.pop().unwrap_or(MathNode::Row(Vec::new())),
            _ => MathNode::Row(flat),
        }
    }

    #[cfg(test)]
    pub fn text(&self) -> String {
        match self {
            MathNode::Row(items) => items.iter().map(MathNode::text).collect(),
            MathNode::Text { text, .. } => text.clone(),
            MathNode::Symbol { text, .. } => text.clone(),
            MathNode::Space(w) => {
                if *w > 0.3 {
                    " ".to_string()
                } else {
                    String::new()
                }
            }
            MathNode::Fraction { num, den, .. } => {
                format!("{}/{}", num.text(), den.text())
            }
            MathNode::Radical { radicand, index } => match index {
                Some(idx) => format!("root[{}]({})", idx.text(), radicand.text()),
                None => format!("sqrt({})", radicand.text()),
            },
            MathNode::Scripts { base, sub, sup, .. } => {
                let mut s = base.text();
                if let Some(sub) = sub {
                    s.push('_');
                    s.push_str(&sub.text());
                }
                if let Some(sup) = sup {
                    s.push('^');
                    s.push_str(&sup.text());
                }
                s
            }
            MathNode::Delimited {
                left, right, body, ..
            } => {
                let mut s = String::new();
                if let Some(c) = left {
                    s.push(*c);
                }
                s.push_str(&body.text());
                if let Some(c) = right {
                    s.push(*c);
                }
                s
            }
            MathNode::Matrix { rows, .. } => rows
                .iter()
                .map(|r| r.iter().map(MathNode::text).collect::<Vec<_>>().join(" "))
                .collect::<Vec<_>>()
                .join(" "),
            MathNode::Negation(inner) => format!("¬{}", inner.text()),
            MathNode::Error { message } => format!("[LaTeX: {message}]"),
        }
    }

    /// TeX atom class at the outer level of this node, for spacing decisions.
    pub fn atom_class(&self) -> AtomClass {
        match self {
            MathNode::Row(items) => items
                .iter()
                .find(|n| !matches!(n, MathNode::Space(_)))
                .map(MathNode::atom_class)
                .unwrap_or(AtomClass::Ordinary),
            MathNode::Text { .. } => AtomClass::Ordinary,
            MathNode::Symbol { atom, .. } => *atom,
            MathNode::Space(_) => AtomClass::Ordinary,
            MathNode::Fraction { .. } | MathNode::Radical { .. } => AtomClass::Ordinary,
            MathNode::Scripts { base, .. } => base.atom_class(),
            MathNode::Delimited { atom, .. } => *atom,
            MathNode::Matrix { atom, .. } => *atom,
            MathNode::Negation(_) => AtomClass::Relation,
            MathNode::Error { .. } => AtomClass::Ordinary,
        }
    }
}

pub fn color_from_change(c: ColorChange) -> Option<(u8, u8, u8)> {
    match c.target {
        ColorTarget::Text => Some(c.color),
        ColorTarget::Background | ColorTarget::Border => None,
    }
}

pub fn relation_string(rel: RelationContent) -> String {
    let mut buf = [0u8; 8];
    String::from_utf8_lossy(rel.encode_utf8_to_buf(&mut buf)).into_owned()
}
