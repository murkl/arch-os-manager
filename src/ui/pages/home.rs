//! The start page: everything there is, each with what it currently says.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::ago;
use crate::connector::client;
use crate::data::journal;
use crate::data::system::System;
use crate::i18n::{t, tf, tn};
use crate::run::share;
use crate::target::{HOME, Target, all};
use crate::ui::widgets::gauge;
use crate::ui::widgets::list::{List, Row};
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Page, Tone};

pub struct HomePage {
    list: List<Target>,
    /// The splash covers the page: its first draw after puts the cursor on the row meant.
    settle: bool,
}

impl HomePage {
    pub fn new() -> HomePage {
        HomePage {
            list: List::filterable(),
            settle: true,
        }
    }

    fn rows(&self, ctx: &Ctx) -> Vec<Row<Target>> {
        if self.list.typing() {
            return all()
                .filter(|t| visible(*t, ctx))
                .map(|t| t.search_row())
                .collect();
        }
        let shown = ctx.settings.status();
        let mut rows = Vec::new();
        for (i, group) in HOME.iter().enumerate() {
            if i > 0 {
                rows.push(Row::heading(""));
            }
            for &target in group.iter().filter(|t| visible(**t, ctx)) {
                let (mut detail, tone, dim) = status(target, ctx);
                if !says(shown, &detail, tone, ctx) {
                    detail.clear();
                }
                rows.push(
                    Row::new(target, target.label())
                        .icon(target.icon(), Tone::Normal)
                        .detail(detail, tone)
                        .dim(dim),
                );
            }
        }
        rows
    }

    /// The row that is probably meant: a running update, an unfinished one, a pending restart,
    /// then pending updates.
    fn suggested(ctx: &Ctx) -> Option<Target> {
        if ctx.updating() {
            return Some(Target::Upgrade);
        }
        if let Some(target) = [Target::Finish, Target::Reboot]
            .into_iter()
            .find(|target| visible(*target, ctx))
        {
            return Some(target);
        }
        ctx.shared
            .updates
            .ready()
            .is_some_and(|p| !p.updates.is_empty())
            .then_some(Target::Upgrade)
    }
}

/// What the machine uses, unless switched off, on the first row and a row clear of the menu, only
/// where all of the menu still fits under it, which says more. Returns the area left for the menu.
fn instruments(area: Rect, menu: usize, buf: &mut Buffer, ctx: &Ctx) -> Rect {
    if !ctx.settings.usage.unwrap_or(true)
        || usize::from(area.height) <= menu + 1
        || !gauge::draw(buf, area, ctx)
    {
        return area;
    }
    Rect::new(area.x, area.y + 2, area.width, area.height - 2)
}

/// Whether a row says what it read, as `status` of the settings chooses. Important is what calls
/// for a look: an update, a warning or an error, not the spinner of a reading.
fn says(shown: &str, detail: &str, tone: Tone, ctx: &Ctx) -> bool {
    match shown {
        "none" => false,
        "important" => {
            matches!(tone, Tone::Accent | Tone::Warn | Tone::Error)
                && !ctx.style.glyphs.spinner.contains(&detail)
        }
        _ => true,
    }
}

/// Whether the system asks for it, where it is no page of its own.
pub(super) fn visible(target: Target, ctx: &Ctx) -> bool {
    let system = |is: fn(&System) -> bool| ctx.shared.system.ready().is_some_and(is);
    match target {
        Target::Finish => system(|s| s.unfinished),
        // Not before the update is finished.
        Target::Reboot => system(|s| s.reboot),
        _ => true,
    }
}

/// A row's state from its value: what `ready` makes of it, else that it loads, is unknown or
/// needs a package.
fn state<T>(
    value: &Loaded<T>,
    ready: impl FnOnce(&T) -> (String, Tone),
    ctx: &Ctx,
) -> (String, Tone, bool) {
    match value {
        Loaded::Ready(v) => {
            let (text, tone) = ready(v);
            (text, tone, false)
        }
        Loaded::Loading => ctx.loading(),
        Loaded::Failed(_) => (t("unknown").into(), Tone::Muted, false),
        Loaded::Missing(p) => (tf("needs {package}", &[("package", p)]), Tone::Muted, true),
    }
}

fn count<T>(
    value: &Loaded<Vec<T>>,
    some: impl Fn(usize) -> (String, Tone),
    none: (String, Tone),
    ctx: &Ctx,
) -> (String, Tone, bool) {
    state(
        value,
        |v| match v.len() {
            0 => none,
            n => some(n),
        },
        ctx,
    )
}

/// How far a run is, or that it waits for the person.
fn running(run: &client::Run, ctx: &Ctx) -> (String, Tone) {
    if run.question.is_some() {
        return (t("answer required").into(), Tone::Warn);
    }
    let running = t("running");
    let text = match share(run.done, run.total) {
        Some(share) => format!(
            "{running} {} {:.0}%",
            ctx.style.glyphs.separator,
            share * 100.0
        ),
        None => running.to_string(),
    };
    (text, Tone::Accent)
}

/// What a row says about its part of the system right now.
fn status(target: Target, ctx: &Ctx) -> (String, Tone, bool) {
    let s = &ctx.shared;
    let nothing = (String::new(), Tone::Muted);
    if target == Target::Upgrade
        && let Some(run) = ctx.update()
    {
        let (text, tone) = running(run, ctx);
        return (text, tone, false);
    }
    match target {
        Target::Upgrade if ctx.updating() => (t("running").into(), Tone::Accent, false),
        Target::Upgrade => state(
            &s.updates,
            |p| match p.updates.len() {
                // Up to date only where every source said so.
                0 if !p.failed.is_empty() => (t("unknown").into(), Tone::Muted),
                0 => (t("up to date").into(), Tone::Ok),
                n => target.attention(n),
            },
            ctx,
        ),
        Target::Finish | Target::Reboot => {
            let (text, tone) = target.attention(1);
            (text, tone, false)
        }
        Target::News => match &s.news {
            Loaded::Ready((_, offline)) => match (super::news::unread(ctx), offline) {
                (0, true) => (t("offline").into(), Tone::Muted, false),
                (0, false) => (String::new(), Tone::Muted, false),
                (n, _) => {
                    let (text, tone) = target.attention(n);
                    (text, tone, false)
                }
            },
            Loaded::Loading => ctx.loading(),
            _ => (t("offline").into(), Tone::Muted, false),
        },
        Target::Packages => count(&s.installed, |n| (n.to_string(), Tone::Muted), nothing, ctx),
        Target::Services => state(
            &s.services,
            |all| match all.iter().filter(|x| x.failed()).count() {
                0 => (all.len().to_string(), Tone::Muted),
                n => target.attention(n),
            },
            ctx,
        ),
        Target::Log => state(
            &s.journal,
            |all| match journal::visible(all, &ctx.settings.hidden_log).count() {
                0 => (String::new(), Tone::Muted),
                n => (tn("{n} error", "{n} errors", n, &[]), Tone::Warn),
            },
            ctx,
        ),
        Target::Cleanup => state(
            &s.cleanup,
            |(plan, _)| (super::cleanup::total(plan, ctx), Tone::Muted),
            ctx,
        ),
        Target::Pacnew => count(
            &s.pacnew,
            |n| target.attention(n),
            (t("up to date").into(), Tone::Ok),
            ctx,
        ),
        Target::Mirrors => match s.mirrors.ready().and_then(|m| m.changed()) {
            Some(changed) => (ago(changed), Tone::Muted, false),
            None => (String::new(), Tone::Muted, false),
        },
        Target::Firmware => count(
            &s.firmware,
            |n| target.attention(n),
            (t("up to date").into(), Tone::Ok),
            ctx,
        ),
        _ => (String::new(), Tone::Muted, false),
    }
}

impl Page for HomePage {
    fn title(&self) -> String {
        String::new()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        let rows = self.rows(ctx);
        let area = match self.list.typing() {
            true => area,
            false => instruments(area, rows.len(), buf, ctx),
        };
        self.list.set(rows);
        // Only here, unseen, so the cursor never moves by itself before the person's eyes.
        if self.settle {
            if let Some(target) = HomePage::suggested(ctx) {
                self.list.focus(&target);
            }
            self.settle = false;
        }
        self.list.draw(area, buf, ctx);
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<(&'static str, Does)> {
        if self.list.typing() {
            return vec![
                ("↑↓", Does::Choose),
                ("⏎", Does::Open),
                ("esc", Does::CloseSearch),
            ];
        }
        vec![
            ("↑↓", Does::Choose),
            ("⏎", Does::Open),
            ("f", Does::Search),
            ("r", Does::Reload),
            ("q", Does::Quit),
        ]
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        if key == Key::Char('r') && !self.list.typing() {
            // One reading at a time: the spinner in the header shows the last is under way.
            if ctx.busy() {
                return Flow::Stay;
            }
            ctx.reload();
            return Flow::Stay;
        }
        let was_typing = self.list.typing();
        let picked = self.list.key(key);
        if was_typing != self.list.typing() {
            let rows = self.rows(ctx);
            self.list.set(rows);
        }
        picked.flow(|target| Flow::PushAll(target.open(ctx)))
    }

    fn typing(&self) -> bool {
        self.list.typing()
    }

    /// Every row still reading, and the usage before its first reading, shows the spinner.
    fn animating(&self, ctx: &Ctx) -> bool {
        ctx.busy() || ctx.usage.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_says_only_what_is_important_unless_all_is_chosen() {
        let mut ctx = Ctx::detached();
        ctx.shared.updates = Loaded::Ready(Default::default());
        let said = |ctx: &Ctx| {
            let rows = HomePage::new().rows(ctx);
            let update = rows.iter().find(|row| row.id == Some(Target::Upgrade));
            update.unwrap().detail.clone()
        };
        assert_eq!(said(&ctx), "");
        ctx.settings.status = Some("all".into());
        assert_eq!(said(&ctx), "up to date");
    }
}
