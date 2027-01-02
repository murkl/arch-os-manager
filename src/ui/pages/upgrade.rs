//! What an update would bring, the news to read first, and the update itself.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::follow::FollowPage;
use super::news::{NewsPage, unread};
use super::run::{Builds, Job, start};
use crate::data::updates::{Source, Update};
use crate::i18n::{t, tf, tn};
use crate::ops;
use crate::ui::draw::waiting;
use crate::ui::icon;
use crate::ui::widgets::detail::{Act, Block, Detail, done, recheck};
use crate::ui::widgets::input::Input;
use crate::ui::widgets::list::{Lead, changes};
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Nav, Page, Tone};

/// The update another program started, while it goes on, else what one would bring.
pub fn open(ctx: &Ctx) -> Box<dyn Page> {
    match ctx.update() {
        Some(run) => Box::new(FollowPage::new(run.clone())),
        None => Box::new(UpgradePage::new()),
    }
}

pub struct UpgradePage {
    detail: Detail,
    /// The box that narrows the updates to the names holding its text, and what it lets through,
    /// in a view of its own without the actions, so enter starts no update.
    filter: Option<(Input, Detail)>,
}

impl UpgradePage {
    pub fn new() -> UpgradePage {
        UpgradePage {
            detail: Detail::default(),
            filter: None,
        }
    }

    /// Whether there are updates to filter.
    fn filterable(ctx: &Ctx) -> bool {
        let pending = ctx.shared.updates.ready().filter(|_| !ctx.updating());
        pending.is_some_and(|p| !p.updates.is_empty())
    }

    fn build(&mut self, ctx: &Ctx) {
        // The list is half of the truth, and a second run would only fail.
        if ctx.updating() {
            self.filter = None;
            let text = t("Another operation running\nWait until it finishes.");
            let (headline, below) = text.split_once('\n').unwrap_or((text, ""));
            let body = vec![
                Block::Text(headline.into(), Tone::Normal),
                Block::Text(below.into(), Tone::Muted),
            ];
            return self.detail.set(body, Vec::new());
        }
        if let Some((input, shown)) = &mut self.filter {
            let mut body = sections(ctx, &input.text.trim().to_lowercase());
            if body.is_empty() {
                body.push(Block::Text(t("No matches").into(), Tone::Muted));
            }
            shown.set(body, Vec::new());
        }
        let mut body = Vec::new();
        let news = unread(ctx);
        if news > 0 {
            body.push(Block::Text(
                tn("1 unread news item", "{n} unread news", news, &[]),
                Tone::Warn,
            ));
            body.push(Block::Blank);
        }
        if let Some(dropped) = ctx.shared.dropped.ready().filter(|d| !d.is_empty()) {
            body.push(Block::Text(
                tn(
                    "{n} package without source: {names}.",
                    "{n} packages without source: {names}.",
                    dropped.len(),
                    &[("names", &dropped.join(", "))],
                ),
                Tone::Warn,
            ));
            body.push(Block::Blank);
        }
        let mut known_current = false;
        match &ctx.shared.updates {
            // The page waits as a whole, see draw.
            Loaded::Loading => {}
            Loaded::Missing(p) => body.push(Block::Text(
                tf("Requires {package}.", &[("package", p)]),
                Tone::Muted,
            )),
            Loaded::Failed(f) => {
                body.push(Block::Text(f.headline(), Tone::Warn));
                body.push(Block::Text(f.explanation(), Tone::Muted));
            }
            Loaded::Ready(pending) => {
                let broken = ctx.features().and_then(|f| {
                    let helper = f.aur_helper(ctx.settings.aur_helper.as_deref());
                    helper.filter(|h| f.broken(h))
                });
                for source in &pending.failed {
                    let text = match (source, &broken) {
                        (Source::Aur, Some(helper)) => tf(
                            "{helper} not working. Rebuild it on the Optional packages page.",
                            &[("helper", helper)],
                        ),
                        (Source::Aur, None) => t("AUR unreachable.").to_string(),
                        _ => t("Flatpak remotes unreachable.").to_string(),
                    };
                    body.push(Block::Text(text, Tone::Warn));
                    body.push(Block::Blank);
                }
                if pending.none() {
                    known_current = true;
                    body.push(done(t("The system is up to date.")));
                }
                body.extend(sections(ctx, ""));
            }
        }
        let mut acts = Vec::new();
        if news > 0 {
            acts.push(
                Act::new(t("Read the news"), |_| {
                    Flow::Push(Box::new(NewsPage::new()))
                })
                .icon(icon::NEWS)
                .does(Does::Open),
            );
        }
        if known_current {
            acts.push(recheck(ctx, ops::upgrade::LIST.op));
        } else {
            acts.push(
                Act::new(t("Install now"), |ctx: &mut Ctx| {
                    let mut job = Job::new(ops::upgrade::RUN, Vec::new()).named(t("Install"));
                    if crate::run::aur().is_some() {
                        job = job.builds(Builds::Pending);
                    }
                    Flow::Push(start(job, ctx))
                })
                .icon(icon::UPDATE),
            );
        }
        self.detail.set(body, acts);
    }
}

impl Page for UpgradePage {
    fn title(&self) -> String {
        t("Update").into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        if self.animating(ctx) {
            if ctx.checking() || ctx.page_waited() {
                waiting(buf, area, t("Checking for updates"), None, None, ctx);
            }
            return;
        }
        self.build(ctx);
        let Some((input, shown)) = &mut self.filter else {
            self.detail.draw(area, buf, ctx);
            return;
        };
        input.draw(buf, area.x, area.y, area.width, ctx);
        let below = Rect::new(
            area.x,
            area.y + 2,
            area.width,
            area.height.saturating_sub(2),
        );
        shown.draw(below, buf, ctx);
    }

    fn hints(&self, ctx: &Ctx) -> Vec<(&'static str, Does)> {
        if self.animating(ctx) {
            return vec![("esc", Does::Back)];
        }
        if let Some((_, shown)) = &self.filter {
            let mut h = shown.hints();
            let esc = h.len() - 1;
            h[esc].1 = Does::CloseFilter;
            return h;
        }
        let mut h = self.detail.hints();
        if UpgradePage::filterable(ctx) {
            h.insert(h.len() - 1, ("f", Does::Filter));
        }
        h
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        if self.animating(ctx) {
            return Flow::Ignored;
        }
        if let Some((input, shown)) = &mut self.filter {
            match key.nav(true) {
                Some(Nav::Back) => self.filter = None,
                Some(Nav::Open) => {}
                Some(Nav::Quit) => return Flow::Ignored,
                Some(_) => return shown.key(key, ctx),
                None => {
                    input.key(key);
                }
            }
            return Flow::Stay;
        }
        if key.nav(false) == Some(Nav::Filter) && UpgradePage::filterable(ctx) {
            self.filter = Some((Input::new(t("Filter")), Detail::default()));
            return Flow::Stay;
        }
        self.detail.key(key, ctx)
    }

    fn tick(&mut self, ctx: &mut Ctx) -> Flow {
        match ctx.update() {
            Some(_) => Flow::Replace(open(ctx)),
            None => Flow::Stay,
        }
    }

    fn typing(&self) -> bool {
        self.filter.is_some()
    }

    fn animating(&self, ctx: &Ctx) -> bool {
        !ctx.updating() && (matches!(ctx.shared.updates, Loaded::Loading) || ctx.checking())
    }
}

/// The updates by source, each under its heading with its count, those holding `query` in what
/// the row shows or in their name only.
fn sections(ctx: &Ctx, query: &str) -> Vec<Block> {
    let Some(pending) = ctx.shared.updates.ready() else {
        return Vec::new();
    };
    let list = &pending.updates;
    // The arrows keep their column while the filter narrows the rows.
    let pairs: Vec<_> = list.iter().map(|u| (&*u.old, &*u.new)).collect();
    let change = changes(&pairs, ctx.style.glyphs.arrow);
    let shown = labels(list);
    let mut body = Vec::new();
    for (source, heading, glyph) in [
        (Source::Repo, t("Official packages"), icon::PACKAGE),
        (Source::Aur, "AUR", icon::ARCH),
        (Source::Flatpak, "Flatpak", icon::APP),
    ] {
        let part: Vec<_> = list
            .iter()
            .zip(&change)
            .zip(&shown)
            .filter(|((u, _), label)| {
                u.source == source
                    && [&u.name, *label]
                        .iter()
                        .any(|s| s.to_lowercase().contains(query))
            })
            .collect();
        if part.is_empty() {
            continue;
        }
        body.push(Block::Styled(vec![
            (heading.to_string(), Tone::Normal, true),
            (format!(" ({})", part.len()), Tone::Muted, false),
        ]));
        for ((_, change), label) in part {
            let (was, becomes) = change.clone();
            body.push(Block::Row(
                Lead::Icon(glyph, Tone::Muted),
                vec![(label.clone(), Tone::Normal)],
                vec![(was, Tone::Muted), (becomes, Tone::Accent)],
            ));
        }
        body.push(Block::Blank);
    }
    body
}

/// What each row shows: a package by its name, a Flatpak by the name Flatpak shows, with its
/// branch where two have that name, by its id where two have that too.
fn labels(list: &[Update]) -> Vec<String> {
    let named = |u: &Update| u.source == Source::Flatpak && !u.title.is_empty();
    let twice = |all: &[String], i: usize| {
        named(&list[i]) && (0..all.len()).any(|j| j != i && named(&list[j]) && all[j] == all[i])
    };
    let titles: Vec<String> = list
        .iter()
        .map(|u| match named(u) {
            true => u.title.clone(),
            false => u.name.clone(),
        })
        .collect();
    let branched: Vec<String> = (0..list.len())
        .map(|i| match twice(&titles, i) && !list[i].branch.is_empty() {
            true => format!("{} {}", list[i].title, list[i].branch),
            false => titles[i].clone(),
        })
        .collect();
    (0..list.len())
        .map(|i| match twice(&branched, i) {
            true => list[i].name.clone(),
            false => branched[i].clone(),
        })
        .collect()
}
