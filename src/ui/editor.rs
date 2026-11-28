//! A text edited in place, line by line, as a plain text editor does.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

use super::detail::Span;
use super::draw::{put, scrollbar, width};
use super::{Ctx, Key, Tone};

pub struct Editor {
    lines: Vec<String>,
    /// The cursor: line and character.
    row: usize,
    col: usize,
    /// The first line and character in view.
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
        self.left = self.left.clamp(self.col.saturating_sub(cols - 1), self.col);
        for (i, line) in self.lines.iter().enumerate().skip(self.top).take(rows) {
            let y = area.y + (i - self.top) as u16;
            let spans = match self.colour {
                Some(colour) => colour(line),
                None if line.trim_start().starts_with('#') => {
                    vec![(line.clone(), Tone::Muted, false)]
                }
                None => vec![(line.clone(), Tone::Normal, false)],
            };
            let (mut x, mut skip) = (area.x, self.left);
            for (text, tone, bold) in spans {
                let shown: String = text.chars().skip(skip).collect();
                skip = skip.saturating_sub(text.chars().count());
                let style = if bold { s.bold(tone) } else { s.tone(tone) };
                if x < area.right() && !shown.is_empty() {
                    x = put(buf, x, y, &shown, area.right() - x, style);
                }
            }
        }
        let before: String = self.lines[self.row]
            .chars()
            .skip(self.left)
            .take(self.col - self.left)
            .collect();
        let x = area.x + width(&before) as u16;
        if x < area.right() {
            let cursor = if s.accent == Color::Reset {
                Color::Gray
            } else {
                s.accent
            };
            buf[(x, area.y + (self.row - self.top) as u16)].set_bg(cursor);
        }
        scrollbar(buf, area, self.lines.len(), self.top, ctx);
    }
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

    #[test]
    fn pasted_lines_go_in_as_lines() {
        let mut e = Editor::new("ab\n");
        e.key(Key::Right);
        e.paste("1\r\n2");
        assert_eq!(e.text(), "a1\n2b\n");
    }
}
