//! The mirror list: how old, which servers, ranking it anew with reflector, and editing it.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::ago;
use super::run::{Job, start};
use crate::data::date;
use crate::i18n::t;
use crate::ops;
use crate::run::{self, Failure, query_bytes};
use crate::ui::fetch::Task;
use crate::ui::icon;
use crate::ui::widgets::detail::{Act, Block, Detail, loaded};
use crate::ui::widgets::editor::Editor;
use crate::ui::widgets::list::{Lead, NoYes, Picked};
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
        if let Some(changed) = m.changed() {
            body.push(Block::Field(
                t("Ranked").into(),
                format!("{}  ({})", date(changed), ago(changed)),
                Tone::Normal,
            ));
        }
        let weekly = if m.timer {
            (t("every week"), Tone::Ok)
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
        let ranks = |features: &_| run::available(ops::mirrors::RANK, features);
        let missing = ctx.shared.features.lacking(ranks, t("needs reflector"));
        let acts = vec![
            Act::new(t("Refresh now"), |ctx: &mut Ctx| {
                Flow::Push(start(
                    Job::new(ops::mirrors::RANK, Vec::new()).named(t("Refresh")),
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
            let read = || query_bytes(ops::mirrors::READ, &[]);
            let text = |list: Vec<u8>| String::from_utf8_lossy(&list).into_owned();
            self.read = Some(Task::start(ctx, move || read().map(text)));
        }
        if loaded(&self.editor, area, buf, ctx).is_none() {
            return;
        }
        if let Loaded::Ready(editor) = &mut self.editor {
            editor.draw(area, buf, ctx);
        }
        if let Some(answer) = self.discard {
            let follows = t("The changes are lost.");
            answer.ask(
                area,
                buf,
                t("Discard changes?"),
                (follows, Tone::Muted),
                ctx,
            );
        }
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        if self.discard.is_some() {
            return NoYes::hints();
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
            Key::Ctrl('s') if editor.changed() => {
                match run::handed(ops::mirrors::SAVE, &editor.text()) {
                    Ok(file) => Flow::Push(start(
                        Job::new(ops::mirrors::SAVE, vec![file]).named(t("Save")),
                        ctx,
                    )),
                    Err(f) => {
                        self.editor = Loaded::Failed(f);
                        Flow::Stay
                    }
                }
            }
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

    fn engaged(&self) -> bool {
        self.discard.is_some() || self.typing()
    }

    fn typing(&self) -> bool {
        matches!(self.editor, Loaded::Ready(_)) && self.discard.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::features::{Features, Status};

    #[test]
    fn a_missing_reflector_is_told_only_once_it_is_known() {
        let (mut ctx, mut page) = (Ctx::detached(), MirrorsPage::new());
        ctx.shared.mirrors = Loaded::Ready(Default::default());
        assert!(ctx.shown(&mut page).contains("checking"));
        let mut features = Features::default();
        ctx.shared.features = Loaded::Ready(features.clone());
        assert!(ctx.shown(&mut page).contains("needs reflector"));
        features.list = vec![("reflector".into(), Status::Ok(String::new()))];
        ctx.shared.features = Loaded::Ready(features);
        let shown = ctx.shown(&mut page);
        assert!(
            !shown.contains("needs") && !shown.contains("checking"),
            "{shown}"
        );
    }
}
