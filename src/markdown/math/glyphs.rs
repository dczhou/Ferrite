//! Unicode Mathematical Alphanumeric Symbols glyph mapping.
//!
//! Maps Latin, Greek, and digit characters to their Unicode mathvariant
//! codepoints (`\mathbf` → 𝐝, `\mathbb` → ℝ, math italic variables → 𝑑), using
//! standard Letterlike exceptions so the embedded math font has every glyph.

use pulldown_latex::event::Font;

/// Map a character under LaTeX font `font` to its display codepoint.
pub fn map_math_char(font: Font, c: char) -> char {
    let mapped = match font {
        Font::Bold => map_latin(c, 0, &BOLD_HOLES),
        Font::Italic => map_latin(c, 1, &ITALIC_HOLES),
        Font::BoldItalic => map_latin(c, 2, &[]),
        Font::Script => map_latin(c, 3, &SCRIPT_HOLES),
        Font::BoldScript => map_latin(c, 4, &[]),
        Font::Fraktur => map_latin(c, 5, &FRAKTUR_HOLES),
        Font::DoubleStruck => map_latin(c, 6, &DOUBLE_STRUCK_HOLES),
        Font::BoldFraktur => map_latin(c, 7, &[]),
        Font::SansSerif => map_latin(c, 8, &[]),
        Font::BoldSansSerif => map_latin(c, 9, &[]),
        Font::SansSerifItalic => map_latin(c, 10, &[]),
        Font::SansSerifBoldItalic => map_latin(c, 11, &[]),
        Font::Monospace => map_latin(c, 12, &[]),
        Font::UpRight => c,
        Font::DoubleStruckItalic => {
            return match c {
                'D' => '\u{2145}',
                'd' => '\u{2146}',
                'e' => '\u{2147}',
                'i' => '\u{2148}',
                'j' => '\u{2149}',
                _ => c,
            };
        }
        Font::BoldSymbol => {
            // Bold italic for default-italic letters (lowercase Latin & Greek),
            // bold upright for uppercase Latin, digits, and capital Greek.
            if ('a'..='z').contains(&c) || ('\u{03B1}'..='\u{03C9}').contains(&c) {
                map_latin(c, 2, &[])
            } else if ('A'..='Z').contains(&c)
                || ('\u{0391}'..='\u{03A1}').contains(&c)
                || ('\u{03A3}'..='\u{03A9}').contains(&c)
            {
                map_latin(c, 0, &BOLD_HOLES)
            } else {
                c
            }
        }
    };

    // Greek & special math characters for italic / bold variants
    let greek_offset = match font {
        Font::Italic | Font::SansSerifItalic => 0x1D34B_u32,
        Font::Bold => 0x1D311_u32,
        Font::BoldItalic | Font::BoldSymbol => 0x1D385_u32,
        _ => 0,
    };
    if greek_offset != 0 && ('\u{03B1}'..='\u{03C9}').contains(&c) {
        return char::from_u32(c as u32 + greek_offset).unwrap_or(c);
    }
    if greek_offset != 0
        && (('\u{0391}'..='\u{03A1}').contains(&c) || ('\u{03A3}'..='\u{03A9}').contains(&c))
    {
        // Uppercase Greek math block starts 0x1D6A8 (bold) / 0x1D6E2 (italic) / 0x1D71C (bold italic)
        let alpha = match greek_offset {
            0x1D311 => 0x1D6A8,
            0x1D385 => 0x1D71C,
            _ => 0x1D6E2,
        };
        return char::from_u32(alpha + (c as u32 - '\u{0391}' as u32)).unwrap_or(c);
    }

    // Digits
    let digit_base = match font {
        Font::Bold => Some(0x1D7CE),
        Font::DoubleStruck => Some(0x1D7D8),
        Font::SansSerif => Some(0x1D7E2),
        Font::BoldSansSerif => Some(0x1D7EC),
        Font::Monospace => Some(0x1D7F6),
        _ => None,
    };
    if let (Some(base), '0'..='9') = (digit_base, c) {
        return char::from_u32(base + (c as u32 - '0' as u32)).unwrap_or(c);
    }
    mapped
}

const BOLD_HOLES: &[(char, char)] = &[];
const ITALIC_HOLES: &[(char, char)] = &[('h', '\u{210E}')];
const SCRIPT_HOLES: &[(char, char)] = &[
    ('B', '\u{212C}'),
    ('E', '\u{2130}'),
    ('F', '\u{2131}'),
    ('H', '\u{210B}'),
    ('I', '\u{2110}'),
    ('L', '\u{2112}'),
    ('M', '\u{2133}'),
    ('R', '\u{211B}'),
    ('e', '\u{212F}'),
    ('g', '\u{210A}'),
    ('o', '\u{2134}'),
];
const FRAKTUR_HOLES: &[(char, char)] = &[
    ('C', '\u{212D}'),
    ('H', '\u{210C}'),
    ('I', '\u{2111}'),
    ('R', '\u{211C}'),
    ('Z', '\u{2128}'),
];
const DOUBLE_STRUCK_HOLES: &[(char, char)] = &[
    ('C', '\u{2102}'),
    ('H', '\u{210D}'),
    ('N', '\u{2115}'),
    ('P', '\u{2119}'),
    ('Q', '\u{211A}'),
    ('R', '\u{211D}'),
    ('Z', '\u{2124}'),
];

fn map_latin(c: char, group: u32, holes: &[(char, char)]) -> char {
    for &(from, to) in holes {
        if from == c {
            return to;
        }
    }
    let upper = 'A' as u32;
    let lower = 'a' as u32;
    let cu = c as u32;
    if ('A' as u32..='Z' as u32).contains(&cu) || (lower..=lower + 25).contains(&cu) {
        let offset = if cu < lower {
            cu - upper
        } else {
            26 + cu - lower
        };
        let base = 0x1D400 + group * 0x34;
        return char::from_u32(base + offset).unwrap_or(c);
    }
    c
}
