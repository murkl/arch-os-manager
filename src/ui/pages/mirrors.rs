//! The mirror list: how old, which servers, ranking it anew with reflector, and editing it.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::run::{Job, start};
use crate::data::{ago, date};
use crate::i18n::t;
use crate::script::{Failure, op, query};
use crate::ui::detail::{Act, Block, Detail, loaded};
use crate::ui::draw::{card, cut, put};
use crate::ui::editor::Editor;
use crate::ui::fetch::Task;
use crate::ui::icon;
use crate::ui::list::{Lead, NoYes, Picked};
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Nav, Page, Tone};

pub struct MirrorsPage {
    detail: Detail,
}

impl MirrorsPage {
    pub fn new() -> MirrorsPage {
        MirrorsPage {
            detail: Detail::default(),
        }
    }
}

impl Page for MirrorsPage {
    fn title(&self) -> String {
        t("Mirrors").into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        let Some(m) = loaded(&ctx.shared.mirrors, area, buf, ctx).cloned() else {
            return;
        };
        let mut body = Vec::new();
        if let Some(changed) = m.changed {
            body.push(Block::Field(
                t("Ranked").into(),
                format!("{}  ({})", date(changed), ago(changed)),
                Tone::Normal,
            ));
        }
        let weekly = if m.timer {
            (t("weekly"), Tone::Ok)
        } else {
            (t("manual only"), Tone::Muted)
        };
        body.push(Block::Field(t("Ranking").into(), weekly.0.into(), weekly.1));
        body.push(Block::Blank);
        for server in &m.servers {
            body.push(Block::Row(
                Lead::Icon(icon::MIRRORS, Tone::Muted),
                vec![(server.clone(), Tone::Normal)],
                Vec::new(),
            ));
        }
        let missing = (!ctx.available(op::MIRRORS_RANK)).then(|| t("needs reflector").to_string());
        let acts = vec![
            Act::new(t("Refresh now"), |ctx: &mut Ctx| {
                Flow::Push(start(
                    Job::new(op::MIRRORS_RANK, Vec::new()).named(t("Refresh")),
                    ctx,
                ))
            })
            .icon(icon::MIRRORS)
            .unless(missing),
            Act::new(t("Edit list"), |_: &mut Ctx| {
                Flow::Push(Box::new(EditPage::new()))
            })
            .icon(icon::EDIT),
        ];
        self.detail.set(body, acts);
        self.detail.draw(area, buf, ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        self.detail.hints()
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        self.detail.key(key, ctx)
    }

    fn animating(&self, ctx: &Ctx) -> bool {
        matches!(ctx.shared.mirrors, Loaded::Loading)
    }
}

/// The list as text, saved by a run of its own.
pub struct EditPage {
    /// Started at the first drawing, so its end reaches this page.
    read: Option<Task<Result<String, Failure>>>,
    editor: Loaded<Editor>,
    /// The question whether to leave the changes, while it is asked.
    discard: Option<NoYes>,
}

impl EditPage {
    pub fn new() -> EditPage {
        EditPage {
            read: None,
            editor: Loaded::Loading,
            discard: None,
        }
    }
}

impl Page for EditPage {
    fn title(&self) -> String {
        t("Edit list").into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        if self.read.is_none() {
            self.read = Some(Task::start(ctx, || query(op::MIRRORS_READ, &[])));
        }
        if loaded(&self.editor, area, buf, ctx).is_none() {
            return;
        }
        if let Loaded::Ready(editor) = &mut self.editor {
            editor.draw(area, buf, ctx);
        }
        if let Some(answer) = self.discard {
            let s = ctx.style;
            let inner = card(area, buf, 8, ctx);
            let line = |text| cut(text, inner.width as usize, s.glyphs.ellipsis);
            let bold = s.bold(Tone::Normal);
            put(
                buf,
                inner.x,
                inner.y + 1,
                &line(t("Discard changes?")),
                inner.width,
                bold,
            );
            let muted = s.tone(Tone::Muted);
            let stays = line(t("The list stays as it was."));
            put(buf, inner.x, inner.y + 2, &stays, inner.width, muted);
            answer.draw(buf, inner.x, inner.y + 4, ctx);
        }
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        if self.discard.is_some() {
            return vec![
                ("←→", Does::Choose),
                ("⏎", Does::Answer),
                ("esc", Does::Close),
            ];
        }
        match &self.editor {
            Loaded::Ready(editor) if editor.changed() => {
                vec![("ctrl+s", Does::Save), ("esc", Does::Back)]
            }
            _ => vec![("esc", Does::Back)],
        }
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        if let Some(answer) = self.discard.as_mut() {
            // Asked once: a quit that comes again is meant.
            if key == Key::Ctrl('c') {
                return Flow::Ignored;
            }
            match answer.key(key) {
                Picked::Open(true) => return Flow::Pop,
                Picked::Open(false) => self.discard = None,
                Picked::Ignored if key.nav(false) == Some(Nav::Back) => self.discard = None,
                _ => {}
            }
            return Flow::Stay;
        }
        let Loaded::Ready(editor) = &mut self.editor else {
            return Flow::Ignored;
        };
        match key {
            // Asked for a quit as well, as closing the window sends it.
            Key::Esc | Key::Ctrl('c') if editor.changed() => {
                self.discard = Some(NoYes::default());
                Flow::Stay
            }
            Key::Ctrl('s') if editor.changed() => Flow::Push(start(
                Job::new(op::MIRRORS_SAVE, vec![editor.text()]).named(t("Save")),
                ctx,
            )),
            _ if editor.key(key) => Flow::Stay,
            _ => Flow::Ignored,
        }
    }

    fn done(&mut self, _: &mut Ctx) -> Flow {
        if let Some(result) = self.read.as_mut().and_then(Task::take) {
            self.editor = Loaded::from(result.map(|text| Editor::new(&text)));
        }
        Flow::Stay
    }

    fn paste(&mut self, text: &str, _: &mut Ctx) -> bool {
        match &mut self.editor {
            Loaded::Ready(editor) if self.discard.is_none() => {
                editor.paste(text);
                true
            }
            _ => false,
        }
    }

    fn typing(&self) -> bool {
        matches!(self.editor, Loaded::Ready(_)) && self.discard.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::app::tests::{app, open, press, screen};

    fn editing(text: &str) -> EditPage {
        EditPage {
            read: Some(Task::pending()),
            editor: Loaded::Ready(Editor::new(text)),
            discard: None,
        }
    }

    fn footer(shown: &str) -> &str {
        shown.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("")
    }

    /// ctrl+c, as closing the window sends it, asks before an edit is lost, as esc does, and
    /// quits when it comes again.
    #[test]
    fn quitting_asks_before_an_edit_is_lost() {
        let (mut app, mut term) = app();
        open(&mut app, Box::new(editing("Server = x\n")));
        press(&mut app, &[Key::Enter, Key::Ctrl('c')]);
        assert!(screen(&mut app, &mut term).contains("Discard changes?"));
        assert!(!app.done());
        press(&mut app, &[Key::Ctrl('c')]);
        assert!(app.done(), "asked once");
    }

    /// Letters are typed, also the ones that move elsewhere. Saving is offered once something
    /// changed, and ctrl+s hands the text to the run that saves it.
    #[test]
    fn the_list_is_typed_into_and_saved_once_changed() {
        let (mut app, mut term) = app();
        open(
            &mut app,
            Box::new(editing("Server = https://a.example/$repo\n")),
        );
        let shown = screen(&mut app, &mut term);
        assert!(
            shown.contains("Server = https://a.example/$repo") && !footer(&shown).contains("save"),
            "{shown}"
        );
        press(&mut app, &[Key::Char('#'), Key::Char('q'), Key::Char('h')]);
        let shown = screen(&mut app, &mut term);
        assert!(
            shown.contains("#qhServer") && footer(&shown).contains("ctrl+s save"),
            "{shown}"
        );
        let mut page = editing("Server = x\n");
        let _ = page.key(Key::Char('#'), &mut app.ctx);
        let Flow::Push(run) = page.key(Key::Ctrl('s'), &mut app.ctx) else {
            panic!("ctrl+s starts no run");
        };
        assert_eq!(run.title(), "Save");
    }

    /// Esc leaves an unchanged list at once. Changes are left only once asked, the question
    /// opening on no.
    #[test]
    fn changes_are_left_only_once_asked() {
        let (mut app, mut term) = app();
        let editor = |app: &mut crate::ui::app::App, term: &mut _| {
            screen(app, term)
                .lines()
                .nth(1)
                .unwrap_or("")
                .contains("Edit list")
        };
        open(&mut app, Box::new(editing("Server = x\n")));
        assert!(editor(&mut app, &mut term));
        press(&mut app, &[Key::Esc]);
        assert!(!editor(&mut app, &mut term), "nothing changed");
        open(&mut app, Box::new(editing("Server = x\n")));
        press(&mut app, &[Key::Enter, Key::Esc]);
        assert!(screen(&mut app, &mut term).contains("Discard changes?"));
        press(&mut app, &[Key::Enter]);
        let shown = screen(&mut app, &mut term);
        assert!(
            !shown.contains("Discard changes?"),
            "no keeps them: {shown}"
        );
        assert!(editor(&mut app, &mut term));
        press(&mut app, &[Key::Esc, Key::Right, Key::Enter]);
        assert!(!editor(&mut app, &mut term));
    }

    /// A long line keeps the cursor in view, the side before it cut.
    #[test]
    fn the_view_follows_the_cursor_along_a_long_line() {
        let (mut app, mut term) = app();
        let line = format!("Server = https://{}.example/end", "m".repeat(120));
        open(&mut app, Box::new(editing(&line)));
        press(&mut app, &[Key::End]);
        let shown = screen(&mut app, &mut term);
        assert!(
            shown.contains(".example/end") && !shown.contains("Server"),
            "{shown}"
        );
    }
}
