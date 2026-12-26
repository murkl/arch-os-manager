//! Clean-up: what can go, part by part, each marked as settings.yaml keeps it, the action with
//! what the marked parts free, and what the row under the cursor removes.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::run::{Job, start};
use crate::data::cleanup::{Engine, Part, Plan};
use crate::data::format_size;
use crate::i18n::{t, tf, tn};
use crate::ops;
use crate::run::{Failure, query};
use crate::settings::Settings;
use crate::ui::draw::{put, wrap};
use crate::ui::icon;
use crate::ui::widgets::detail::loaded;
use crate::ui::widgets::list::{List, Picked, Row};
use crate::ui::{Ctx, Does, Flow, Fresh, Key, Loaded, Page, Tone};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Item {
    Part(Part),
    Remove,
}

pub struct CleanupPage {
    list: List<Item>,
    /// The cursor stands on the row likely meant, once the plan is there.
    placed: bool,
}

impl CleanupPage {
    pub fn new() -> CleanupPage {
        let mut list = List::default();
        list.markable = true;
        CleanupPage {
            list,
            placed: false,
        }
    }
}

/// The parts a read of the plan names, none for every part: every part once this page was shown,
/// else those the settings take, which are all the start page counts. `None` where they take
/// no part.
fn asked(settings: &Settings, whole: bool) -> Option<Vec<&'static str>> {
    if whole {
        return Some(Vec::new());
    }
    let taken = Part::ALL.into_iter().filter(|p| settings.cleans(*p));
    let taken: Vec<&str> = taken.map(Part::id).collect();
    (!taken.is_empty()).then_some(taken)
}

/// What reads the plan, and whether of every part.
pub fn reader(ctx: &Ctx) -> impl FnOnce() -> Result<(Plan, bool), Failure> + Send + use<> {
    let (whole, asked) = (ctx.whole_plan, asked(&ctx.settings, ctx.whole_plan));
    move || {
        let plan = match asked {
            Some(parts) => query(ops::cleanup::PLAN, &parts)?,
            None => Plan::default(),
        };
        Ok((plan, whole))
    }
}

/// The parts this system has: Flatpak where the probe found it, an engine where the plan did.
fn parts(plan: &Plan, ctx: &Ctx) -> Vec<Part> {
    Part::ALL
        .into_iter()
        .filter(|p| match p {
            Part::Flatpak => ctx.features().is_some_and(|f| f.ok("flatpak")),
            Part::Docker | Part::Podman => plan.engine(*p).is_some(),
            _ => true,
        })
        .collect()
}

/// The parts a run removes: marked, ready, and with something to remove, as far as known.
fn removes(plan: &Plan, ctx: &Ctx) -> Vec<Part> {
    parts(plan, ctx)
        .into_iter()
        .filter(|p| ctx.settings.cleans(*p) && plan.ready(*p))
        .filter(|p| plan.any(*p).unwrap_or(true))
        .collect()
}

fn label(part: Part) -> &'static str {
    match part {
        Part::Orphans => t("Unneeded packages"),
        Part::Cache => t("Package cache"),
        Part::Aur => t("Old AUR builds"),
        Part::Flatpak => t("Flatpak runtimes"),
        Part::Docker => t("Docker images"),
        Part::Podman => t("Podman images"),
    }
}

/// A size only the removal tells.
const UNKNOWN: &str = "? MiB";

fn size(plan: &Plan, part: Part) -> String {
    plan.bytes(part).map_or_else(|| UNKNOWN.into(), format_size)
}

/// What the row under the cursor removes.
fn describe(plan: &Plan, item: Item, nothing: bool) -> String {
    let part = match item {
        Item::Remove if nothing => return t("Nothing to clean up.").into(),
        Item::Remove => return t("Removes the marked items permanently.").into(),
        Item::Part(part) => part,
    };
    match (part, plan.engine(part)) {
        (Part::Orphans, _) if plan.orphans.is_empty() => t("All packages are still needed.").into(),
        (Part::Orphans, _) => {
            let names: Vec<&str> = plan
                .orphans
                .iter()
                .map(|removed| removed.name.as_str())
                .collect();
            tn(
                "{n} unneeded package: {names}.",
                "{n} unneeded packages: {names}.",
                names.len(),
                &[("names", &names.join(", "))],
            )
        }
        (Part::Cache, _) => tn(
            "{n} file, keeps 3 versions per package.",
            "{n} files, keeps 3 versions per package.",
            plan.cache.len(),
            &[],
        ),
        (Part::Aur, _) => tn(
            "Build folder of {n} uninstalled package.",
            "Build folders of {n} uninstalled packages.",
            plan.aur.len(),
            &[],
        ),
        (Part::Flatpak, _) => t("Runtimes no app uses. Size unknown.").into(),
        (_, Some(Engine::Ready { unused, .. })) => {
            let mut text = match unused.len() {
                0 => t("All images are in use.").to_string(),
                n => tn(
                    "{n} unused image: {names}.",
                    "{n} unused images: {names}.",
                    n,
                    &[("names", &unused.join(", "))],
                ),
            };
            if part == Part::Docker {
                text += " ";
                text += t("Includes the build cache.");
            }
            text
        }
        (_, Some(Engine::Stopped)) => t("Docker not running.").into(),
        (_, Some(Engine::Denied)) => t("Size unknown without the docker group.").into(),
        (_, _) => {
            let engine = if part == Part::Docker {
                "Docker"
            } else {
                "Podman"
            };
            tf("{engine} not responding.", &[("engine", &engine)])
        }
    }
}

impl Page for CleanupPage {
    fn title(&self) -> String {
        t("Clean up").into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        ctx.whole_plan = true;
        // A plan of the parts taken says nothing of the others, so it is read anew.
        if let Loaded::Ready((_, false)) = ctx.shared.cleanup {
            ctx.shared.cleanup = Loaded::Loading;
            let read = reader(ctx);
            ctx.fresh(ops::cleanup::PLAN.op, move || Fresh::Cleanup(read()));
        }
        let Some((plan, _)) = loaded(&ctx.shared.cleanup, area, buf, ctx).cloned() else {
            return;
        };
        let parts = parts(&plan, ctx);
        let removes = removes(&plan, ctx);
        let nothing = removes.is_empty();
        let mut rows: Vec<Row<Item>> = parts
            .iter()
            .map(|&p| {
                let marked = ctx.settings.cleans(p);
                let counts = marked && plan.ready(p) && plan.any(p) == Some(true);
                let tone = if counts { Tone::Normal } else { Tone::Muted };
                Row::new(Item::Part(p), label(p))
                    .detail(size(&plan, p), tone)
                    .dim(!marked)
            })
            .collect();
        let tone = if nothing { Tone::Muted } else { Tone::Accent };
        rows.push(Row::heading(""));
        rows.push(
            Row::new(Item::Remove, t("Remove now"))
                .icon(icon::CLEANUP, Tone::Normal)
                .detail(total(&plan, ctx), tone)
                .dim(nothing),
        );
        let height = rows.len() as u16;
        self.list.set(rows);
        self.list.marked = parts
            .iter()
            .filter(|p| ctx.settings.cleans(**p))
            .map(|p| Item::Part(*p))
            .collect();
        if !self.placed {
            self.placed = true;
            if !nothing {
                self.list.focus(&Item::Remove);
            }
        }
        self.list.draw(
            Rect {
                height: height.min(area.height),
                ..area
            },
            buf,
            ctx,
        );
        // Under the list, where the labels start, as a note under a row.
        let Some(item) = self.list.selected().and_then(|r| r.id) else {
            return;
        };
        let x = area.x + 3;
        let room = area.width.saturating_sub(3);
        let below = (area.y + height + 1)..area.bottom();
        for (y, line) in below.zip(wrap(&describe(&plan, item, nothing), room as usize)) {
            put(buf, x, y, &line, room, ctx.style.tone(Tone::Muted));
        }
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        let does = match self.list.selected().and_then(|r| r.id) {
            Some(Item::Remove) => ("⏎", Does::Run),
            _ => ("tab", Does::Mark),
        };
        vec![("↑↓", Does::Choose), does, ("esc", Does::Back)]
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        let picked = match key {
            Key::Tab => match self.list.selected().and_then(|r| r.id) {
                Some(part @ Item::Part(_)) => Picked::Open(part),
                _ => Picked::Used,
            },
            key => self.list.key(key),
        };
        match picked {
            Picked::Open(Item::Part(part)) => {
                let marked = ctx.settings.cleans(part);
                ctx.set(move |s| s.set_cleans(part, !marked));
                Flow::Stay
            }
            Picked::Open(Item::Remove) => {
                let Some((plan, _)) = ctx.shared.cleanup.ready() else {
                    return Flow::Stay;
                };
                let removes = removes(plan, ctx);
                if removes.is_empty() {
                    return Flow::Stay;
                }
                let names: Vec<&str> = removes.iter().map(|p| label(*p)).collect();
                let text = tf(
                    "Clean up now?\nPermanently removes: {parts}.",
                    &[("parts", &names.join(", "))],
                );
                let args = removes.iter().map(|p| p.id().to_string()).collect();
                Flow::Push(start(
                    Job::new(ops::cleanup::RUN, args)
                        .confirm(text)
                        .named(t("Remove")),
                    ctx,
                ))
            }
            Picked::Used => Flow::Stay,
            Picked::Ignored => Flow::Ignored,
        }
    }

    fn animating(&self, ctx: &Ctx) -> bool {
        matches!(ctx.shared.cleanup, Loaded::Loading)
    }
}

/// What the marked parts free, for the start page and the run's next steps.
pub fn frees(plan: &Plan, ctx: &Ctx) -> u64 {
    let removes = removes(plan, ctx);
    plan.frees(|p| removes.contains(&p))
}

/// What the marked parts free, as a size: unknown where nothing known but something unknown goes.
pub fn total(plan: &Plan, ctx: &Ctx) -> String {
    let removes = removes(plan, ctx);
    match plan.frees(|p| removes.contains(&p)) {
        0 if removes.iter().any(|p| plan.bytes(*p).is_none()) => UNKNOWN.into(),
        frees => format_size(frees),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plan_is_read_of_the_parts_taken_until_this_page_shows_every_part() {
        let mut settings = Settings::default();
        let taken = ["orphans", "cache", "aur", "flatpak"];
        assert_eq!(asked(&settings, false), Some(taken.to_vec()));
        settings.set_cleans(Part::Cache, false);
        settings.set_cleans(Part::Podman, true);
        let taken = ["orphans", "aur", "flatpak", "podman"];
        assert_eq!(asked(&settings, false), Some(taken.to_vec()));
        assert_eq!(asked(&settings, true), Some(Vec::new()));
        // No name would ask every part.
        for part in Part::ALL {
            settings.set_cleans(part, false);
        }
        assert_eq!(asked(&settings, false), None);
        assert_eq!(asked(&settings, true), Some(Vec::new()));
    }
}
