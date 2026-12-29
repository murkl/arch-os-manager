//! A one-line text box.

use ratatui::buffer::Buffer;

use crate::run::sudo;
use crate::ui::draw::{put, width};
use crate::ui::{Ctx, Key, Tone};

/// Its text is overwritten when it goes, as it may be a password.
#[derive(Default)]
pub struct Input {
    pub text: String,
    pub masked: bool,
    pub placeholder: String,
    /// Letters after the cursor, so a text set from outside leaves it at the end.
    after: usize,
}

impl Drop for Input {
    fn drop(&mut self) {
        self.clear();
    }
}

impl Input {
    pub fn new(placeholder: &str) -> Input {
        Input {
            text: String::new(),
            masked: false,
            placeholder: placeholder.to_string(),
            after: 0,
        }
    }

    pub fn masked(placeholder: &str) -> Input {
        let mut input = Input::new(placeholder);
        input.masked = true;
        input
    }

    /// Takes a key that edits the text or moves the cursor. Returns whether it did.
    pub fn key(&mut self, key: Key) -> bool {
        let len = self.text.chars().count();
        self.after = self.after.min(len);
        let at = len - self.after;
        match key {
            Key::Char(c) if !c.is_control() => {
                if self.masked {
                    sudo::guard();
                    if self.text.is_empty() {
                        // Grown later, the text would leave copies of itself behind.
                        self.text.reserve(1024);
                    }
                }
                let byte = self.byte(at);
                self.text.insert(byte, c);
            }
            Key::Backspace if at > 0 => self.remove(at - 1, at),
            Key::Delete if self.after > 0 => {
                self.remove(at, at + 1);
                self.after -= 1;
            }
            Key::Backspace | Key::Delete => {}
            Key::Left => self.after = (self.after + 1).min(len),
            Key::Right => self.after = self.after.saturating_sub(1),
            Key::Home => self.after = len,
            Key::End => self.after = 0,
            Key::CtrlLeft => self.after = len - self.word_start(at),
            Key::CtrlRight => self.after = len - self.word_end(at),
            Key::CtrlBackspace | Key::Ctrl('w') => self.remove(self.word_start(at), at),
            Key::Ctrl('u') => self.remove(0, at),
            _ => return false,
        }
        true
    }

    pub fn take(&mut self) -> String {
        self.after = 0;
        std::mem::take(&mut self.text)
    }

    pub fn clear(&mut self) {
        sudo::wipe(self.take());
    }

    /// The byte where letter `at` begins.
    fn byte(&self, at: usize) -> usize {
        self.text
            .char_indices()
            .nth(at)
            .map_or(self.text.len(), |(i, _)| i)
    }

    fn remove(&mut self, from: usize, to: usize) {
        let range = self.byte(from)..self.byte(to);
        self.text.replace_range(range, "");
    }

    /// Where the word left of `at` begins, past the spaces before it. A hidden text is one word,
    /// so its spaces stay hidden.
    fn word_start(&self, at: usize) -> usize {
        if self.masked {
            return 0;
        }
        let letters: Vec<char> = self.text.chars().take(at).collect();
        let words = letters.iter().rposition(|c| *c != ' ').map_or(0, |i| i + 1);
        letters[..words]
            .iter()
            .rposition(|c| *c == ' ')
            .map_or(0, |i| i + 1)
    }

    /// Where the word right of `at` ends, past the spaces before it.
    fn word_end(&self, at: usize) -> usize {
        let len = self.text.chars().count();
        if self.masked {
            return len;
        }
        let rest: Vec<char> = self.text.chars().skip(at).collect();
        let word = rest.iter().position(|c| *c != ' ').unwrap_or(rest.len());
        at + rest[word..]
            .iter()
            .position(|c| *c == ' ')
            .map_or(rest.len(), |i| word + i)
    }

    pub fn draw(&self, buf: &mut Buffer, x: u16, y: u16, w: u16, ctx: &Ctx) {
        debug_assert!(
            !self.placeholder.is_empty(),
            "every box names what it takes"
        );
        let s = &ctx.style;
        let prompt = format!("{} ", s.glyphs.path);
        let after = put(buf, x, y, &prompt, w, s.bold(Tone::Accent));
        // One cell stays free for the cursor, which stands where the next letter goes.
        let room = w.saturating_sub(after - x + 1) as usize;
        if self.text.is_empty() {
            put(
                buf,
                after,
                y,
                &self.placeholder,
                room as u16,
                s.tone(Tone::Muted),
            );
            ctx.cursor.set(Some((after, y)));
            return;
        }
        let letters: Vec<String> = match self.masked {
            true => self
                .text
                .chars()
                .map(|_| s.glyphs.mask.to_string())
                .collect(),
            false => self.text.chars().map(String::from).collect(),
        };
        let widths: Vec<usize> = letters.iter().map(|l| width(l)).collect();
        let len = letters.len();
        let at = len - self.after.min(len);
        let (shown, column) = window(&letters, &widths, at, room, s.glyphs.ellipsis);
        put(buf, after, y, &shown, room as u16, s.tone(Tone::Normal));
        if column <= room {
            ctx.cursor.set(Some((after + column as u16, y)));
        }
    }
}

/// The letters that fit `room`, the one under the cursor at `at` always among them, a cut marked
/// at its side. Returns them with the column of the cursor.
fn window(
    letters: &[String],
    widths: &[usize],
    at: usize,
    room: usize,
    mark: &str,
) -> (String, usize) {
    let len = letters.len();
    let sum = |from: usize, to: usize| widths[from..to].iter().sum::<usize>();
    let cells = width(mark);
    let front = |start: usize| if start > 0 { cells } else { 0 };
    // From `start` the rest fits whole, or up to the letter under the cursor with room for the
    // mark behind it.
    let fits = |start: usize| {
        front(start) + sum(start, len) <= room
            || at < len && front(start) + sum(start, at + 1) + cells <= room
    };
    let start = (0..at).find(|s| fits(*s)).unwrap_or(at);
    let mut shown = String::new();
    let mut used = front(start);
    if used > 0 {
        shown.push_str(mark);
    }
    let column = used + sum(start, at);
    let mut end = start;
    while end < len && used + widths[end] <= room {
        shown.push_str(&letters[end]);
        used += widths[end];
        end += 1;
    }
    if end < len {
        while used + cells > room && end > at + 1 {
            end -= 1;
            used -= widths[end];
            shown.truncate(shown.len() - letters[end].len());
        }
        shown.push_str(mark);
    }
    (shown, column)
}
