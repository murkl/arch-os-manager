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
