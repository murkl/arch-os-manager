//! The optional packages by what they add: which are there, and installing or removing one.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::DetailPage;
use super::run::{Builds, Job, removal_of, start};
use crate::i18n::{t, tf};
use crate::ops;
use crate::ops::features::{Feature, Features, OPTIONAL, Optional, Status, feature, package};
use crate::ui::draw::{put, wrap};
use crate::ui::icon;
use crate::ui::widgets::detail::{Act, Block, loaded};
use crate::ui::widgets::list::{List, Row};
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Page, Tone};

fn status(s: &Status) -> (String, Tone) {
    match s {
        Status::Ok(version) if version.is_empty() => (t("installed").into(), Tone::Ok),
        Status::Ok(version) => (version.clone(), Tone::Ok),
        Status::Missing => (t("not installed").into(), Tone::Muted),
        Status::Broken => (t("not working").into(), Tone::Error),
    }
}

/// The page to install or remove a package on.
pub fn open(name: &str) -> Box<dyn Page> {
    match (feature(name), package(name)) {
        (Some(feature), Some(package)) => Box::new(FeaturePage::new(feature, package.name)),
        _ => Box::new(FeaturesPage::new()),
    }
}

pub struct FeaturesPage {
    list: List<&'static str>,
}

impl FeaturesPage {
    pub fn new() -> FeaturesPage {
        FeaturesPage {
            list: List::filterable(),
        }
    }
}

/// A feature by its first package, with the packages that make it work.
fn feature_row(feature: &'static Feature, features: &Features) -> Row<&'static str> {
    let working = features.working(feature);
    let packages = || feature.packages.iter();
    let (text, tone) = if !working.is_empty() {
        (working.join(", "), Tone::Muted)
    } else if packages().any(|p| features.broken(p.name)) {
        status(&Status::Broken)
    } else {
        // Offered as soon as one of its packages is.
        let unmet: Option<Vec<_>> = packages().map(|p| features.unmet(p)).collect();
        match unmet {
            Some(why) => (t(why[0]).into(), Tone::Muted),
            None => status(&Status::Missing),
        }
    };
    let names: Vec<&str> = packages().map(|p| p.name).collect();
    Row::new(names[0], t(feature.name))
        .check(!working.is_empty())
        .detail(text, tone)
        .about(t(feature.adds))
        .found_by(names.join(" "))
}

impl Page for FeaturesPage {
    fn title(&self) -> String {
        t("Optional packages").into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        let Some(features) = loaded(&ctx.shared.features, area, buf, ctx) else {
            return;
        };
        let mut rows = Vec::new();
        for group in OPTIONAL {
            rows.push(Row::heading(""));
            rows.extend(group.iter().map(|feature| feature_row(feature, features)));
        }
        self.list.set(rows);
        self.list.draw(area, buf, ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        super::list_hints(self.list.typing())
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        self.list.key(key).flow(|name| {
            let (Some(feature), Some(features)) = (feature(name), ctx.features()) else {
                return Flow::Stay;
            };
            let likely = likely(feature, features);
            Flow::Push(Box::new(FeaturePage::new(feature, likely)))
        })
    }

    fn typing(&self) -> bool {
        self.list.typing()
    }

    fn animating(&self, ctx: &Ctx) -> bool {
        matches!(ctx.shared.features, Loaded::Loading)
    }
}

/// The package a feature is likely opened for: one to repair, else one that works, as one is
/// enough, else one to install.
fn likely(feature: &Feature, features: &Features) -> &'static str {
    let rank = |package: &&Optional| match does(package, features) {
        _ if features.broken(package.name) => 0,
        Some(Does::Install) => 2,
        Some(_) => 1,
        None => 3,
    };
    let package = feature.packages.iter().min_by_key(rank);
    package.map_or("", |package| package.name)
}

/// What Enter does with a package, none where it is not offered.
fn does(package: &Optional, features: &Features) -> Option<Does> {
    match features.status(package.name) {
        Status::Missing if features.unmet(package).is_some() => None,
        Status::Missing => Some(Does::Install),
        // One that no longer starts, as after a pacman update, can be built anew in its place.
        Status::Broken if helper(package) => Some(Does::Open),
        _ => Some(Does::Remove),
    }
}

/// Whether it is an AUR helper, which is built from its PKGBUILD in the AUR.
fn helper(package: &Optional) -> bool {
    ops::aur::helper_names().contains(&package.name)
}

fn install(package: &Optional, name: &str, ctx: &mut Ctx) -> Flow {
    let args = vec![package.name.to_string()];
    let job = match package.extension {
        // An extension is no package: the desktop area sets it up for this user.
        true => Job::new(ops::desktop::EXTENSION_INSTALL, Vec::new()),
        false => Job::new(ops::features::INSTALL, args.clone()),
    };
    let job = match helper(package) {
        true => job.builds(Builds::Named(args)),
        false => job,
    };
    Flow::Push(start(job.named(name), ctx))
}

fn remove(package: &Optional, ctx: &mut Ctx) -> Flow {
    let name: [(&str, &dyn std::fmt::Display); 1] = [("name", &package.name)];
    let job = match package.extension {
        true => Job::new(ops::desktop::EXTENSION_REMOVE, Vec::new())
            .confirm(tf("Remove {name}?\nResets its settings.", &name)),
        false => Job::new(ops::features::REMOVE, vec![package.name.into()]).removes(
            ops::features::REMOVAL,
            vec![package.name.into()],
            removal_of,
        ),
    };
    Flow::Push(start(job.named(t("Remove")), ctx))
}

/// The two ways out of an AUR helper that no longer starts.
fn repair(package: &'static Optional) -> DetailPage {
    let (text, tone) = status(&Status::Broken);
    let mut body = vec![Block::Field(t("State").into(), text, tone)];
    if let Some(note) = package.note {
        body.extend([Block::Blank, Block::Text(t(note).into(), Tone::Muted)]);
    }
    let rebuild = |ctx: &mut Ctx| install(package, t("Rebuild"), ctx);
    let acts = vec![
        Act::new(t("Rebuild"), rebuild).icon(icon::PACKAGE),
        Act::new(t("Remove"), |ctx: &mut Ctx| remove(package, ctx)).icon(icon::REMOVE),
    ];
    DetailPage::new(package.name, body, acts)
}

/// What a feature adds, and its packages.
struct FeaturePage {
    feature: &'static Feature,
    list: List<&'static str>,
    focus: Option<&'static str>,
}

impl FeaturePage {
    fn new(feature: &'static Feature, focus: &'static str) -> FeaturePage {
        FeaturePage {
            feature,
            list: List::default(),
            focus: Some(focus),
        }
    }
}

impl Page for FeaturePage {
    fn title(&self) -> String {
        t(self.feature.name).into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        let Some(features) = loaded(&ctx.shared.features, area, buf, ctx) else {
            return;
        };
        let row = |package: &Optional| {
            let state = features.status(package.name);
            let unmet = features
                .unmet(package)
                .filter(|_| *state == Status::Missing);
            let row = Row::new(package.name, package.name).check(features.ok(package.name));
            let (text, tone) = status(state);
            match (unmet, package.note) {
                (Some(why), _) => row.detail(t(why), Tone::Muted),
                (None, Some(note)) if *state == Status::Missing => {
                    row.detail(text, tone).about(t(note))
                }
                _ => row.detail(text, tone),
            }
        };
        self.list
            .set(self.feature.packages.iter().map(row).collect());
        if let Some(name) = self.focus.take() {
            self.list.focus(&name);
        }
        let mut adds = t(self.feature.adds).to_string();
        if self.feature.packages.len() > 1 {
            adds = format!("{adds} {}", t("One is enough."));
        }
        let lines = wrap(&adds, area.width.into());
        for (y, line) in (area.y..area.bottom()).zip(&lines) {
            let style = ctx.style.tone(Tone::Normal);
            put(buf, area.x, y, line, area.width, style);
        }
        let head = area.height.min(lines.len() as u16 + 1);
        let below = Rect {
            y: area.y + head,
            height: area.height - head,
            ..area
        };
        self.list.draw(below, buf, ctx);
    }

    fn hints(&self, ctx: &Ctx) -> Vec<(&'static str, Does)> {
        let chosen = self.list.selected().and_then(|row| package(row.id?));
        let does = chosen.zip(ctx.features()).and_then(|(p, f)| does(p, f));
        let choose = (self.feature.packages.len() > 1).then_some(("↑↓", Does::Choose));
        let enter = does.map(|does| ("⏎", does));
        let hints = choose.into_iter().chain(enter);
        hints.chain([("esc", Does::Back)]).collect()
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        self.list.key(key).flow(|name| {
            let (Some(package), Some(features)) = (package(name), ctx.features()) else {
                return Flow::Stay;
            };
            match does(package, features) {
                Some(Does::Install) => install(package, t("Install"), ctx),
                Some(Does::Open) => Flow::Push(Box::new(repair(package))),
                Some(_) => remove(package, ctx),
                None => Flow::Stay,
            }
        })
    }

    fn animating(&self, ctx: &Ctx) -> bool {
        matches!(ctx.shared.features, Loaded::Loading)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A desktop with GNOME where these work, and those of `broken` do not answer.
    fn with(works: &[&str], broken: &[&str]) -> Ctx {
        let mut ctx = Ctx::detached();
        let works = works.iter().map(|name| (name, Status::Ok("1-1".into())));
        let broken = broken.iter().map(|name| (name, Status::Broken));
        ctx.shared.features = Loaded::Ready(Features {
            list: works
                .chain(broken)
                .map(|(n, s)| (n.to_string(), s))
                .collect(),
            facts: ["desktop", "gnome"].map(String::from).into(),
            ..Features::default()
        });
        ctx
    }

    /// The rows a page shows, without the blank ones.
    fn rows(page: &mut dyn Page, ctx: &mut Ctx) -> Vec<String> {
        let mut buf = Buffer::empty(Rect::new(0, 0, 80, 20));
        page.draw(buf.area, &mut buf, ctx);
        // A question before a removal reads first what goes along.
        while page.animating(ctx) {
            page.done(ctx);
            buf.reset();
            page.draw(buf.area, &mut buf, ctx);
        }
        let rows = buf.content().chunks(80);
        let rows = rows.map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>());
        let rows = rows.map(|row| row.split_whitespace().collect::<Vec<_>>().join(" "));
        rows.filter(|row| !row.is_empty()).collect()
    }

    fn press(page: &mut dyn Page, keys: &[Key], ctx: &mut Ctx) -> Option<Box<dyn Page>> {
        let mut opened = None;
        for key in keys {
            if let Flow::Push(page) = page.key(*key, ctx) {
                opened = Some(page);
            }
        }
        opened
    }

    #[test]
    fn a_feature_is_there_with_any_of_its_packages_and_names_those_that_work() {
        let check = icon::CHECK;
        let mut page = FeaturesPage::new();
        let mut ctx = with(&["yay", "meld", "vim", "libnotify"], &["paru", "flatpak"]);
        let expected = [
            format!("{check} AUR yay"),
            "○ Flatpak not working".into(),
            "○ Firmware not installed".into(),
            "○ Mirrors not installed".into(),
            format!("{check} Config updates meld, vim"),
            format!("{check} Notifications libnotify"),
            "○ GNOME extension not installed".into(),
            "Builds and updates packages from the AUR.".into(),
        ];
        assert_eq!(rows(&mut page, &mut ctx), expected);
        // What is not there reads as any other, only its ring and its state are dim.
        let mut buf = Buffer::empty(Rect::new(0, 0, 80, 20));
        page.draw(buf.area, &mut buf, &mut ctx);
        let tone = |label: &str| {
            let rows: Vec<String> = (0..20)
                .map(|y| (0..80).map(|x| buf[(x, y)].symbol()).collect())
                .collect();
            let y = rows.iter().position(|row| row.contains(label)).unwrap();
            [0, 3, 79].map(|x| buf[(x, y as u16)].fg)
        };
        let [normal, muted] = [Tone::Normal, Tone::Muted].map(|t| ctx.style.tone(t).fg.unwrap());
        assert_eq!(tone("Firmware"), [muted, normal, muted]);
        // The sentence is that of the row under the cursor.
        page.key(Key::End, &mut ctx);
        let last = rows(&mut page, &mut ctx).pop().unwrap();
        assert_eq!(
            last,
            "Arch Linux Updates Indicator shows updates in the top bar."
        );
    }

    #[test]
    fn a_feature_none_of_whose_packages_fits_the_system_says_why() {
        let mut ctx = with(&[], &[]);
        ctx.shared.features = Loaded::Ready(Features::default());
        let shown = rows(&mut FeaturesPage::new(), &mut ctx);
        assert_eq!(shown[1], "○ Flatpak needs a desktop");
        assert_eq!(shown[4], "○ Config updates not installed");
        assert_eq!(shown[6], "○ GNOME extension needs GNOME");
        // Nothing is offered there, and vim is among the tools with a window.
        let mut page = open("gnome-arch-update");
        let shown = rows(&mut *page, &mut ctx);
        assert_eq!(shown[1..], ["○ gnome-arch-update needs GNOME"]);
        assert_eq!(page.hints(&ctx), [("esc", Does::Back)]);
        assert!(press(&mut *page, &[Key::Enter], &mut ctx).is_none());
        let mut list = FeaturesPage::new();
        rows(&mut list, &mut ctx);
        let keys = [Key::Down, Key::Down, Key::Down, Key::Down, Key::Enter];
        let mut tools = press(&mut list, &keys, &mut ctx).unwrap();
        let shown = rows(&mut *tools, &mut ctx);
        assert_eq!(shown.last().unwrap(), "Runs in the terminal.");
    }

    #[test]
    fn the_filter_finds_a_feature_by_a_package_that_is_not_there() {
        let mut ctx = with(&["paru"], &[]);
        for (typed, found) in [("yay", "AUR paru"), ("kdiff3", "Config updates")] {
            let mut page = FeaturesPage::new();
            rows(&mut page, &mut ctx);
            page.key(Key::Char('f'), &mut ctx);
            typed
                .chars()
                .for_each(|c| drop(page.key(Key::Char(c), &mut ctx)));
            let shown = rows(&mut page, &mut ctx);
            assert_eq!(shown.len(), 3, "{shown:?}");
            assert!(shown[1].contains(found), "{shown:?}");
        }
    }

    #[test]
    fn a_feature_opens_on_the_package_to_repair_else_one_that_works_else_the_one_to_install() {
        let on = |does| vec![("↑↓", Does::Choose), ("⏎", does), ("esc", Does::Back)];
        for (works, broken, does, note) in [
            (&[][..], &[][..], Does::Install, true),
            (&["yay"], &[], Does::Remove, false),
            (&["paru", "yay"], &[], Does::Remove, false),
            (&["paru"], &["yay"], Does::Open, false),
            (&[], &["yay"], Does::Open, false),
        ] {
            let mut ctx = with(works, broken);
            let mut list = FeaturesPage::new();
            rows(&mut list, &mut ctx);
            let mut page = press(&mut list, &[Key::Enter], &mut ctx).unwrap();
            assert_eq!(page.title(), "AUR");
            let shown = rows(&mut *page, &mut ctx);
            assert!(
                shown[0].ends_with("from the AUR. One is enough."),
                "{shown:?}"
            );
            assert_eq!(page.hints(&ctx), on(does), "{works:?} {broken:?}");
            assert_eq!(shown[shown.len() - 1].contains("base-devel"), note);
        }
    }

    #[test]
    fn enter_does_what_the_footer_says_and_asks_before_it_removes() {
        let mut ctx = with(&["fwupd", "gnome-arch-update"], &["flatpak"]);
        for (name, package) in [
            ("fwupd", true),
            ("flatpak", true),
            ("gnome-arch-update", false),
        ] {
            let mut page = open(name);
            rows(&mut *page, &mut ctx);
            assert_eq!(page.hints(&ctx), [("⏎", Does::Remove), ("esc", Does::Back)]);
            let mut asked = press(&mut *page, &[Key::Enter], &mut ctx).unwrap();
            assert_eq!(asked.title(), "Remove");
            // Of a package it is read first what goes, which fails here.
            let alone = [("esc", Does::Back)];
            assert_eq!(asked.hints(&ctx) == alone, package);
            let shown = rows(&mut *asked, &mut ctx).concat();
            assert_eq!(asked.hints(&ctx) == alone, package);
            let question = format!("Remove {name}?Resets its settings.");
            assert_eq!(shown.contains(&question), !package, "{shown}");
        }
        let mut page = open("reflector");
        let shown = rows(&mut *page, &mut ctx);
        assert_eq!(shown[1], "○ reflector not installed");
        assert_eq!(shown[2], "Runs weekly. Country from the time zone.");
        assert_eq!(page.hints(&ctx)[0], ("⏎", Does::Install));
        let run = press(&mut *page, &[Key::Enter], &mut ctx).unwrap();
        assert_eq!(run.title(), "Install");
    }

    #[test]
    fn a_helper_that_no_longer_starts_is_rebuilt_or_removed() {
        let mut ctx = with(&[], &["paru"]);
        let mut page = open("paru");
        assert_eq!(rows(&mut *page, &mut ctx)[1], "○ paru not working");
        let mut both = press(&mut *page, &[Key::Enter], &mut ctx).unwrap();
        assert_eq!(both.title(), "paru");
        let shown = rows(&mut *both, &mut ctx);
        assert!(shown.concat().contains("Installs git and base-devel."));
        assert!(shown[shown.len() - 2].ends_with("Rebuild"), "{shown:?}");
        let asked = press(&mut *both, &[Key::Down, Key::Enter], &mut ctx).unwrap();
        assert_eq!(asked.title(), "Remove");
        assert_eq!(asked.hints(&ctx), [("esc", Does::Back)]);
    }

    #[test]
    fn what_is_known_before_an_installation_shows_only_then() {
        for package in ops::features::packages() {
            let Some(note) = package.note else {
                continue;
            };
            let shows = |ctx: &mut Ctx| rows(&mut *open(package.name), ctx).concat().contains(note);
            assert!(shows(&mut with(&[], &[])), "{}", package.name);
            assert!(!shows(&mut with(&[package.name], &[])), "{}", package.name);
        }
        // Also where a single row is left.
        let mut buf = Buffer::empty(Rect::new(0, 0, 60, 5));
        open("yay").draw(buf.area, &mut buf, &mut with(&[], &[]));
        let shown: String = buf.content().iter().map(|cell| cell.symbol()).collect();
        assert!(
            shown.contains("yay") && shown.contains("base-devel"),
            "{shown}"
        );
    }
}
