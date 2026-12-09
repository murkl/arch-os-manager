//! A text edited in place, line by line, as a plain text editor does.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Modifier;

use super::detail::{Span, untab};
use super::draw::{put, scrollbar, width};
use super::{Ctx, Key, Tone};

pub struct Editor {
    lines: Vec<String>,
    /// The cursor: line and character.
    row: usize,
    col: usize,
    /// The first line and column in view.
    top: usize,
    left: usize,
    /// The lines in view, as last drawn.
    page: usize,
    changed: bool,
    /// Each line in pieces of their own tone, else a comment muted.
    colour: Option<fn(&str) -> Vec<Span>>,
}

impl Editor {
    pub fn new(text: &str) -> Editor {
        let text = text.strip_suffix('\n').unwrap_or(text);
        Editor {
            lines: text.split('\n').map(str::to_string).collect(),
            row: 0,
            col: 0,
            top: 0,
            left: 0,
            page: 1,
            changed: false,
            colour: None,
        }
    }

    pub fn coloured(mut self, colour: fn(&str) -> Vec<Span>) -> Editor {
        self.colour = Some(colour);
        self
    }

    /// The text, every line ended.
    pub fn text(&self) -> String {
        self.lines.iter().map(|l| format!("{l}\n")).collect()
    }

    pub fn changed(&self) -> bool {
        self.changed
    }

    fn len(&self, row: usize) -> usize {
        self.lines[row].chars().count()
    }

    /// The byte where the cursor stands in its line.
    fn at(&self) -> usize {
        let line = &self.lines[self.row];
        line.char_indices()
            .nth(self.col)
            .map_or(line.len(), |(i, _)| i)
    }

    fn insert(&mut self, text: &str) {
        let at = self.at();
        let rest = self.lines[self.row].split_off(at);
        let mut parts = text.split('\n');
        let first = parts.next().unwrap_or_default();
        self.lines[self.row].push_str(first);
        self.col += first.chars().count();
        for part in parts {
            self.row += 1;
            self.lines.insert(self.row, part.to_string());
            self.col = part.chars().count();
        }
        self.lines[self.row].push_str(&rest);
        self.changed = true;
    }

    fn move_to(&mut self, row: usize) {
        self.row = row.min(self.lines.len() - 1);
        self.col = self.col.min(self.len(self.row));
    }

    /// Whether the key was the editor's.
    pub fn key(&mut self, key: Key) -> bool {
        let page = self.page.max(1);
        match key {
            Key::Char(c) => self.insert(c.encode_utf8(&mut [0; 4])),
            Key::Enter => self.insert("\n"),
            Key::Backspace if self.col > 0 => {
                self.col -= 1;
                let at = self.at();
                self.lines[self.row].remove(at);
                self.changed = true;
            }
            Key::Backspace if self.row > 0 => {
                let line = self.lines.remove(self.row);
                self.row -= 1;
                self.col = self.len(self.row);
                self.lines[self.row].push_str(&line);
                self.changed = true;
            }
            Key::Delete if self.col < self.len(self.row) => {
                let at = self.at();
                self.lines[self.row].remove(at);
                self.changed = true;
            }
            Key::Delete if self.row + 1 < self.lines.len() => {
                let line = self.lines.remove(self.row + 1);
                self.lines[self.row].push_str(&line);
                self.changed = true;
            }
            Key::Left if self.col > 0 => self.col -= 1,
            Key::Left if self.row > 0 => {
                self.row -= 1;
                self.col = self.len(self.row);
            }
            Key::Right if self.col < self.len(self.row) => self.col += 1,
            Key::Right if self.row + 1 < self.lines.len() => {
                self.row += 1;
                self.col = 0;
            }
            Key::Up | Key::WheelUp => self.move_to(self.row.saturating_sub(1)),
            Key::Down | Key::WheelDown => self.move_to(self.row + 1),
            Key::PageUp => self.move_to(self.row.saturating_sub(page)),
            Key::PageDown => self.move_to(self.row + page),
            Key::Home => self.col = 0,
            Key::End => self.col = self.len(self.row),
            Key::Backspace | Key::Delete | Key::Left | Key::Right => {}
            _ => return false,
        }
        true
    }

    /// Pasted text goes in as typed, its line ends as Enter.
    pub fn paste(&mut self, text: &str) {
        self.insert(&text.replace("\r\n", "\n").replace('\r', "\n"));
    }

    /// The lines in view, a comment muted, the cursor in the accent. The view follows the cursor.
    pub fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        let s = &ctx.style;
        let (rows, cols) = (usize::from(area.height), usize::from(area.width));
        if rows == 0 || cols == 0 {
            return;
        }
        self.page = rows;
        self.top = self.top.clamp(self.row.saturating_sub(rows - 1), self.row);
        let before: String = self.lines[self.row].chars().take(self.col).collect();
        let mut cursor = 0;
        cells(&before, &mut cursor);
        self.left = self.left.clamp(cursor.saturating_sub(cols - 1), cursor);
        for (i, line) in self.lines.iter().enumerate().skip(self.top).take(rows) {
            let y = area.y + (i - self.top) as u16;
            let spans = match self.colour {
                Some(colour) => colour(line),
                None if line.trim_start().starts_with('#') => {
                    vec![(line.clone(), Tone::Muted, false)]
                }
                None => vec![(line.clone(), Tone::Normal, false)],
            };
            let (mut x, mut column) = (area.x, 0);
            for (text, tone, bold) in spans {
                let start = column;
                let shown = right_of(&cells(&text, &mut column), start, self.left);
                let style = if bold { s.bold(tone) } else { s.tone(tone) };
                if x < area.right() && !shown.is_empty() {
                    x = put(buf, x, y, &shown, area.right() - x, style);
                }
            }
        }
        // Reversed, so the character under it shows in any tone.
        let at = (
            area.x + (cursor - self.left) as u16,
            area.y + (self.row - self.top) as u16,
        );
        buf[at].set_style(s.tone(Tone::Accent).add_modifier(Modifier::REVERSED));
        scrollbar(buf, area, self.lines.len(), self.top, ctx);
    }
}

/// A text as the cells show it from `column`, which moves along: a tab to its stop, any other
/// control character as a mark, since a cell grid drops both.
fn cells(text: &str, column: &mut usize) -> String {
    untab(text, column)
        .chars()
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect()
}

/// What of a text starting in column `start` lies from column `left` on, half a wide character
/// as a blank.
fn right_of(text: &str, start: usize, left: usize) -> String {
    let mut out = String::new();
    let mut column = start;
    for c in text.chars() {
        let end = column + width(c.encode_utf8(&mut [0; 4]));
        if column >= left {
            out.push(c);
        } else {
            out.extend(std::iter::repeat_n(' ', end.saturating_sub(left)));
        }
        column = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str, keys: &[Key]) -> Editor {
        let mut e = Editor::new(text);
        for k in keys {
            e.key(*k);
        }
        e
    }

    #[test]
    fn the_text_comes_back_as_it_was_read() {
        for text in ["a\nb\n", "a\n\nb\n", "\n", ""] {
            let e = Editor::new(text);
            assert_eq!(e.text(), if text.is_empty() { "\n" } else { text });
            assert!(!e.changed());
        }
    }

    #[test]
    fn enter_splits_a_line_and_backspace_joins_it_again() {
        let e = typed("ab\n", &[Key::Right, Key::Enter]);
        assert_eq!(e.text(), "a\nb\n");
        assert!(e.changed());
        let e = typed("ab\n", &[Key::Right, Key::Enter, Key::Backspace]);
        assert_eq!(e.text(), "ab\n");
        let e = typed("a\nb\n", &[Key::End, Key::Delete]);
        assert_eq!(e.text(), "ab\n");
    }

    #[test]
    fn typing_goes_in_where_the_cursor_stands_also_after_a_wide_character() {
        let e = typed(
            "äb\n",
            &[Key::Right, Key::Char('x'), Key::End, Key::Char('#')],
        );
        assert_eq!(e.text(), "äxb#\n");
        let e = typed("äb\n", &[Key::Right, Key::Backspace]);
        assert_eq!(e.text(), "b\n");
    }

    #[test]
    fn the_cursor_keeps_inside_the_text() {
        let e = typed(
            "long line\nab\n",
            &[Key::End, Key::Down, Key::Down, Key::Right, Key::Char('!')],
        );
        assert_eq!(e.text(), "long line\nab!\n");
        let e = typed("a\n", &[Key::Left, Key::Up, Key::Backspace]);
        assert_eq!(e.text(), "a\n");
        assert!(!e.changed(), "nothing to delete is no change");
    }

    /// The line an editor draws at 12 columns, and the column its cursor stands in.
    fn drawn(e: &mut Editor) -> (String, Option<u16>) {
        let (app, _) = crate::ui::app::tests::app();
        let area = Rect::new(0, 0, 12, 1);
        let mut buf = Buffer::empty(area);
        e.draw(area, &mut buf, &app.ctx);
        let line = (0..12).map(|x| buf[(x, 0)].symbol()).collect();
        let reversed = ratatui::style::Modifier::REVERSED;
        let cursor = (0..12).find(|&x| buf[(x, 0)].modifier.contains(reversed));
        (line, cursor)
    }

    #[test]
    fn a_tab_shows_to_its_stop_and_the_cursor_stands_on_its_character() {
        let mut e = typed("\tcd x\n", &[Key::Right, Key::Right]);
        assert_eq!(drawn(&mut e), ("        cd x".into(), Some(9)));
        let mut e = typed("a\tb\n", &[Key::End]);
        assert_eq!(drawn(&mut e), ("a       b   ".into(), Some(9)));
    }

    #[test]
    fn a_long_line_scrolls_by_columns_and_half_a_wide_character_is_a_blank() {
        let mut e = typed("\tabcdefgh\n", &[Key::End]);
        assert_eq!(drawn(&mut e), ("   abcdefgh ".into(), Some(11)));
        let mut e = typed("日本語日本語xy\n", &[Key::End]);
        assert_eq!(drawn(&mut e), (" 語 日 本 語 xy ".into(), Some(11)));
    }

    #[test]
    fn a_control_character_shows_and_takes_its_cell() {
        let mut e = typed("a\u{1b}b\n", &[Key::End]);
        assert_eq!(drawn(&mut e), ("a\u{fffd}b         ".into(), Some(3)));
    }

    #[test]
    fn pasted_lines_go_in_as_lines() {
        let mut e = Editor::new("ab\n");
        e.key(Key::Right);
        e.paste("1\r\n2");
        assert_eq!(e.text(), "a1\n2b\n");
    }
}
