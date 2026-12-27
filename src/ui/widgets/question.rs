//! A question of a run and its answer, chosen or typed.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style as Cell;

use super::input::Input;
use super::list::{List, NoYes, Picked, Row};
use crate::i18n::t;
use crate::run::Prompt;
use crate::ui::draw::{CARD, card, cut, put, wrap};
use crate::ui::{Ctx, Does, Key, Tone, icon};

#[derive(Default)]
pub struct Question {
    prompt: Option<Prompt>,
    choices: List<String>,
    /// The answer to a yes or no question, from the program's default.
    yes_no: NoYes,
    input: Input,
    /// ⏎ came at the password prompt with nothing typed.
    empty: bool,
}

/// How the run shows its question.
pub struct Shows<'a> {
    /// The answer is for no eye.
    pub hides: bool,
    /// sudo refused the last password.
    pub rejected: bool,
    /// What the password is for, where the run tells.
    pub about: Option<&'a str>,
}

impl Question {
    /// Takes the question that is open, and starts its answer where it is a new one.
    pub fn set(&mut self, prompt: Option<Prompt>) {
        if prompt != self.prompt {
            self.input.clear();
            // The first letter may come before a draw, and is guarded all the same.
            self.input.masked = prompt == Some(Prompt::Password);
            self.empty = false;
            if let Some(Prompt::YesNo { yes, .. }) = prompt {
                self.yes_no = NoYes::on(yes);
            }
            self.prompt = prompt;
        }
        let Some(Prompt::Choice {
            options, default, ..
        }) = &self.prompt
        else {
            self.choices = List::default();
            return;
        };
        let row = |(n, label): &(String, String)| Row::new(n.clone(), label.clone());
        let rows: Vec<Row<String>> = options.iter().map(row).collect();
        if self.choices.rows() != rows.as_slice() {
            self.choices = List::new(rows);
            self.choices.focus(default);
        }
    }

    /// Opens the answer, once the key gives it.
    pub fn key(&mut self, key: Key) -> Picked<String> {
        let picked = match &self.prompt {
            None => Picked::Ignored,
            Some(prompt @ (Prompt::Password | Prompt::Text { .. })) => {
                if key != Key::Enter {
                    if !self.input.key(key) {
                        return Picked::Ignored;
                    }
                    self.empty = false;
                    return Picked::Used;
                }
                if *prompt == Prompt::Password && self.input.text.is_empty() {
                    self.empty = true;
                    return Picked::Used;
                }
                Picked::Open(self.input.take())
            }
            Some(Prompt::YesNo { .. }) => match self.yes_no.key(key) {
                Picked::Open(yes) => Picked::Open(if yes { "y" } else { "n" }.to_string()),
                Picked::Used => Picked::Used,
                Picked::Ignored => Picked::Ignored,
            },
            Some(Prompt::Choice { .. }) => self.choices.key(key),
        };
        if let Picked::Open(_) = picked {
            // The same rows may ask anew, from their own default.
            self.choices = List::default();
        }
        picked
    }

    pub fn hints(&self) -> Vec<(&'static str, Does)> {
        let choose = match self.prompt {
            None => return Vec::new(),
            Some(Prompt::Password | Prompt::Text { .. }) => None,
            Some(Prompt::YesNo { .. }) => Some(("←→", Does::Choose)),
            Some(Prompt::Choice { .. }) => Some(("↑↓", Does::Choose)),
        };
        choose.into_iter().chain([("⏎", Does::Answer)]).collect()
    }

    pub fn draw(&mut self, area: Rect, buf: &mut Buffer, shows: Shows, ctx: &Ctx) {
        let Some(prompt) = &self.prompt else {
            return;
        };
        self.input.masked = *prompt == Prompt::Password || shows.hides;
        self.input.placeholder = prompt.placeholder().to_string();
        if *prompt == Prompt::Password {
            let note = note(self.empty, shows.rejected);
            password_card(area, buf, Some(&self.input), note, shows.about, ctx);
            return;
        }
        let s = ctx.style;
        let w = area.width.min(CARD);
        let question = wrap(&prompt.friendly(), w.saturating_sub(6) as usize);
        let answers = match prompt {
            Prompt::Choice { .. } => self.choices.rows().len() as u16,
            _ => 1,
        };
        let inner = card(area, buf, question.len() as u16 + answers + 5, ctx);
        // Short of room the question keeps a line for the answers, which scroll.
        let room = inner.height.saturating_sub(3);
        let asked = (question.len() as u16).min(room.saturating_sub(answers.min(room / 2).max(1)));
        let mut y = inner.y + 1;
        for line in question.iter().take(asked as usize) {
            put(buf, inner.x, y, line, inner.width, s.bold(Tone::Normal));
            y += 1;
        }
        y += 1;
        match prompt {
            Prompt::YesNo { .. } => self.yes_no.draw(buf, inner.x, y, ctx),
            Prompt::Choice { .. } => {
                self.choices.draw(
                    Rect::new(
                        inner.x + 2,
                        y,
                        inner.width.saturating_sub(2),
                        answers.min(inner.bottom().saturating_sub(y)),
                    ),
                    buf,
                    ctx,
                );
            }
            Prompt::Password | Prompt::Text { .. } => {
                self.input.draw(buf, inner.x, y, inner.width, ctx);
            }
        }
    }
}

/// Why the typed password was not taken.
pub fn note(empty: bool, rejected: bool) -> Option<&'static str> {
    if empty {
        Some(t("Password required."))
    } else if rejected {
        Some(t("Wrong password."))
    } else {
        None
    }
}

/// The password in a card, the same before a run and within one, with what it is for where that
/// is told. Without a box it is checked.
pub fn password_card(
    area: Rect,
    buf: &mut Buffer,
    input: Option<&Input>,
    note: Option<&str>,
    about: Option<&str>,
    ctx: &Ctx,
) {
    let s = ctx.style;
    let heading = Prompt::Password.friendly();
    let text = about.unwrap_or_else(|| t("Enter the sudo password."));
    let indent = if s.glyphs.icons { 3 } else { 0 };
    let w = area.width.min(CARD);
    let room = w.saturating_sub(6 + indent) as usize;
    let lines: Vec<(String, Cell)> = wrap(&heading, room)
        .into_iter()
        .map(|l| (l, s.bold(Tone::Normal)))
        .chain(
            wrap(text, room)
                .into_iter()
                .map(|l| (l, s.tone(Tone::Muted))),
        )
        .collect();
    let inner = card(area, buf, lines.len() as u16 + 6, ctx);
    let (x, end) = (inner.x + indent, inner.bottom());
    let room = inner.width.saturating_sub(indent);
    if indent > 0 {
        put(
            buf,
            inner.x,
            inner.y + 1,
            icon::LOCK,
            1,
            s.tone(Tone::Accent),
        );
    }
    let mut y = inner.y + 1;
    for (line, style) in &lines {
        if y < end {
            put(buf, x, y, line, room, *style);
        }
        y += 1;
    }
    y += 1;
    if y >= end {
        return;
    }
    match input {
        Some(input) => input.draw(buf, x, y, room, ctx),
        None => {
            let after = put(buf, x, y, s.spinner(), 2, s.tone(Tone::Accent));
            put(
                buf,
                after + 1,
                y,
                t("Checking"),
                room.saturating_sub(3),
                s.tone(Tone::Muted),
            );
        }
    }
    if let Some(note) = note.filter(|_| y + 1 < end) {
        let note = cut(note, room as usize, s.glyphs.ellipsis);
        put(buf, x, y + 1, &note, room, s.tone(Tone::Error));
    }
}
