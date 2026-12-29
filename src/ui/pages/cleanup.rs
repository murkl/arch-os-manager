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

/// The parts a read of the plan asks: every part once this page was shown, else those the
/// settings take, which are all the start page counts.
fn asked(settings: &Settings, whole: bool) -> Vec<Part> {
    let taken = |part: &Part| whole || settings.cleans(*part);
    Part::ALL.into_iter().filter(taken).collect()
}

/// What reads the plan, and the parts it holds then.
pub fn reader(ctx: &Ctx) -> impl FnOnce() -> Result<(Plan, Vec<Part>), Failure> + Send + use<> {
    let asked = asked(&ctx.settings, ctx.whole_plan);
    move || {
        let names: Vec<&str> = asked.iter().map(|part| part.id()).collect();
        let plan = match names.is_empty() {
            // No name would ask every part.
            true => Plan::default(),
            false => query(ops::cleanup::PLAN, &names)?,
        };
        Ok((plan, asked))
    }
}

/// Whether a marked part is still read: a run would leave it out.
fn waits(held: &[Part], settings: &Settings) -> bool {
    let missing = |part: Part| settings.cleans(part) && !held.contains(&part);
    Part::ALL.into_iter().any(missing)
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
        // A plan of the parts taken says nothing of the others, which are read beside the page.
        if let Loaded::Ready((_, held)) = &ctx.shared.cleanup
            && held.len() < Part::ALL.len()
            && !ctx.reads(ops::cleanup::PLAN.op)
        {
            let read = reader(ctx);
            ctx.fresh(ops::cleanup::PLAN.op, move || Fresh::Cleanup(read()));
        }
        let Some((plan, held)) = loaded(&ctx.shared.cleanup, area, buf, ctx).cloned() else {
            return;
        };
        let parts = parts(&plan, ctx);
        let removes = removes(&plan, ctx);
        let nothing = removes.is_empty();
        let waits = waits(&held, &ctx.settings);
        let (reading, turning, _) = ctx.loading();
        let mut rows: Vec<Row<Item>> = parts
            .iter()
            .map(|&p| {
                let marked = ctx.settings.cleans(p);
                let row = Row::new(Item::Part(p), label(p)).dim(!marked);
                if !held.contains(&p) {
                    return row.detail(reading.clone(), turning);
                }
                let counts = marked && plan.ready(p) && plan.any(p) == Some(true);
                let tone = if counts { Tone::Normal } else { Tone::Muted };
                row.detail(size(&plan, p), tone)
            })
            .collect();
        let (frees, tone) = match (waits, nothing) {
            (true, _) => (reading, turning),
            (false, true) => (total(&plan, ctx), Tone::Muted),
            (false, false) => (total(&plan, ctx), Tone::Accent),
        };
        rows.push(Row::heading(""));
        rows.push(
            Row::new(Item::Remove, t("Remove now"))
                .icon(icon::CLEANUP, Tone::Normal)
                .detail(frees, tone)
                .dim(waits || nothing),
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
        // Of a part still read, and of a run that waits for one, nothing is known to say.
        let known = match item {
            Item::Part(part) => held.contains(&part),
            Item::Remove => !waits,
        };
        if !known {
            return;
        }
        let x = area.x + 3;
        let room = area.width.saturating_sub(3);
        let below = (area.y + height + 1)..area.bottom();
        for (y, line) in below.zip(wrap(&describe(&plan, item, nothing), room as usize)) {
            put(buf, x, y, &line, room, ctx.style.tone(Tone::Muted));
        }
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        let does = match self.list.selected() {
            Some(row) if row.id == Some(Item::Remove) => (!row.dim).then_some(("⏎", Does::Run)),
            _ => Some(("tab", Does::Mark)),
        };
        let hints = [Some(("↑↓", Does::Choose)), does, Some(("esc", Does::Back))];
        hints.into_iter().flatten().collect()
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        let picked = match key {
            Key::Tab => match self.list.selected().and_then(|r| r.id) {
                Some(part @ Item::Part(_)) => Picked::Open(part),
                _ => Picked::Used,
            },
            key => self.list.key(key),
        };
        picked.flow(|item| match item {
            Item::Part(part) => {
                let marked = ctx.settings.cleans(part);
                ctx.set(move |s| s.set_cleans(part, !marked));
                Flow::Stay
            }
            Item::Remove => {
                let Some((plan, held)) = ctx.shared.cleanup.ready() else {
                    return Flow::Stay;
                };
                let removes = removes(plan, ctx);
                if removes.is_empty() || waits(held, &ctx.settings) {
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
        })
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
    use crate::data::cleanup::Removed;

    /// What the row of `label` says at its end.
    fn says(page: &mut CleanupPage, ctx: &mut Ctx, label: &str) -> String {
        let shown: Vec<char> = ctx.shown(page).chars().collect();
        let mut rows = shown.chunks(60).map(String::from_iter);
        let row = rows.find(|row| row.contains(label)).unwrap();
        row.split_once(label).unwrap().1.trim().to_string()
    }

    #[test]
    fn the_page_shows_what_is_known_and_reads_the_rest_beside_it() {
        let mut ctx = Ctx::detached();
        let spinner = ctx.style.glyphs.spinner;
        ctx.settings.set_cleans(Part::Cache, false);
        // Shown long enough for a value on its way to turn.
        ctx.shown.1 -= std::time::Duration::from_secs(1);
        let sized = |bytes| {
            let name = String::from("a");
            vec![Removed { name, bytes }]
        };
        let mut plan = Plan {
            orphans: sized(2048),
            ..Plan::default()
        };
        // As the start page reads it: of the parts the settings take.
        ctx.shared.cleanup = Loaded::Ready((plan.clone(), asked(&ctx.settings, false)));
        let mut page = CleanupPage::new();
        assert_eq!(says(&mut page, &mut ctx, "Unneeded packages"), "2.0 KiB");
        let cache = says(&mut page, &mut ctx, "Package cache");
        assert!(spinner.contains(&&*cache), "{cache}");
        assert_eq!(says(&mut page, &mut ctx, "Remove now"), "2.0 KiB");
        // Drawn three times, the rest is asked once.
        assert_eq!(ctx.started(), [ops::cleanup::PLAN.op]);

        // A part marked while it is still read holds the run back.
        ctx.settings.set_cleans(Part::Cache, true);
        let frees = says(&mut page, &mut ctx, "Remove now");
        assert!(spinner.contains(&&*frees), "{frees}");
        assert!(matches!(page.key(Key::Enter, &mut ctx), Flow::Stay));
        plan.cache = sized(1024);
        ctx.shared.cleanup = Loaded::Ready((plan, Part::ALL.to_vec()));
        assert_eq!(says(&mut page, &mut ctx, "Package cache"), "1.0 KiB");
        assert_eq!(says(&mut page, &mut ctx, "Remove now"), "3.0 KiB");
        assert!(matches!(page.key(Key::Enter, &mut ctx), Flow::Push(_)));
    }

    #[test]
    fn the_footer_names_enter_only_where_it_removes() {
        let mut ctx = Ctx::detached();
        ctx.shared.cleanup = Loaded::Ready((Plan::default(), Part::ALL.to_vec()));
        let mut page = CleanupPage::new();
        ctx.shown(&mut page);
        page.key(Key::End, &mut ctx);
        assert!(matches!(page.key(Key::Enter, &mut ctx), Flow::Stay));
        let named = |page: &CleanupPage, ctx: &Ctx| page.hints(ctx).iter().any(|h| h.0 == "⏎");
        assert!(!named(&page, &ctx));
        let (name, bytes) = (String::from("a"), 2048);
        let orphans = vec![Removed { name, bytes }];
        let plan = Plan {
            orphans,
            ..Plan::default()
        };
        ctx.shared.cleanup = Loaded::Ready((plan, Part::ALL.to_vec()));
        ctx.shown(&mut page);
        assert!(named(&page, &ctx));
    }

    #[test]
    fn the_plan_is_read_of_the_parts_taken_until_this_page_shows_every_part() {
        use Part::*;
        let mut ctx = Ctx::detached();
        assert_eq!(asked(&ctx.settings, false), [Orphans, Cache, Aur, Flatpak]);
        ctx.settings.set_cleans(Cache, false);
        ctx.settings.set_cleans(Podman, true);
        assert_eq!(asked(&ctx.settings, false), [Orphans, Aur, Flatpak, Podman]);
        assert_eq!(asked(&ctx.settings, true), Part::ALL);
        for part in Part::ALL {
            ctx.settings.set_cleans(part, false);
        }
        assert_eq!(asked(&ctx.settings, true), Part::ALL);
        // No name would ask every part, so no part is asked without the operation.
        let nothing = (Plan::default(), Vec::new());
        assert_eq!(reader(&ctx)().ok(), Some(nothing));
    }
}
