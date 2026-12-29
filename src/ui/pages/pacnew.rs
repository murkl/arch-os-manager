//! Configuration updates: the .pacnew and .pacsave files pacman left beside a changed file.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::run::{Job, start};
use crate::i18n::{t, tf};
use crate::ops;
use crate::run::query_bytes;
use crate::ui::fetch::Fetch;
use crate::ui::widgets::detail::{Act, Block, Detail, done, failure, loaded, recheck};
use crate::ui::widgets::list::{List, Row};
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Page, Tone};

pub struct PacnewPage {
    list: List<String>,
    /// What stands instead of the list while no file is left.
    none: Detail,
}

impl PacnewPage {
    pub fn new() -> PacnewPage {
        PacnewPage {
            list: List::filterable(),
            none: Detail::default(),
        }
    }
}

impl Page for PacnewPage {
    fn title(&self) -> String {
        t("Config updates").into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        let Some(files) = loaded(&ctx.shared.pacnew, area, buf, ctx) else {
            return;
        };
        if files.is_empty() {
            self.none.set(
                vec![done(t("Every configuration is up to date."))],
                vec![recheck(ctx, ops::pacnew::LIST.op)],
            );
            self.none.draw(area, buf, ctx);
            return;
        }
        self.list.set(
            files
                .iter()
                .map(|f| Row::new(f.clone(), f.clone()).icon(crate::ui::icon::PACNEW, Tone::Muted))
                .collect(),
        );
        self.list.draw(area, buf, ctx);
    }

    fn hints(&self, ctx: &Ctx) -> Vec<(&'static str, Does)> {
        if self.unread(ctx) {
            return vec![("esc", Does::Back)];
        }
        if self.empty(ctx) {
            return self.none.hints();
        }
        super::list_hints(self.list.typing())
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        if self.unread(ctx) {
            return Flow::Ignored;
        }
        if self.empty(ctx) {
            return self.none.key(key, ctx);
        }
        self.list
            .key(key)
            .flow(|file| Flow::Push(Box::new(FilePage::new(file))))
    }

    fn typing(&self) -> bool {
        self.list.typing()
    }

    fn animating(&self, ctx: &Ctx) -> bool {
        matches!(ctx.shared.pacnew, Loaded::Loading) || ctx.checking()
    }
}

impl PacnewPage {
    /// Whether `draw` shows neither the files nor that none is left.
    fn unread(&self, ctx: &Ctx) -> bool {
        ctx.checking() || ctx.shared.pacnew.ready().is_none()
    }

    /// Whether the files are read and none is left.
    fn empty(&self, ctx: &Ctx) -> bool {
        ctx.shared.pacnew.ready().is_some_and(Vec::is_empty)
    }
}

struct FilePage {
    file: String,
    diff: Fetch<String>,
    detail: Detail,
}

impl FilePage {
    fn new(file: String) -> FilePage {
        let f = file.clone();
        FilePage {
            file,
            diff: Fetch::new(move || {
                let diff = query_bytes(ops::pacnew::DIFF, &[&f])?;
                Ok(String::from_utf8_lossy(&diff).into_owned())
            }),
            detail: Detail::default(),
        }
    }
}

impl Page for FilePage {
    fn title(&self) -> String {
        self.file
            .rsplit('/')
            .next()
            .unwrap_or(&self.file)
            .to_string()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        self.diff.ensure(ctx);
        // The file was dealt with: nothing is left to show.
        if ctx
            .shared
            .pacnew
            .ready()
            .is_some_and(|files| !files.contains(&self.file))
        {
            self.detail.set(vec![done(t("Done"))], Vec::new());
            self.detail.draw(area, buf, ctx);
            return;
        }
        let mut body = vec![Block::Text(self.file.clone(), Tone::Muted), Block::Blank];
        match &self.diff.value {
            Loaded::Ready(diff) => body.push(Block::Code(
                diff.lines()
                    .skip(2)
                    .map(|l| {
                        let tone = match l.chars().next() {
                            Some('+') => Tone::Ok,
                            Some('-') => Tone::Error,
                            Some('@') => Tone::Accent,
                            _ => Tone::Muted,
                        };
                        (l.to_string(), tone)
                    })
                    .collect(),
            )),
            Loaded::Failed(f) => body.extend(failure(f).into_iter().take(2)),
            _ => body.push(Block::Text(t("Loading").into(), Tone::Muted)),
        }
        let (target, kind) = self
            .file
            .rsplit_once(".pac")
            .unwrap_or((self.file.as_str(), "new"));
        let target = target.to_string();
        // A .pacsave or .pacorig is the configuration as it was, which pacman saved.
        let saved = kind != "new";
        let apply =
            |verb: ops::Op, label: &str, name: &'static str, question: String, file: String| {
                let glyph = if verb == ops::pacnew::TAKE {
                    crate::ui::icon::TAKE
                } else {
                    crate::ui::icon::KEEP
                };
                Act::new(label, move |ctx: &mut Ctx| {
                    Flow::Push(start(
                        Job::new(verb, vec![file.clone()])
                            .confirm(question.clone())
                            .named(name),
                        ctx,
                    ))
                })
                .icon(glyph)
            };
        let (take, took, taken, kept) = match saved {
            true => (
                t("Restore the saved version"),
                t("Restore"),
                tf(
                    "Restore the saved version?\nReplaces {target}.",
                    &[("target", &target)],
                ),
                t("Keep the current version?\nDeletes the saved version."),
            ),
            false => (
                t("Use the new version"),
                t("Use"),
                tf(
                    "Use the new version?\nReplaces {target}.",
                    &[("target", &target)],
                ),
                t("Keep the current version?\nDeletes the new version."),
            ),
        };
        let mut acts = vec![
            apply(ops::pacnew::TAKE, take, took, taken, self.file.clone()).unless(
                crate::ops::pacnew::MERGE_ONLY
                    .contains(&&*target)
                    .then(|| t("merge required").to_string()),
            ),
            apply(
                ops::pacnew::KEEP,
                t("Keep the current version"),
                t("Keep"),
                kept.to_string(),
                self.file.clone(),
            ),
        ];
        let file = self.file.clone();
        let tool = ctx.diff_tool();
        let features = &ctx.shared.features;
        let missing = features.lacking(|_| tool.is_some(), t("needs a diff tool"));
        let merge = match tool {
            Some(tool) => {
                let name = ops::pacnew::tool_name(tool);
                tf("Merge in {tool}", &[("tool", &name)])
            }
            None => t("Merge").into(),
        };
        acts.push(
            Act::new(merge, move |ctx: &mut Ctx| {
                Flow::Push(start(
                    Job::new(ops::pacnew::MERGE, vec![file.clone()]).named(t("Merge")),
                    ctx,
                ))
            })
            .icon(crate::ui::icon::PACNEW)
            .unless(missing),
        );
        self.detail.set(body, acts);
        self.detail.draw(area, buf, ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        self.detail.hints()
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        self.detail.key(key, ctx)
    }

    fn done(&mut self, _: &mut Ctx) -> Flow {
        self.diff.receive();
        Flow::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::features::{Features, Status};

    #[test]
    fn a_missing_diff_tool_is_told_only_once_it_is_known() {
        let mut ctx = Ctx::detached();
        let mut page = FilePage {
            file: "/etc/foo.conf.pacnew".into(),
            diff: Fetch::new(|| Ok(String::new())),
            detail: Detail::default(),
        };
        assert!(ctx.shown(&mut page).contains("checking"));
        let mut features = Features::default();
        ctx.shared.features = Loaded::Ready(features.clone());
        assert!(ctx.shown(&mut page).contains("needs a diff tool"));
        features.list = vec![(
            ops::pacnew::DIFF_TOOLS[0].name.into(),
            Status::Ok(String::new()),
        )];
        ctx.shared.features = Loaded::Ready(features);
        let shown = ctx.shown(&mut page);
        assert!(
            !shown.contains("needs") && !shown.contains("checking"),
            "{shown}"
        );
    }

    #[test]
    fn a_file_dealt_with_offers_nothing_more() {
        let mut ctx = Ctx::detached();
        let file = "/etc/foo.conf.pacnew".to_string();
        ctx.shared.pacnew = Loaded::Ready(vec![file.clone()]);
        let mut page = FilePage {
            file,
            diff: Fetch::new(|| Ok(String::new())),
            detail: Detail::default(),
        };
        assert!(ctx.shown(&mut page).contains("Use the new version"));
        ctx.shared.pacnew = Loaded::Ready(Vec::new());
        let shown = ctx.shown(&mut page);
        assert!(shown.contains("Done") && !shown.contains("Use the new"));
        assert!(!page.hints(&ctx).iter().any(|(key, _)| *key == "⏎"));
        assert!(!matches!(page.key(Key::Enter, &mut ctx), Flow::Push(_)));
    }

    #[test]
    fn the_footer_names_no_key_of_the_list_while_it_loads() {
        let ctx = Ctx::detached();
        assert!(matches!(ctx.shared.pacnew, Loaded::Loading));
        assert_eq!(PacnewPage::new().hints(&ctx), [("esc", Does::Back)]);
    }

    #[test]
    fn a_reload_that_failed_leaves_only_the_way_back() {
        let mut ctx = Ctx::detached();
        ctx.shared.pacnew = Loaded::Ready(vec!["/etc/foo.conf.pacnew".into()]);
        let mut page = PacnewPage::new();
        assert!(ctx.shown(&mut page).contains("foo.conf"));
        let failure = crate::run::Failure::new(ops::pacnew::LIST.op, "offline");
        ctx.shared.pacnew = Loaded::Failed(failure);
        let shown = ctx.shown(&mut page);
        assert!(shown.contains("offline") && !shown.contains("foo.conf"));
        assert_eq!(page.hints(&ctx), [("esc", Does::Back)]);
        assert!(matches!(page.key(Key::Enter, &mut ctx), Flow::Ignored));
        page.key(Key::Char('f'), &mut ctx);
        assert!(!page.typing());
    }

    #[test]
    fn no_filter_opens_where_no_list_shows() {
        let mut ctx = Ctx::detached();
        let failure = crate::run::Failure::new(ops::pacnew::LIST.op, "offline");
        ctx.shared.pacnew = Loaded::Failed(failure);
        let mut page = PacnewPage::new();
        assert!(ctx.shown(&mut page).contains("offline"));
        page.key(Key::Char('f'), &mut ctx);
        assert!(!page.typing());
    }
}
