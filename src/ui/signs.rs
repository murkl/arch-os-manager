//! A line in pieces of their own tone, with nothing in it unseen: a character that hides or passes
//! for another shows as its code point, so a build script reads as Bash reads it.

use std::sync::LazyLock;

use ratatui::style::Style as Cell;
use ttf_parser::Face;

use super::Tone;
use super::draw::width;
use super::raster::REGULAR;
use super::style::{Glyphs, UNICODE};

pub type Span = (String, Tone, bool);

/// Adds a piece, to the last one where both look the same.
pub fn push(out: &mut Vec<Span>, text: &str, tone: Tone, bold: bool) {
    if text.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(last) if last.1 == tone && last.2 == bold => last.0.push_str(text),
        _ => out.push((text.to_string(), tone, bold)),
    }
}

/// A line of a file with nothing in it unseen, as `signs` says.
pub fn visible(line: &[Span], glyphs: &Glyphs) -> Vec<Span> {
    let text: String = line.iter().map(|(text, ..)| text.as_str()).collect();
    let mut signs = signs(&text, glyphs).into_iter();
    let mut out = Vec::new();
    for (piece, tone, bold) in line {
        for sign in signs.by_ref().take(piece.chars().count()) {
            let (tone, bold) = sign.mark.unwrap_or((*tone, *bold));
            push(&mut out, &sign.text, tone, bold);
        }
    }
    out
}

/// What stands for a character of a line.
pub struct Sign {
    text: String,
    pub cells: usize,
    /// The tone where it is not the character itself.
    mark: Option<(Tone, bool)>,
}

/// The signs of a line, one for each character: a tab and a blank at the end as their marks, a
/// hidden character and one that passes for another as its code point.
pub fn signs(text: &str, glyphs: &Glyphs) -> Vec<Sign> {
    let end = text.trim_end_matches(' ').len();
    let twins = twins(text);
    let mut column = 0;
    let sign = |(at, c): (usize, char)| {
        let warn = Some((Tone::Warn, true));
        let (text, cells, mark) = if c == '\t' {
            let cells = 8 - column % 8;
            let tab = format!("{:<cells$}", glyphs.tab);
            (tab, cells, Some((Tone::Muted, false)))
        } else if c == ' ' && at >= end {
            (glyphs.blank.to_string(), 1, warn)
        } else if twins.binary_search(&at).is_ok() || hidden(c) {
            let mark = format!("<U+{:04X}>", c as u32);
            let cells = mark.len();
            (mark, cells, warn)
        } else {
            let text = c.to_string();
            let cells = width(&text);
            (text, cells, None)
        };
        column += cells;
        Sign { text, cells, mark }
    };
    text.char_indices().map(sign).collect()
}

/// Greek and Cyrillic letters the window's font draws as it draws a Latin one.
const TWINS: &str = "\
    \u{37f}\u{391}\u{392}\u{395}\u{396}\u{397}\u{399}\u{39a}\u{39c}\u{39d}\
    \u{39f}\u{3a1}\u{3a4}\u{3a5}\u{3a7}\u{3bf}\u{3f2}\u{3f3}\u{3f9}\u{3fa}\
    \u{405}\u{406}\u{408}\u{410}\u{412}\u{415}\u{41c}\u{41d}\u{41e}\u{420}\
    \u{421}\u{422}\u{425}\u{430}\u{435}\u{43e}\u{440}\u{441}\u{443}\u{445}\
    \u{455}\u{456}\u{458}\u{4ae}\u{4c0}\u{4cf}\u{501}\u{50c}\u{51a}\u{51b}\
    \u{51c}\u{51d}\
";

/// Where a line has a Greek or Cyrillic letter in a word that reads as Latin, as it has Latin
/// letters or only ones of `TWINS`, in order.
fn twins(text: &str) -> Vec<usize> {
    let twin = |c: char| TWINS.contains(c);
    let foreign = |c: char| matches!(c, '\u{370}'..='\u{52f}' | '\u{1c80}'..='\u{1c8f}' | '\u{1f00}'..='\u{1fff}' | '\u{a640}'..='\u{a69f}');
    let latin = |word: &&str| {
        let mut letters = word.chars().filter(|c| c.is_alphabetic());
        word.contains(|c: char| c.is_ascii_alphabetic()) || letters.all(twin)
    };
    let start = |word: &str| word.as_ptr() as usize - text.as_ptr() as usize;
    text.split(|c: char| !c.is_alphanumeric())
        .filter(latin)
        .flat_map(|word| {
            word.match_indices(foreign)
                .map(move |(at, _)| start(word) + at)
        })
        .collect()
}

/// Whether a character shows nothing, has no sign in the window's font, looks like another that
/// Bash reads, is a mark itself, or shares a cell with its neighbour, as the window draws only the
/// first character of a cell.
fn hidden(c: char) -> bool {
    if c.is_ascii() {
        return c.is_control();
    }
    static FONT: LazyLock<Face> = LazyLock::new(|| Face::parse(REGULAR, 0).expect("embedded font"));
    let private = matches!(c, '\u{e000}'..='\u{f8ff}');
    // To the eye a `;`, a backtick, a `/` three times, a `K`, a `-`, a `:` and a `\`.
    let twin = matches!(
        c,
        '\u{37e}'
            | '\u{1fef}'
            | '\u{2044}'
            | '\u{2215}'
            | '\u{2571}'
            | '\u{212a}'
            | '\u{2212}'
            | '\u{2236}'
            | '\u{2572}'
    );
    if private || twin || FONT.glyph_index(c).is_none() {
        return true;
    }
    let mut utf8 = [0; 4];
    let sign = &*c.encode_utf8(&mut utf8);
    let mark = [UNICODE.blank, UNICODE.tab].contains(&sign);
    let between = ratatui::text::Span::raw(format!("a{sign}{sign}a"));
    let shares = between.styled_graphemes(Cell::default()).count() < 4;
    mark || shares || c.is_whitespace() || width(sign) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(line: &[Span]) -> String {
        let shown = visible(line, &UNICODE);
        shown.iter().map(|(text, ..)| text.as_str()).collect()
    }

    #[test]
    fn a_letter_that_passes_for_a_latin_one_is_marked() {
        for (text, marked) in [
            ("git.example.\u{43e}rg", "git.example.<U+043E>rg"),
            ("\u{441}\u{440} a b", "<U+0441><U+0440> a b"),
            ("x\u{410}1", "x<U+0410>1"),
            ("de\u{3bd}.org \u{43a}url", "de<U+03BD>.org <U+043A>url"),
            ("\u{212a}DE", "<U+212A>DE"),
            (
                "a.org\u{2571}b\u{2044}c\u{2215}d",
                "a.org<U+2571>b<U+2044>c<U+2215>d",
            ),
            ("\u{2212}x https\u{2236}//", "<U+2212>x https<U+2236>//"),
            // Words in Cyrillic and Greek.
            (
                "\u{43f}\u{43e}\u{438}\u{441}\u{43a} foo",
                "\u{43f}\u{43e}\u{438}\u{441}\u{43a} foo",
            ),
            (
                "\u{3bb}\u{3cc}\u{3b3}\u{3bf}",
                "\u{3bb}\u{3cc}\u{3b3}\u{3bf}",
            ),
        ] {
            let line = [(text.to_string(), Tone::Normal, false)];
            assert_eq!(shown(&line), marked);
        }
    }

    /// What a glyph is drawn from.
    #[derive(Default, PartialEq)]
    struct Outline(Vec<[f32; 6]>);

    impl ttf_parser::OutlineBuilder for Outline {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.push([x, y, 0.0, 0.0, 0.0, 0.0]);
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.push([x, y, 1.0, 0.0, 0.0, 0.0]);
        }
        fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
            self.0.push([x, y, a, b, 2.0, 0.0]);
        }
        fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
            self.0.push([x, y, a, b, c, d]);
        }
        fn close(&mut self) {}
    }

    #[test]
    fn the_twins_are_those_of_the_font() {
        let font = Face::parse(REGULAR, 0).unwrap();
        let outline = |c: char| {
            let mut outline = Outline::default();
            font.outline_glyph(font.glyph_index(c)?, &mut outline)?;
            Some(outline)
        };
        let ascii: Vec<_> = ('!'..='~').filter_map(outline).collect();
        let same = |c: &char| outline(*c).is_some_and(|o| ascii.contains(&o));
        let twins: String = ('\u{80}'..='\u{ffff}').filter(same).collect();
        assert_eq!(twins, TWINS);
    }

    #[test]
    fn a_tab_behind_a_mark_ends_at_its_stop() {
        let line = [("\u{e0020}\tx".to_string(), Tone::Normal, false)];
        assert_eq!(shown(&line), "<U+E0020>\u{2192}      x");
    }
}
