//! LaTeX math parser built on `pulldown-latex` events (pure Rust, no JS runtime).
//!
//! Converts `pulldown_latex::Parser` output into our own backend-agnostic
//! [`MathNode`] tree with error recovery: unknown commands or malformed syntax
//! yield a visible error node instead of panicking or dropping surrounding math.

use pulldown_latex::{
    config::{DisplayMode, RenderConfig},
    event::{
        ArrayColumn, Content, DelimiterType, Dimension, DimensionUnit, EnvironmentFlow, Event,
        Font, Grouping, Line, ScriptPosition, ScriptType, StateChange, Style, Visual,
    },
    push_mathml, Parser, Storage,
};

use super::ast::{
    color_from_change, relation_string, AtomClass, ColAlign, GlyphStyle, MathNode, RuleLine,
    ScriptPos,
};
use super::glyphs::map_math_char;

#[derive(Debug, Clone, Copy)]
struct ParseState {
    font: Option<Font>,
    color: Option<(u8, u8, u8)>,
    style: Style,
}

impl ParseState {
    fn new(display: bool) -> Self {
        Self {
            font: None,
            color: None,
            style: if display { Style::Display } else { Style::Text },
        }
    }

    /// Font style + default italic rule matching LaTeX / KaTeX conventions:
    /// single Latin letters and lowercase Greek are italic by default; numbers,
    /// functions and uppercase Greek are upright.
    fn glyph_style(&self, default_italic: bool) -> GlyphStyle {
        match self.font {
            Some(Font::Monospace) => GlyphStyle::Monospace,
            Some(Font::SansSerif | Font::SansSerifItalic | Font::SansSerifBoldItalic) => {
                GlyphStyle::Text
            }
            Some(_) => GlyphStyle::Upright,
            None => {
                if default_italic {
                    GlyphStyle::Italic
                } else {
                    GlyphStyle::Upright
                }
            }
        }
    }
}

fn script_state(parent: &ParseState) -> ParseState {
    ParseState {
        style: match parent.style {
            Style::Display | Style::Text => Style::Script,
            Style::Script | Style::ScriptScript => Style::ScriptScript,
        },
        ..*parent
    }
}

/// Convert a TeX dimension into em units (approximate conversions for non-em units).
pub fn dimension_to_em(dim: Dimension) -> f32 {
    match dim.unit {
        DimensionUnit::Em => dim.value,
        DimensionUnit::Mu => dim.value / 18.0,
        DimensionUnit::Ex => dim.value * 0.5,
        DimensionUnit::Pt => dim.value * 0.075,
        DimensionUnit::Bp => dim.value * 0.075,
        DimensionUnit::Pc => dim.value * 0.9,
        DimensionUnit::Mm => dim.value * 0.19,
        DimensionUnit::Cm => dim.value * 1.9,
        DimensionUnit::In => dim.value * 4.57,
        DimensionUnit::Dd => dim.value * 0.08,
        DimensionUnit::Cc => dim.value * 0.96,
        DimensionUnit::Sp => dim.value / 65536.0,
    }
}

/// Parse a LaTeX math body (without `$` / `$$` delimiters) into a [`MathNode`].
///
/// Never panics on malformed input; parse errors are recorded and appended as
/// visible [`MathNode::Error`] markers while valid parts of the formula still render.
pub fn parse_latex(input: &str, display: bool) -> MathNode {
    let storage = Storage::new();
    let mut events: Vec<Result<Event<'_>, String>> = Vec::new();
    for item in Parser::new(input, &storage) {
        match item {
            Ok(ev) => events.push(Ok(ev)),
            Err(e) => events.push(Err(short_error_message(&e.to_string()))),
        }
    }
    let mut cursor = EventCursor { events, pos: 0 };
    let mut state = ParseState::new(display);
    let mut errors = Vec::new();
    let node = parse_seq(&mut cursor, &mut state, None, display, &mut errors, 0);
    if errors.is_empty() {
        node
    } else {
        // Deduplicate identical error strings to avoid noisy repeated banners.
        let mut seen: Vec<String> = Vec::new();
        for msg in errors {
            if !seen.contains(&msg) {
                seen.push(msg);
            }
        }
        let mut items = vec![node];
        for msg in seen {
            items.push(MathNode::Error { message: msg });
        }
        MathNode::row(items)
    }
}

/// Serialize LaTeX math to a complete MathML `<math ...>` element (HTML export).
pub fn latex_to_mathml(input: &str, display: bool) -> String {
    let storage = Storage::new();
    let parser = Parser::new(input, &storage);
    let config = RenderConfig {
        display_mode: if display {
            DisplayMode::Block
        } else {
            DisplayMode::Inline
        },
        annotation: None,
        error_color: (178, 34, 34),
        xml: true,
        math_style: Default::default(),
    };
    let mut out = String::new();
    if push_mathml(&mut out, parser, config).is_ok() {
        out
    } else {
        String::new()
    }
}

fn short_error_message(msg: &str) -> String {
    msg.lines()
        .next()
        .unwrap_or("invalid LaTeX")
        .chars()
        .take(120)
        .collect()
}

struct EventCursor<'a> {
    events: Vec<Result<Event<'a>, String>>,
    pos: usize,
}

impl<'a> EventCursor<'a> {
    fn peek_ok(&self) -> Option<&Event<'a>> {
        self.events.get(self.pos).and_then(|r| r.as_ref().ok())
    }

    fn skip_errors(&mut self, errors: &mut Vec<String>) {
        while let Some(Err(msg)) = self.events.get(self.pos) {
            errors.push(msg.clone());
            self.pos += 1;
        }
    }

    fn next_ok(&mut self, errors: &mut Vec<String>) -> Option<Event<'a>> {
        loop {
            let ev = self.events.get(self.pos)?;
            match ev {
                Ok(ev) => {
                    self.pos += 1;
                    return Some(ev.clone());
                }
                Err(msg) => {
                    errors.push(msg.clone());
                    self.pos += 1;
                }
            }
        }
    }

    fn is_at_end(&mut self, stop: &StopCondition) -> bool {
        match stop {
            StopCondition::EndTag => match self.peek_ok() {
                Some(Event::End) => true,
                Some(Event::EnvironmentFlow(_)) => true,
                _ => false,
            },
        }
    }
}

enum StopCondition {
    EndTag,
}

fn skip_to_group_end(cur: &mut EventCursor<'_>, depth_guard: usize, errors: &mut Vec<String>) {
    if depth_guard > 128 {
        return;
    }
    let mut balance = 0i32;
    while cur.pos < cur.events.len() {
        match cur.next_ok(errors) {
            Some(Event::Begin(_)) => balance += 1,
            Some(Event::End) => {
                if balance == 0 {
                    return;
                }
                balance -= 1;
            }
            _ => {}
        }
    }
}

fn parse_seq(
    cur: &mut EventCursor<'_>,
    state: &mut ParseState,
    stop: Option<&StopCondition>,
    display: bool,
    errors: &mut Vec<String>,
    depth: usize,
) -> MathNode {
    if depth > 128 {
        errors.push("formula nesting too deep".to_string());
        return MathNode::Row(Vec::new());
    }
    let mut items = Vec::new();
    loop {
        cur.skip_errors(errors);
        let stop_here = match stop {
            None => cur.pos >= cur.events.len(),
            Some(s) => cur.is_at_end(s),
        };
        if stop_here {
            break;
        }
        let prev_pos = cur.pos;
        if let Some(node) = parse_one(cur, state, display, errors, depth) {
            items.push(node);
        }
        if cur.pos == prev_pos {
            // Always advance on unexpected tokens to guarantee progress.
            cur.pos += 1;
        }
    }
    MathNode::row(items)
}

fn parse_element(
    cur: &mut EventCursor<'_>,
    state: &ParseState,
    display: bool,
    errors: &mut Vec<String>,
    depth: usize,
) -> MathNode {
    if depth > 128 {
        errors.push("formula nesting too deep".to_string());
        return MathNode::Row(Vec::new());
    }
    loop {
        cur.skip_errors(errors);
        if cur.pos >= cur.events.len() {
            return MathNode::Row(Vec::new());
        }
        match cur.peek_ok() {
            Some(Event::End) => {
                cur.pos += 1;
                return MathNode::Row(Vec::new());
            }
            Some(Event::EnvironmentFlow(_)) => {
                cur.pos += 1;
                continue;
            }
            Some(Event::StateChange(sc)) => {
                let sc = *sc;
                cur.pos += 1;
                let mut s = *state;
                apply_state(&mut s, sc);
                // A font/color state change applies to following content inside this scope.
                let next = parse_element(cur, &s, display, errors, depth + 1);
                return wrap_explicit_state(next, &s);
            }
            _ => {
                let mut s = *state;
                return parse_one(cur, &mut s, display, errors, depth)
                    .unwrap_or(MathNode::Row(Vec::new()));
            }
        }
    }
}

fn apply_state(state: &mut ParseState, sc: StateChange) {
    match sc {
        StateChange::Font(font) => state.font = font,
        StateChange::Color(c) => {
            if let Some(rgb) = color_from_change(c) {
                state.color = Some(rgb);
            }
        }
        StateChange::Style(style) => state.style = style,
    }
}

/// Font state changes outside explicit `{}` groups persist for the group; when
/// consumed inside `parse_element` we already propagated them into child nodes.
fn wrap_explicit_state(node: MathNode, _state: &ParseState) -> MathNode {
    node
}

fn parse_one(
    cur: &mut EventCursor<'_>,
    state: &mut ParseState,
    display: bool,
    errors: &mut Vec<String>,
    depth: usize,
) -> Option<MathNode> {
    match cur.next_ok(errors)? {
        Event::End => None,
        Event::StateChange(sc) => {
            apply_state(state, sc);
            // Inline state changes apply to subsequent siblings in this group.
            None
        }
        Event::EnvironmentFlow(_) => None,
        Event::Space { width, height, .. } => {
            let w = width.map(dimension_to_em).unwrap_or(0.0);
            let h = height.map(dimension_to_em).unwrap_or(0.0);
            Some(MathNode::Space(if w != 0.0 { w } else { h }))
        }
        Event::Visual(Visual::Negation) => {
            let target = parse_element(cur, state, display, errors, depth + 1);
            Some(MathNode::Negation(Box::new(target)))
        }
        Event::Visual(Visual::Fraction(thickness)) => {
            let rule = thickness.map(|d| d.value != 0.0).unwrap_or(true);
            let bar = thickness
                .filter(|d| d.value != 0.0)
                .map(|d| dimension_to_em(d).max(0.03));
            let num_state = script_state(state);
            let num = parse_element(cur, &num_state, false, errors, depth + 1);
            let den = parse_element(cur, &num_state, false, errors, depth + 1);
            Some(MathNode::Fraction {
                num: Box::new(num),
                den: Box::new(den),
                rule,
                bar_thickness: bar,
            })
        }
        Event::Visual(Visual::SquareRoot) => {
            let radicand = parse_element(cur, state, display, errors, depth + 1);
            Some(MathNode::Radical {
                radicand: Box::new(radicand),
                index: None,
            })
        }
        Event::Visual(Visual::Root) => {
            // pulldown-latex emits radicand then index (verified by probe).
            let radicand = parse_element(cur, state, display, errors, depth + 1);
            let index = parse_element(cur, &script_state(state), false, errors, depth + 1);
            Some(MathNode::Radical {
                radicand: Box::new(radicand),
                index: Some(Box::new(index)),
            })
        }
        Event::Script { ty, position } => {
            let pos = match position {
                ScriptPosition::Right => ScriptPos::Right,
                ScriptPosition::AboveBelow => ScriptPos::AboveBelow,
                ScriptPosition::Movable => {
                    if matches!(state.style, Style::Display) {
                        ScriptPos::AboveBelow
                    } else {
                        ScriptPos::Right
                    }
                }
            };
            let sstate = script_state(state);
            // Script event stream order: base, [sub], [sup].
            let base = parse_element(cur, state, display, errors, depth + 1);
            let (sub, sup) = match ty {
                ScriptType::Subscript => (
                    Some(parse_element(cur, &sstate, false, errors, depth + 1)),
                    None,
                ),
                ScriptType::Superscript => (
                    None,
                    Some(parse_element(cur, &sstate, false, errors, depth + 1)),
                ),
                ScriptType::SubSuperscript => (
                    Some(parse_element(cur, &sstate, false, errors, depth + 1)),
                    Some(parse_element(cur, &sstate, false, errors, depth + 1)),
                ),
            };
            // Accent-like scripts: bare '^', '‾', '→', '˙', '~' above base are drawn
            // as accents by layout (detected via AboveBelow on a tiny accent symbol).
            Some(MathNode::Scripts {
                base: Box::new(base),
                sub: sub.map(Box::new),
                sup: sup.map(Box::new),
                pos,
            })
        }
        Event::Begin(group) => Some(parse_group(group, cur, state, display, errors, depth + 1)),
        Event::Content(content) => Some(content_node(content, *state)),
    }
}

fn parse_group(
    group: Grouping,
    cur: &mut EventCursor<'_>,
    state: &ParseState,
    display: bool,
    errors: &mut Vec<String>,
    depth: usize,
) -> MathNode {
    if depth > 128 {
        errors.push("formula nesting too deep".to_string());
        skip_to_group_end(cur, 129, errors);
        return MathNode::Row(Vec::new());
    }
    match group {
        Grouping::Normal => {
            let mut inner_state = *state;
            let body = parse_seq(
                cur,
                &mut inner_state,
                Some(&StopCondition::EndTag),
                display,
                errors,
                depth + 1,
            );
            consume_end_tag(cur);
            body
        }
        Grouping::LeftRight(left, right) => {
            let mut inner_state = *state;
            let body = parse_seq(
                cur,
                &mut inner_state,
                Some(&StopCondition::EndTag),
                display,
                errors,
                depth + 1,
            );
            consume_end_tag(cur);
            MathNode::Delimited {
                left,
                right,
                body: Box::new(body),
                stretchy: true,
                atom: AtomClass::Inner,
            }
        }
        other => parse_matrix_group(&other, cur, state, display, errors, depth),
    }
}

fn consume_end_tag(cur: &mut EventCursor<'_>) {
    if matches!(cur.peek_ok(), Some(Event::End)) {
        cur.pos += 1;
    }
}

struct MatrixAccum {
    rows: Vec<Vec<MathNode>>,
    row_gaps: Vec<f32>,
    hlines: Vec<(usize, RuleLine)>,
    vlines: Vec<RuleLine>,
    alignments: Vec<ColAlign>,
}

impl MatrixAccum {
    fn new(alignments: Vec<ColAlign>, vlines: Vec<RuleLine>) -> Self {
        Self {
            rows: vec![Vec::new()],
            row_gaps: Vec::new(),
            hlines: Vec::new(),
            vlines,
            alignments,
        }
    }

    fn finish(
        mut self,
        default_align: ColAlign,
        atom: AtomClass,
        row_open_brace: Option<char>,
    ) -> MathNode {
        // Drop trailing completely-empty row produced by a final `\\`.
        if self.rows.len() > 1
            && self.rows.last().is_some_and(|r| {
                r.iter()
                    .all(|n| matches!(n, MathNode::Row(v) if v.is_empty()))
            })
        {
            self.rows.pop();
            self.row_gaps.pop();
            self.hlines.retain(|(row, _)| *row < self.rows.len());
        }
        let max_cols = self
            .rows
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or(1)
            .max(self.alignments.len())
            .max(1);
        self.alignments.resize(max_cols, default_align);
        MathNode::Matrix {
            rows: self.rows,
            alignments: self.alignments,
            row_gaps: self.row_gaps,
            hlines: self.hlines,
            vlines: self.vlines,
            row_open_brace,
            atom,
        }
    }
}

fn line_from_pdl(line: Line) -> RuleLine {
    match line {
        Line::Solid => RuleLine::Solid,
        Line::Dashed => RuleLine::Dashed,
    }
}

fn parse_matrix_group(
    group: &Grouping,
    cur: &mut EventCursor<'_>,
    state: &ParseState,
    display: bool,
    errors: &mut Vec<String>,
    depth: usize,
) -> MathNode {
    let is_cases_left = matches!(group, Grouping::Cases { left: true });
    let is_cases_right = matches!(group, Grouping::Cases { left: false });

    let (default_align, mut acc, row_open_brace) = match group {
        Grouping::Array(cols) => {
            let mut aligns = Vec::new();
            let mut vlines = Vec::new();
            for col in cols.iter() {
                match col {
                    ArrayColumn::Column(a) => aligns.push(ColAlign::from(*a)),
                    ArrayColumn::Separator(l) => vlines.push(line_from_pdl(*l)),
                }
            }
            (
                aligns.first().copied().unwrap_or(ColAlign::Center),
                MatrixAccum::new(aligns, vlines),
                None,
            )
        }
        Grouping::Matrix { alignment } => (
            ColAlign::from(*alignment),
            MatrixAccum::new(vec![ColAlign::from(*alignment)], Vec::new()),
            None,
        ),
        Grouping::SubArray { alignment } => (
            ColAlign::from(*alignment),
            MatrixAccum::new(vec![ColAlign::from(*alignment)], Vec::new()),
            None,
        ),
        Grouping::Cases { left } => (
            ColAlign::Left,
            MatrixAccum::new(vec![ColAlign::Left, ColAlign::Left], Vec::new()),
            if *left { Some('{') } else { None },
        ),
        Grouping::Align { .. }
        | Grouping::Aligned
        | Grouping::Alignat { .. }
        | Grouping::Alignedat { .. } => (
            ColAlign::Left,
            MatrixAccum::new(vec![ColAlign::Left], Vec::new()),
            None,
        ),
        Grouping::Gather { .. }
        | Grouping::Gathered
        | Grouping::Multline
        | Grouping::Split
        | Grouping::Equation { .. } => (
            ColAlign::Center,
            MatrixAccum::new(vec![ColAlign::Center], Vec::new()),
            None,
        ),
        _ => {
            // Should not be reached; treat as normal group.
            let mut inner_state = *state;
            let body = parse_seq(
                cur,
                &mut inner_state,
                Some(&StopCondition::EndTag),
                display,
                errors,
                depth + 1,
            );
            consume_end_tag(cur);
            return body;
        }
    };

    let mut inner_state = ParseState::new(display);
    inner_state.font = state.font;

    loop {
        cur.skip_errors(errors);
        let is_end = match cur.peek_ok() {
            None => true,
            Some(Event::End) => true,
            _ => false,
        };
        if is_end {
            consume_end_tag(cur);
            break;
        }

        match cur.peek_ok() {
            Some(Event::EnvironmentFlow(EnvironmentFlow::Alignment)) => {
                cur.pos += 1;
                inner_state = ParseState::new(display);
                inner_state.font = state.font;
                let cur_row = acc.rows.len() - 1;
                if acc.rows[cur_row].len() < 64 {
                    acc.rows[cur_row].push(MathNode::Row(Vec::new()));
                }
            }
            Some(Event::EnvironmentFlow(EnvironmentFlow::NewLine { .. })) => {
                let spacing = match cur.peek_ok() {
                    Some(Event::EnvironmentFlow(EnvironmentFlow::NewLine { spacing, .. })) => {
                        spacing.map(dimension_to_em).unwrap_or(0.0)
                    }
                    _ => 0.0,
                };
                cur.pos += 1;
                let current_idx = acc.rows.len();
                let last_lines = match &cur.events[cur.pos - 1] {
                    Ok(Event::EnvironmentFlow(EnvironmentFlow::NewLine {
                        horizontal_lines,
                        ..
                    })) => horizontal_lines.clone(),
                    _ => Box::new([]) as Box<[Line]>,
                };
                for l in last_lines.iter() {
                    acc.hlines.push((current_idx, line_from_pdl(*l)));
                }
                acc.row_gaps.push(spacing.max(0.0));
                acc.rows.push(Vec::new());
                inner_state = ParseState::new(display);
                inner_state.font = state.font;
            }
            Some(Event::EnvironmentFlow(EnvironmentFlow::StartLines { lines })) => {
                let ls: Vec<Line> = lines.iter().copied().collect();
                for l in ls {
                    acc.hlines.push((0, line_from_pdl(l)));
                }
                cur.pos += 1;
            }
            Some(Event::StateChange(sc)) => {
                let sc = *sc;
                cur.pos += 1;
                apply_state(&mut inner_state, sc);
            }
            _ => {
                if let Some(node) = parse_one(cur, &mut inner_state, display, errors, depth + 1) {
                    let cur_row = acc.rows.len() - 1;
                    if acc.rows[cur_row].is_empty() {
                        acc.rows[cur_row].push(node);
                    } else {
                        let last = acc.rows[cur_row].last_mut();
                        match last {
                            Some(MathNode::Row(items)) => items.push(node),
                            _ => {
                                let prev =
                                    acc.rows[cur_row].pop().unwrap_or(MathNode::Row(Vec::new()));
                                acc.rows[cur_row].push(MathNode::row(vec![prev, node]));
                            }
                        }
                    }
                }
            }
        }
    }

    // Merge per-cell accumulated rows (each cell may hold several fragments).
    let merged_rows: Vec<Vec<MathNode>> = acc
        .rows
        .into_iter()
        .map(|row| {
            // Cells were pushed as Row chunks; keep them as individual columns.
            row.into_iter().collect()
        })
        .collect();
    acc.rows = merged_rows;

    let body = acc.finish(default_align, AtomClass::Inner, row_open_brace);
    if is_cases_left {
        return MathNode::Delimited {
            left: Some('{'),
            right: None,
            body: Box::new(body),
            stretchy: true,
            atom: AtomClass::Opening,
        };
    }
    if is_cases_right {
        return MathNode::Delimited {
            left: None,
            right: Some('}'),
            body: Box::new(body),
            stretchy: true,
            atom: AtomClass::Closing,
        };
    }
    body
}

fn content_node(content: Content<'_>, state: ParseState) -> MathNode {
    let color = state.color;
    match content {
        Content::Text(text) => {
            // Preserve whitespace as visible text spacing (MathML nbsp semantics).
            MathNode::Text {
                text: text.replace('\u{00A0}', " "),
                style: GlyphStyle::Text,
                color,
            }
        }
        Content::Number(num) => {
            let font = match state.font {
                Some(Font::BoldSymbol) => Font::Bold,
                other => other.unwrap_or(Font::UpRight),
            };
            let mapped: String = num.chars().map(|c| map_math_char(font, c)).collect();
            MathNode::Symbol {
                text: mapped,
                style: GlyphStyle::Upright,
                atom: AtomClass::Ordinary,
                color,
                large_op: false,
                stretchy: false,
            }
        }
        Content::Function(name) => {
            let font = state.font.unwrap_or(Font::UpRight);
            let text: String = name.chars().map(|c| map_math_char(font, c)).collect();
            MathNode::Symbol {
                text,
                style: GlyphStyle::Upright,
                atom: AtomClass::Operator,
                color,
                large_op: false,
                stretchy: false,
            }
        }
        Content::Ordinary { content, stretchy } => {
            let (mapped, style) = if stretchy {
                (content.to_string(), GlyphStyle::Upright)
            } else {
                let default_italic = match state.font {
                    Some(_) => false,
                    None => {
                        (c_is_latin_or_lower_greek(content))
                            && !(content.is_uppercase() && !content.is_ascii_uppercase())
                    }
                };
                match state.font {
                    Some(font) => {
                        let mc = map_math_char(font, content);
                        let gs =
                            if matches!(font, Font::Italic | Font::BoldItalic | Font::BoldSymbol) {
                                GlyphStyle::Italic
                            } else {
                                GlyphStyle::Upright
                            };
                        (mc.to_string(), gs)
                    }
                    None => {
                        // Default TeX math italic uses mathematical italic Unicode glyphs
                        // so embedded math font renders true italic shapes.
                        let mc = map_math_char(Font::Italic, content);
                        (mc.to_string(), state.glyph_style(default_italic))
                    }
                }
            };
            MathNode::Symbol {
                text: mapped,
                style,
                atom: if stretchy {
                    AtomClass::Operator
                } else {
                    AtomClass::Ordinary
                },
                color,
                large_op: false,
                stretchy,
            }
        }
        Content::LargeOp { content, small: _ } => {
            let font = match state.font {
                Some(Font::BoldSymbol) => Font::Bold,
                _ => Font::UpRight,
            };
            MathNode::Symbol {
                text: map_math_char(font, content).to_string(),
                style: GlyphStyle::Upright,
                atom: AtomClass::Operator,
                color,
                large_op: true,
                stretchy: false,
            }
        }
        Content::BinaryOp { content, small: _ } => MathNode::Symbol {
            text: content.to_string(),
            style: GlyphStyle::Upright,
            atom: AtomClass::Binary,
            color,
            large_op: false,
            stretchy: false,
        },
        Content::Relation {
            content: rel,
            small: _,
        } => MathNode::Symbol {
            text: relation_string(rel),
            style: GlyphStyle::Upright,
            atom: AtomClass::Relation,
            color,
            large_op: false,
            stretchy: false,
        },
        Content::Delimiter {
            content: c,
            size,
            ty,
        } => {
            let atom = match ty {
                DelimiterType::Open => AtomClass::Opening,
                DelimiterType::Close => AtomClass::Closing,
                DelimiterType::Fence => AtomClass::Ordinary,
            };
            let _ = size;
            let atom = if c == '|' || c == '∥' {
                AtomClass::Ordinary
            } else {
                atom
            };
            let text = delimiter_text(c);
            MathNode::Symbol {
                text,
                style: GlyphStyle::Upright,
                atom,
                color,
                large_op: false,
                stretchy: false,
            }
        }
        Content::Punctuation(c) => MathNode::Symbol {
            text: c.to_string(),
            style: GlyphStyle::Upright,
            atom: AtomClass::Punctuation,
            color,
            large_op: false,
            stretchy: false,
        },
    }
}

fn delimiter_text(c: char) -> String {
    match c {
        '.' | '\0' => String::new(),
        other => other.to_string(),
    }
}

fn c_is_latin_or_lower_greek(c: char) -> bool {
    c.is_ascii_alphabetic()
        || ('\u{03B1}'..='\u{03C9}').contains(&c)
        || ('\u{0391}'..='\u{03A1}').contains(&c)
        || ('\u{03A3}'..='\u{03A9}').contains(&c)
}
