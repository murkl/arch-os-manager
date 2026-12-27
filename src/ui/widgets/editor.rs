//! A text edited in place, line by line, as a plain text editor does.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Modifier;

use crate::ui::draw::{put, scrollbar, width};
use crate::ui::signs::{Span, signs, visible};
use crate::ui::{Ctx, Key, Tone};

/// The lines of a text in pieces of their own tone.
type Colour = fn(&str) -> Vec<Vec<Span>>;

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
    /// None mutes the comments only.
    colour: Option<Colour>,
    /// The lines as `colour` gives them, until the text changes.
    coloured: Option<Vec<Vec<Span>>>,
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
            coloured: None,
        }
    }

    pub fn coloured(mut self, colour: Colour) -> Editor {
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

    /// What every change of the text brings along.
    fn edited(&mut self) {
        self.changed = true;
        self.coloured = None;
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
        self.edited();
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
                self.edited();
            }
            Key::Backspace if self.row > 0 => {
                let line = self.lines.remove(self.row);
                self.row -= 1;
                self.col = self.len(self.row);
                self.lines[self.row].push_str(&line);
                self.edited();
            }
            Key::Delete if self.col < self.len(self.row) => {
                let at = self.at();
                self.lines[self.row].remove(at);
                self.edited();
            }
            Key::Delete if self.row + 1 < self.lines.len() => {
                let line = self.lines.remove(self.row + 1);
                self.lines[self.row].push_str(&line);
                self.edited();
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
        if let Some(top) = ctx.dragged(area) {
            self.top = top;
            self.move_to(self.row.clamp(top, top + rows - 1));
        }
        self.top = self.top.clamp(self.row.saturating_sub(rows - 1), self.row);
        let signs = signs(&self.lines[self.row], s.glyphs);
        let cursor: usize = signs.iter().take(self.col).map(|sign| sign.cells).sum();
        self.left = self.left.clamp(cursor.saturating_sub(cols - 1), cursor);
        if self.coloured.is_none() {
            self.coloured = self.colour.map(|colour| colour(&self.text()));
        }
        for (i, line) in self.lines.iter().enumerate().skip(self.top).take(rows) {
            let y = area.y + (i - self.top) as u16;
            let spans = match &self.coloured {
                Some(lines) => lines[i].clone(),
                None if line.trim_start().starts_with('#') => {
                    vec![(line.clone(), Tone::Muted, false)]
                }
                None => vec![(line.clone(), Tone::Normal, false)],
            };
            let (mut x, mut column) = (area.x, 0);
            for (text, tone, bold) in visible(&spans, s.glyphs) {
                let shown = right_of(&text, &mut column, self.left);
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

/// What of a text starting in `column`, which moves along, lies from column `left` on, half a wide
/// character as a blank.
fn right_of(text: &str, column: &mut usize, left: usize) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let end = *column + width(c.encode_utf8(&mut [0; 4]));
        if *column >= left {
            out.push(c);
        } else {
            out.extend(std::iter::repeat_n(' ', end.saturating_sub(left)));
        }
        *column = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::highlight;

    enum Edit {
        Key(Key),
        Paste(&'static str),
    }

    fn edit(editor: &mut Editor, edits: &[Edit]) {
        for edit in edits {
            match edit {
                Edit::Key(key) => assert!(editor.key(*key)),
                Edit::Paste(text) => editor.paste(text),
            }
        }
    }

    fn drawn(editor: &mut Editor, ctx: &Ctx) -> Buffer {
        let area = Rect::new(0, 0, 20, 4);
        let mut buf = Buffer::empty(area);
        editor.draw(area, &mut buf, ctx);
        buf
    }

    /// Every way to change the text, each turning code into a comment or a text, or back.
    #[test]
    fn an_edit_shows_its_colours_at_once() {
        let ctx = Ctx::detached();
        let new = || Editor::new("a=1 # x\necho 'd'\n").coloured(highlight::bash);
        let edits = [
            Edit::Key(Key::Char('#')),
            Edit::Key(Key::Enter),
            Edit::Key(Key::Backspace),
            Edit::Key(Key::Backspace),
            Edit::Key(Key::Delete),
            Edit::Paste("'b\r\nc"),
            Edit::Key(Key::End),
            Edit::Key(Key::Delete),
        ];
        let mut kept = new();
        drawn(&mut kept, &ctx);
        for n in 0..edits.len() {
            edit(&mut kept, &edits[n..=n]);
            let mut undrawn = new();
            edit(&mut undrawn, &edits[..=n]);
            assert_eq!(
                drawn(&mut kept, &ctx),
                drawn(&mut undrawn, &ctx),
                "edit {n}"
            );
        }
        assert_eq!(kept.text(), "'b\nc=1 # xecho 'd'\n");
    }

    #[test]
    fn a_move_keeps_the_colours() {
        let ctx = Ctx::detached();
        let mut editor = Editor::new("a\nb\n").coloured(highlight::bash);
        drawn(&mut editor, &ctx);
        // Only lines that are not coloured anew carry the mark.
        editor.coloured = Some(vec![vec![("kept".into(), Tone::Normal, false)]; 2]);
        edit(&mut editor, &[Edit::Key(Key::Down), Edit::Key(Key::End)]);
        let shown = drawn(&mut editor, &ctx);
        let text: String = shown.content().iter().map(|cell| cell.symbol()).collect();
        assert!(text.contains("kept"), "{text}");
    }
}
