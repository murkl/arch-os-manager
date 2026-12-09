//! Settings: what is written to settings.yaml, and what follows from it on the system.

pub(crate) mod screening;

use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::features::FeaturesPage;
use crate::i18n::{self, Lang, t, tf};
use crate::script::{self, Failure, op};
use crate::settings::{AUR_HELPERS, DIFF_TOOLS, NOTIFY, OUTPUT, STATUS};
use crate::ui::detail::{Block, Detail};
use crate::ui::draw::{cut, put};
use crate::ui::fetch::Task;
use crate::ui::icon;
use crate::ui::list::{Lead, List, Picked, Row, draw_row};
use crate::ui::target::{SETTINGS, Target};
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Nav, Page, Style, Tone};

pub struct SettingsPage {
    list: List<Target>,
    focus: Option<Target>,
    /// The app menu entry is being put in place. Its row waits and takes no press.
    applying: Option<(Instant, Task<Result<crate::integration::Applied, Failure>>)>,
    /// Why the last switch could not be put in place.
    failed: Option<String>,
}

impl SettingsPage {
    pub fn new(focus: Option<Target>) -> SettingsPage {
        SettingsPage {
            list: List::filterable(),
            focus,
            applying: None,
            failed: None,
        }
    }

    fn value(&self, target: Target, ctx: &Ctx) -> (String, Tone, bool) {
        if matches!(target, Target::Notifications | Target::Desktop)
            && let Some(why) = target.lacks(ctx)
        {
            return (t(why).to_string(), Tone::Muted, true);
        }
        match target {
            Target::Language => (i18n::current().name().into(), Tone::Muted, false),
            Target::Theme => (ctx.theme().name.clone(), Tone::Muted, false),
            Target::Usage => {
                let (text, tone) = on_off(ctx.settings.usage.unwrap_or(true));
                (text.into(), tone, false)
            }
            Target::Status => (
                status_label(ctx.settings.status()).0.into(),
                Tone::Muted,
                false,
            ),
            Target::AurHelper | Target::DiffTool => {
                let (value, chosen) = match target {
                    Target::AurHelper => (script::aur(), &ctx.settings.aur_helper),
                    _ => (ctx.diff_tool().map(str::to_string), &ctx.settings.diff_tool),
                };
                let value = value.unwrap_or_else(|| t("none").into());
                let text = if chosen.is_none() {
                    tf("{name}, automatic", &[("name", &value)])
                } else {
                    value
                };
                (text, Tone::Muted, false)
            }
            Target::Output => (
                output_label(ctx.settings.output()).0.into(),
                Tone::Muted,
                false,
            ),
            Target::Flatpak => {
                let (text, tone) = on_off(ctx.settings.flatpak.unwrap_or(true));
                (text.into(), tone, false)
            }
            Target::AurScreening => {
                let (text, tone) = on_off(ctx.settings.aur_screening);
                (text.into(), tone, false)
            }
            Target::AurReview => {
                let (text, tone) = on_off(ctx.settings.aur_review.unwrap_or(true));
                (text.into(), tone, false)
            }
            Target::Notifications => {
                let missing = ctx.features().is_some() && !ctx.available(op::DESKTOP_NOTIFY);
                if missing {
                    (
                        tf("needs {package}", &[("package", &"libnotify")]),
                        Tone::Muted,
                        true,
                    )
                } else {
                    let every = ctx.settings.notify();
                    let tone = if every == "off" {
                        Tone::Muted
                    } else {
                        Tone::Ok
                    };
                    (label(every).into(), tone, false)
                }
            }
            Target::Desktop
                if self
                    .applying
                    .as_ref()
                    .is_some_and(|(since, _)| ctx.waited(*since)) =>
            {
                ctx.loading()
            }
            Target::Desktop => {
                let (text, tone) = on_off(ctx.settings.app_menu.unwrap_or(true));
                (text.into(), tone, false)
            }
            Target::Features => match &ctx.shared.features {
                Loaded::Ready(f) => {
                    let ok = f.list.iter().filter(|(p, _)| f.ok(p)).count();
                    (format!("{ok}/{}", f.list.len()), Tone::Muted, false)
                }
                Loaded::Loading => ctx.loading(),
                _ => (t("unknown").into(), Tone::Muted, false),
            },
            _ => (String::new(), Tone::Muted, false),
        }
    }

    /// Flips the app menu entry in settings.yaml and puts it in place to match.
    fn toggle(&mut self, ctx: &mut Ctx) {
        if self.applying.is_some() {
            return;
        }
        crate::settings::flip(&mut ctx.settings.app_menu);
        ctx.save_settings();
        let Some(features) = ctx.features().cloned() else {
            return;
        };
        let settings = ctx.settings.clone();
        self.failed = None;
        let task = Task::start(ctx, move || {
            crate::ui::fetch::ordered(move || crate::integration::apply(&settings, &features))
        });
        self.applying = Some((Instant::now(), task));
    }
}

fn on_off(on: bool) -> (&'static str, Tone) {
    match on {
        true => (t("on"), Tone::Ok),
        false => (t("off"), Tone::Muted),
    }
}

/// What an interval of `NOTIFY` says in a sentence.
fn label(every: &str) -> &'static str {
    match every {
        "hourly" => t("every hour"),
        "daily" => t("every day"),
        "weekly" => t("every week"),
        _ => t("off"),
    }
}

/// What a choice of `STATUS` is called, and what it shows.
fn status_label(shown: &str) -> (&'static str, &'static str) {
    match shown {
        "important" => (t("Important"), t("updates, warnings and errors")),
        "none" => (t("Off"), ""),
        _ => (t("All"), ""),
    }
}

/// What a way of `OUTPUT` is called, and what it does.
fn output_label(way: &str) -> (&'static str, &'static str) {
    match way {
        "verbose" => (t("Verbose"), t("terminal, every command and prompt")),
        _ => (t("Compact"), t("progress, prompts as dialogs")),
    }
}

impl Page for SettingsPage {
    fn title(&self) -> String {
        t("Settings").into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        // Flatpak's row only once Flatpak is known to be installed, the review's only with an AUR
        // helper.
        let flatpak = ctx.features().is_some_and(|f| f.ok("flatpak"));
        let aur = script::aur().is_some();
        let shown = |t: Target| match t {
            Target::Flatpak => flatpak,
            Target::AurReview | Target::AurScreening => aur,
            _ => true,
        };
        let mut rows = Vec::new();
        for (heading, group) in [t("Appearance"), t("System"), ""].into_iter().zip(SETTINGS) {
            rows.push(Row::heading(heading));
            for &target in group.iter().filter(|t| shown(**t)) {
                let (detail, tone, dim) = self.value(target, ctx);
                rows.push(
                    Row::new(target, target.label())
                        .icon(target.icon(), Tone::Normal)
                        .detail(detail, tone)
                        .dim(dim),
                );
            }
        }
        // A row still to come keeps the focus waiting.
        let focus = self.focus.filter(|t| rows.iter().any(|r| r.id == Some(*t)));
        self.list.set(rows);
        if let Some(target) = focus {
            self.focus = None;
            self.list.focus(&target);
        }
        let unsaved = ctx
            .settings_unsaved
            .as_ref()
            .map(|e| tf("settings.yaml not saved: {error}", &[("error", e)]));
        let error = self.failed.clone().or(unsaved);
        let room = Rect {
            height: area
                .height
                .saturating_sub(if error.is_some() { 2 } else { 0 }),
            ..area
        };
        let drawn = self.list.draw(room, buf, ctx);
        if let Some(e) = error.filter(|_| area.y + drawn + 1 < area.bottom()) {
            let width = area.width.saturating_sub(2);
            let e = cut(&e, width.into(), ctx.style.glyphs.ellipsis);
            put(
                buf,
                area.x + 2,
                area.y + drawn + 1,
                &e,
                width,
                ctx.style.tone(Tone::Error),
            );
        }
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        super::list_hints(self.list.typing())
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        let target = match self.list.key(key) {
            Picked::Open(target) => target,
            Picked::Used => return Flow::Stay,
            Picked::Ignored => return Flow::Ignored,
        };
        match target {
            t @ (Target::Language
            | Target::Theme
            | Target::AurHelper
            | Target::DiffTool
            | Target::Output
            | Target::Status) => Flow::Push(choice(t, ctx)),
            Target::Notifications | Target::Desktop if target.lacks(ctx).is_some() => Flow::Stay,
            Target::Notifications
                if ctx.features().is_some() && !ctx.available(op::DESKTOP_NOTIFY) =>
            {
                Flow::Push(Box::new(FeaturesPage::new(Some("libnotify".into()))))
            }
            Target::Notifications => Flow::Push(choice(Target::Notifications, ctx)),
            Target::Desktop => {
                self.toggle(ctx);
                Flow::Stay
            }
            Target::Usage => {
                crate::settings::flip(&mut ctx.settings.usage);
                ctx.save_settings();
                Flow::Stay
            }
            // The check, the update and the notification follow at once.
            Target::Flatpak => {
                crate::settings::flip(&mut ctx.settings.flatpak);
                script::configure(&ctx.settings, ctx.features());
                ctx.reload();
                ctx.save_settings();
                Flow::Stay
            }
            Target::AurScreening => Flow::Push(screening::open()),
            Target::AurReview => {
                crate::settings::flip(&mut ctx.settings.aur_review);
                script::configure(&ctx.settings, ctx.features());
                ctx.save_settings();
                Flow::Stay
            }
            Target::Features => Flow::Push(Box::new(FeaturesPage::new(None))),
            Target::About => Flow::Push(Box::new(AboutPage::new())),
            _ => Flow::Stay,
        }
    }

    fn done(&mut self, _: &mut Ctx) -> Flow {
        if let Some(result) = self.applying.as_mut().and_then(|(_, task)| task.take()) {
            self.applying = None;
            self.failed = result
                .err()
                .map(|f| format!("{}: {}", f.headline(), f.detail));
        }
        Flow::Stay
    }

    fn typing(&self) -> bool {
        self.list.typing()
    }

    fn animating(&self, ctx: &Ctx) -> bool {
        self.applying.is_some() || matches!(ctx.shared.features, Loaded::Loading)
    }
}

/// A choice among a few values, opening on the current one.
pub struct ChoicePage {
    target: Target,
    list: List<String>,
    /// The value in use, which choosing again changes nothing about.
    current: String,
    /// The theme as it was, for leaving a preview without choosing.
    before: Option<Style>,
}

pub fn choice(target: Target, ctx: &mut Ctx) -> Box<dyn Page> {
    let (rows, current): (Vec<Row<String>>, String) = match target {
        Target::Language => (
            Lang::ALL
                .iter()
                .map(|l| Row::new(l.code().to_string(), l.name()))
                .collect(),
            i18n::current().code().into(),
        ),
        Target::Theme => (
            ctx.themes
                .iter()
                .map(|th| Row::new(th.id.clone(), th.name.clone()))
                .collect(),
            ctx.theme().id.clone(),
        ),
        Target::Notifications => (
            NOTIFY
                .iter()
                .map(|every| Row::new(every.to_string(), label(every)))
                .collect(),
            ctx.settings.notify().into(),
        ),
        Target::Output => (
            OUTPUT
                .iter()
                .map(|way| {
                    let (name, does) = output_label(way);
                    Row::new(way.to_string(), name).detail(does, Tone::Muted)
                })
                .collect(),
            ctx.settings.output().into(),
        ),
        Target::Status => (
            STATUS
                .iter()
                .map(|shown| {
                    let (name, does) = status_label(shown);
                    Row::new(shown.to_string(), name).detail(does, Tone::Muted)
                })
                .collect(),
            ctx.settings.status().into(),
        ),
        _ => {
            let (tools, automatic, chosen) = match target {
                Target::DiffTool => (
                    &DIFF_TOOLS[..],
                    t("first installed"),
                    &ctx.settings.diff_tool,
                ),
                _ => (
                    &AUR_HELPERS[..],
                    t("paru, else yay"),
                    &ctx.settings.aur_helper,
                ),
            };
            let installed = |h: &str| ctx.features().is_some_and(|f| f.ok(h));
            let broken = |h: &str| ctx.features().is_some_and(|f| f.broken(h));
            let mut rows =
                vec![Row::new("auto".to_string(), t("Automatic")).detail(automatic, Tone::Muted)];
            rows.extend(tools.iter().map(|h| {
                let (text, tone) = if installed(h) {
                    (t("installed"), Tone::Ok)
                } else if broken(h) {
                    (t("not working"), Tone::Error)
                } else {
                    (t("not installed"), Tone::Muted)
                };
                Row::new(h.to_string(), *h)
                    .detail(text, tone)
                    .dim(!installed(h))
            }));
            if target == Target::AurHelper {
                rows.push(Row::new("none".to_string(), t("None")).detail(t("no AUR"), Tone::Muted));
            }
            (rows, chosen.clone().unwrap_or_else(|| "auto".into()))
        }
    };
    let rows = rows
        .into_iter()
        .map(|r| {
            // The console has no icons, so the value in use takes the mark there.
            match r.id.as_deref() == Some(current.as_str()) {
                true if ctx.style.glyphs.icons => r.icon(crate::ui::icon::CHECK, Tone::Accent),
                true => Row {
                    lead: crate::ui::list::Lead::Mark,
                    ..r
                },
                false => r.icon("", Tone::Accent),
            }
        })
        .collect();
    let mut list = List::new(rows);
    list.focus(&current);
    let before = (target == Target::Theme).then_some(ctx.style);
    Box::new(ChoicePage {
        target,
        list,
        current,
        before,
    })
}

impl ChoicePage {
    fn apply(&self, id: &str, ctx: &mut Ctx) {
        if id == self.current {
            return;
        }
        match self.target {
            Target::Language => {
                ctx.settings.language = Some(id.to_string());
                i18n::set(Lang::from_code(id).unwrap_or(Lang::En));
            }
            Target::Theme => ctx.settings.theme = Some(id.to_string()),
            // The timer follows at the reading, which puts it in place after the packages.
            Target::Notifications => {
                ctx.settings.notify = (id != NOTIFY[0]).then(|| id.to_string());
                ctx.reload();
            }
            Target::Output => {
                ctx.settings.output = (id != OUTPUT[0]).then(|| id.to_string());
            }
            Target::Status => ctx.settings.status = (id != STATUS[0]).then(|| id.to_string()),
            Target::DiffTool => ctx.settings.diff_tool = (id != "auto").then(|| id.to_string()),
            _ => {
                ctx.settings.aur_helper = (id != "auto").then(|| id.to_string());
                ctx.reload();
            }
        }
        script::configure(&ctx.settings, ctx.features());
        ctx.save_settings();
    }

    fn preview(&self, ctx: &mut Ctx) {
        if self.target == Target::Theme
            && let Some(id) = self.list.selected().and_then(|r| r.id.as_deref())
            && let Some(theme) = ctx.themes.iter().find(|th| th.id == id)
        {
            ctx.style = Style::new(&theme.colors, ctx.console);
        }
    }
}

impl Page for ChoicePage {
    fn title(&self) -> String {
        self.target.label().into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        self.list.draw(area, buf, ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        vec![("↑↓", Does::Choose), ("⏎", Does::Use), ("esc", Does::Back)]
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        match self.list.key(key) {
            // What is not installed is offered for installing.
            Picked::Open(id) if self.list.selected().is_some_and(|r| r.dim) => {
                Flow::Replace(Box::new(FeaturesPage::new(Some(id))))
            }
            Picked::Open(id) => {
                self.apply(&id, ctx);
                Flow::Pop
            }
            Picked::Used => {
                self.preview(ctx);
                Flow::Stay
            }
            // Leaving without a choice takes the preview back. Another key changes nothing.
            Picked::Ignored => {
                if matches!(key.nav(false), Some(Nav::Back | Nav::Quit))
                    && let Some(style) = self.before
                {
                    ctx.style = style;
                }
                Flow::Ignored
            }
        }
    }

    fn typing(&self) -> bool {
        self.list.typing()
    }
}

pub struct AboutPage {
    detail: Detail,
}

impl AboutPage {
    pub fn new() -> AboutPage {
        AboutPage {
            detail: Detail::default(),
        }
    }
}

impl Page for AboutPage {
    fn title(&self) -> String {
        t("About").into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        use crate::paths;
        let lead = |icon| Lead::Icon(icon, Tone::Muted);
        let fact = |icon, label: &str, value: String| Block::Fact(lead(icon), label.into(), value);
        let mut body = vec![Block::Heading(t("System").into())];
        if let Some(sys) = ctx.shared.system.ready() {
            body.push(fact(icon::KERNEL, t("Kernel"), sys.kernel.clone()));
            if let Some(desktop) = &sys.desktop {
                let session = sys.session.as_deref().map(|kind| {
                    let mut kind = kind.to_string();
                    kind[..1].make_ascii_uppercase();
                    format!(" {} {kind}", ctx.style.glyphs.separator)
                });
                body.push(fact(
                    icon::DESKTOP,
                    t("Desktop"),
                    format!("{desktop}{}", session.unwrap_or_default()),
                ));
            }
            body.push(fact(icon::PACKAGE, "Pacman", sys.pacman.clone()));
            if let Some(booted) = sys.booted {
                let local = booted.to_zoned_datetime(crate::data::zone().clone());
                body.push(fact(
                    icon::BOOT,
                    t("Booted"),
                    local.strftime("%Y-%m-%d %H:%M").to_string(),
                ));
            }
        }
        // The paths name their files, so they stand without labels.
        body.extend([Block::Blank, Block::Heading(t("Files").into())]);
        body.extend(
            [
                (icon::SETTINGS, paths::settings()),
                (icon::THEME, paths::themes()),
                (icon::LOG, paths::log()),
            ]
            .map(|(icon, p)| Block::Note(lead(icon), paths::shown(&p), Tone::Normal)),
        );
        // The command line as --help prints it.
        let (title, rows) = crate::cli::commands();
        body.extend([Block::Blank, Block::Heading(title.into())]);
        body.extend(
            rows.into_iter()
                .map(|(arg, what)| Block::Field(arg.into(), what, Tone::Normal)),
        );
        if let Some(e) = &ctx.settings_error {
            body.push(Block::Blank);
            body.push(Block::Text(
                tf("settings.yaml ignored: {error}", &[("error", e)]),
                Tone::Warn,
            ));
        }
        for e in &ctx.theme_errors {
            body.push(Block::Text(
                tf("Theme skipped: {error}", &[("error", e)]),
                Tone::Warn,
            ));
        }
        self.detail.set(body, Vec::new());
        // The project closes the page, a blank line above it.
        let project = env!("CARGO_PKG_REPOSITORY").trim_start_matches("https://");
        let body = Rect {
            height: area.height.saturating_sub(2),
            ..area
        };
        self.detail.draw(body, buf, ctx);
        if area.height > 2 {
            let lead = (lead(icon::PROJECT), ctx.style.glyphs.icons);
            let label = [(project, ctx.style.tone(Tone::Muted))];
            let y = area.bottom() - 1;
            draw_row(buf, area, y, lead, &label, (&[], false), ctx);
        }
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        self.detail.hints()
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        self.detail.key(key, ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The optional packages show the spinner until they are probed, and the page draws meanwhile.
    #[test]
    fn the_optional_packages_show_the_spinner_until_they_are_probed() {
        let (mut app, _) = crate::ui::app::tests::app();
        let page = SettingsPage::new(None);
        let frames = app.ctx.style.glyphs.spinner;
        app.ctx.shared.features = Loaded::Loading;
        let (text, tone, _) = page.value(Target::Features, &app.ctx);
        assert!(frames.contains(&text.as_str()) && tone == Tone::Accent);
        assert!(page.animating(&app.ctx));
        app.ctx.shared.features = Loaded::Failed(Failure::new(op::FEATURES_PROBE, "x"));
        let (text, ..) = page.value(Target::Features, &app.ctx);
        assert!(
            !frames.contains(&text.as_str()) && !page.animating(&app.ctx),
            "{text}"
        );
        crate::ui::app::tests::example(&mut app);
        let (text, ..) = page.value(Target::Features, &app.ctx);
        assert!(!frames.contains(&text.as_str()));
        assert!(!page.animating(&app.ctx));
    }

    /// Each name once on the page: the version stays in the footer. The command line stands as
    /// --help prints it.
    #[test]
    fn the_about_page_names_each_thing_once() {
        let (mut app, mut term) = crate::ui::app::tests::app();
        crate::ui::app::tests::example(&mut app);
        crate::ui::app::tests::open(&mut app, Box::new(AboutPage::new()));
        let shown = crate::ui::app::tests::screen(&mut app, &mut term);
        assert_eq!(shown.matches(crate::version()).count(), 1, "{shown}");
        assert!(!shown.contains("https://"), "{shown}");
        // What a row says wraps under itself, so it reads joined, word by word.
        let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let (title, rows) = crate::cli::commands();
        let mut rest = words(&shown);
        rest = rest
            .split_once(&format!(" {title} "))
            .map_or("", |(_, r)| r)
            .into();
        for (arg, what) in rows {
            let row = words(&format!("{arg} {what}"));
            assert!(rest.starts_with(&row), "{arg}: {shown}");
            rest = rest[row.len()..].trim_start().into();
        }
        let lines: Vec<&str> = shown
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        assert_eq!(
            lines[lines.len() - 2],
            format!("{}  github.com/murkl/arch-os-manager", icon::PROJECT),
            "{shown}"
        );
    }

    #[test]
    fn only_the_app_menu_entry_waits_while_it_is_put_in_place() {
        let (app, _) = crate::ui::app::tests::app();
        let mut page = SettingsPage::new(None);
        page.applying = Some((Instant::now(), Task::pending()));
        let spinning = |target| {
            let (text, ..) = page.value(target, &app.ctx);
            app.ctx.style.glyphs.spinner.contains(&text.as_str())
        };
        assert!(spinning(Target::Desktop));
        assert!(!spinning(Target::Notifications));
    }

    /// With an AUR helper the review's row shows, on by default, and its switch is stored.
    #[test]
    fn the_aur_review_is_on_until_switched_off() {
        use crate::ui::app::tests::{app, open, press, screen};
        let (mut app, mut term) = app();
        script::set_aur(Some("paru"));
        for page in Target::AurReview.open(&mut app.ctx) {
            open(&mut app, page);
        }
        let shown = screen(&mut app, &mut term);
        let row = shown.lines().find(|l| l.contains("AUR review"));
        assert!(row.is_some_and(|r| r.ends_with("on")), "{shown}");
        press(&mut app, &[Key::Enter]);
        assert_eq!(app.ctx.settings.aur_review, Some(false));
        let shown = screen(&mut app, &mut term);
        let row = shown.lines().find(|l| l.contains("AUR review"));
        assert!(row.is_some_and(|r| r.ends_with("off")), "{shown}");
    }

    /// A helper that no longer starts says so where the helper is chosen.
    #[test]
    fn a_helper_that_no_longer_starts_says_so_in_the_choice() {
        use crate::ui::app::tests::{app, open, screen};
        let (mut app, mut term) = app();
        app.ctx.shared.features = Loaded::Ready(crate::data::features::Features::parse(
            "paru\tbroken\nyay\tmissing\n",
        ));
        let page = choice(Target::AurHelper, &mut app.ctx);
        open(&mut app, page);
        let shown = screen(&mut app, &mut term);
        let row = |name: &str| {
            let row = shown.lines().find(|l| l.trim_start().starts_with(name));
            row.unwrap_or_default()
        };
        assert!(row("paru").ends_with("not working"), "{shown}");
        assert!(row("yay").ends_with("not installed"), "{shown}");
    }

    /// A helper not installed is offered for installing, and the one in use stays.
    #[test]
    fn a_helper_not_installed_is_installed_first_and_the_value_in_use_reads_nothing_anew() {
        use crate::ui::app::tests::{app, open, press, screen};
        let (mut app, mut term) = app();
        app.ctx.shared.features = Loaded::Ready(crate::data::features::Features::parse(
            "paru\tok\t2\nyay\tmissing\n",
        ));
        let page = choice(Target::AurHelper, &mut app.ctx);
        open(&mut app, page);
        press(&mut app, &[Key::Enter]);
        assert!(!app.ctx.busy(), "automatic chosen again");
        let page = choice(Target::AurHelper, &mut app.ctx);
        open(&mut app, page);
        press(&mut app, &[Key::Down, Key::Down, Key::Enter]);
        assert_eq!(app.ctx.settings.aur_helper, None);
        let shown = screen(&mut app, &mut term);
        assert!(shown.contains("Optional packages"), "{shown}");
    }

    /// The diff tool chosen is stored, out of the ones there are and with no way to go without.
    #[test]
    fn the_diff_tool_chosen_is_stored() {
        use crate::ui::app::tests::{app, open, press, screen};
        let (mut app, mut term) = app();
        app.ctx.shared.features = Loaded::Ready(crate::data::features::Features::parse(
            "paru\tok\t2\nmeld\tok\t3.22-1\nkdiff3\tmissing\nvim\tok\t9.1-1\n",
        ));
        let page = choice(Target::DiffTool, &mut app.ctx);
        open(&mut app, page);
        let shown = screen(&mut app, &mut term);
        let row = |name: &str| {
            let row = shown.lines().find(|l| l.trim_start().contains(name));
            row.unwrap_or_default()
        };
        assert!(row("Automatic").ends_with("first installed"), "{shown}");
        assert!(row("kdiff3").ends_with("not installed"), "{shown}");
        assert!(!shown.contains("None"), "{shown}");
        press(&mut app, &[Key::Down, Key::Down, Key::Down, Key::Enter]);
        assert_eq!(app.ctx.settings.diff_tool.as_deref(), Some("vim"));
    }

    /// What the system does not offer opens from nowhere, the search and the command line included.
    #[test]
    fn a_setting_the_system_lacks_opens_no_choice() {
        let (mut app, _) = crate::ui::app::tests::app();
        app.ctx.shared.features =
            Loaded::Ready(crate::data::features::Features::parse("paru\tmissing\n"));
        assert_eq!(Target::Notifications.open(&mut app.ctx).len(), 1);
        script::set_aur(None);
        let pages = Target::AurReview.open(&mut app.ctx);
        assert_eq!(pages[0].title(), "Optional packages");
    }

    /// Without icons the value in use still stands out, and nothing is drawn under a page
    /// too low for it.
    #[test]
    fn the_value_in_use_is_marked_on_the_console_too() {
        use crate::ui::app::tests::{app, open, screen};
        let (mut app, mut term) = app();
        let colors = app.ctx.theme().colors;
        app.ctx.style = Style::new(&colors, true);
        let page = choice(Target::Output, &mut app.ctx);
        open(&mut app, page);
        let shown = screen(&mut app, &mut term);
        let row = shown.lines().find(|l| l.contains("Compact"));
        assert!(row.is_some_and(|r| r.contains('+')), "{shown}");
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 9));
        let area = Rect::new(0, 0, 40, 3);
        crate::ui::draw::waiting(&mut buf, area, "Title", Some("step"), None, &app.ctx);
        let below: String = (3..9)
            .flat_map(|y| (0..40).map(move |x| (x, y)))
            .map(|at| buf[at].symbol().to_string())
            .collect();
        assert_eq!(below.trim(), "");
    }

    /// Flatpak's row shows only where Flatpak is there. Its switch is stored and the updates read
    /// anew.
    #[test]
    fn flatpak_updates_switch_only_where_it_is_there() {
        use crate::ui::app::tests::{app, example, open, press, screen};
        let (mut app, mut term) = app();
        for page in Target::Settings.open(&mut app.ctx) {
            open(&mut app, page);
        }
        let shown = screen(&mut app, &mut term);
        assert!(!shown.contains("Flatpak"), "not before the probe: {shown}");
        example(&mut app);
        let shown = screen(&mut app, &mut term);
        let row = shown.lines().find(|l| l.contains("Flatpak"));
        assert!(row.is_some_and(|r| r.ends_with("on")), "{shown}");
        for page in Target::Flatpak.open(&mut app.ctx) {
            open(&mut app, page);
        }
        screen(&mut app, &mut term);
        press(&mut app, &[Key::Enter]);
        assert_eq!(app.ctx.settings.flatpak, Some(false));
        assert!(app.ctx.busy(), "the updates are read anew");
        let shown = screen(&mut app, &mut term);
        let row = shown.lines().find(|l| l.contains("Flatpak"));
        assert!(row.is_some_and(|r| r.ends_with("off")), "{shown}");
        app.ctx.shared.features =
            Loaded::Ready(crate::data::features::Features::parse("flatpak\tmissing\n"));
        assert!(!screen(&mut app, &mut term).contains("Flatpak"));
        let pages = Target::Flatpak.open(&mut app.ctx);
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].title(), "Optional packages");
    }

    #[test]
    fn the_notification_is_chosen_from_a_list_and_hourly_is_the_default() {
        use crate::ui::app::tests::{app, open, press, screen};
        let (mut app, mut term) = app();
        for page in Target::Notifications.open(&mut app.ctx) {
            open(&mut app, page);
        }
        let shown = screen(&mut app, &mut term);
        assert!(
            shown.contains("every hour") && shown.contains("every week") && shown.contains("off"),
            "{shown}"
        );
        press(&mut app, &[Key::Down, Key::Enter]);
        assert_eq!(app.ctx.settings.notify.as_deref(), Some("daily"));
        assert!(app.ctx.busy(), "the timer follows at the reading");
        let shown = screen(&mut app, &mut term);
        let row = shown.lines().find(|l| l.contains("Update notification"));
        assert!(row.is_some_and(|r| r.ends_with("every day")), "{shown}");
        for page in Target::Notifications.open(&mut app.ctx) {
            open(&mut app, page);
        }
        screen(&mut app, &mut term);
        press(&mut app, &[Key::Up, Key::Enter]);
        assert_eq!(app.ctx.settings.notify, None);
    }

    /// The scripts follow the choice at once.
    #[test]
    fn the_output_is_chosen_from_a_list_and_compact_is_the_default() {
        use crate::ui::app::tests::{app, open, press, screen};
        let (mut app, mut term) = app();
        for page in Target::Output.open(&mut app.ctx) {
            open(&mut app, page);
        }
        let shown = screen(&mut app, &mut term);
        assert!(
            shown.contains("Compact") && shown.contains("every command and prompt"),
            "{shown}"
        );
        press(&mut app, &[Key::Down, Key::Enter]);
        assert_eq!(app.ctx.settings.output.as_deref(), Some("verbose"));
        assert!(script::terminal());
        let shown = screen(&mut app, &mut term);
        let row = shown.lines().find(|l| l.contains("Output"));
        assert!(row.is_some_and(|r| r.ends_with("Verbose")), "{shown}");
        for page in Target::Output.open(&mut app.ctx) {
            open(&mut app, page);
        }
        screen(&mut app, &mut term);
        press(&mut app, &[Key::Up, Key::Enter]);
        assert_eq!(app.ctx.settings.output, None);
        assert!(!script::terminal());
    }

    #[test]
    fn a_theme_stays_in_preview_until_the_page_is_left() {
        use crate::ui::app::tests::{app, open, press, screen};
        let (mut app, mut term) = app();
        let before = app.ctx.style;
        for page in Target::Theme.open(&mut app.ctx) {
            open(&mut app, page);
        }
        screen(&mut app, &mut term);
        press(&mut app, &[Key::Down]);
        let preview = app.ctx.style;
        assert_ne!(preview.background, before.background);
        press(&mut app, &[Key::Char('x')]);
        assert_eq!(
            app.ctx.style.background, preview.background,
            "x is no way out"
        );
        press(&mut app, &[Key::Esc]);
        assert_eq!(app.ctx.style.background, before.background);
    }

    #[test]
    fn the_usage_switch_takes_the_row_off_the_start_page_and_back() {
        use crate::ui::app::tests::{app, open, press, screen};
        let (mut app, mut term) = app();
        app.ctx.usage = Some(crate::data::usage::Usage {
            cpu: Some(0.2),
            memory: Some(0.3),
            disk: Some(0.4),
        });
        assert!(screen(&mut app, &mut term).contains("CPU"));
        for page in Target::Usage.open(&mut app.ctx) {
            open(&mut app, page);
        }
        screen(&mut app, &mut term);
        press(&mut app, &[Key::Enter]);
        assert_eq!(app.ctx.settings.usage, Some(false));
        let shown = screen(&mut app, &mut term);
        let row = shown.lines().find(|l| l.contains("System usage"));
        assert!(row.is_some_and(|r| r.ends_with("off")), "{shown}");
        press(&mut app, &[Key::Esc]);
        let shown = screen(&mut app, &mut term);
        assert!(
            !shown.contains("CPU") && shown.contains("Settings"),
            "{shown}"
        );
        for page in Target::Usage.open(&mut app.ctx) {
            open(&mut app, page);
        }
        screen(&mut app, &mut term);
        press(&mut app, &[Key::Enter, Key::Esc]);
        assert_eq!(app.ctx.settings.usage, None, "on is the default");
        assert!(screen(&mut app, &mut term).contains("CPU"));
    }

    #[test]
    fn appearance_and_system_stand_apart_and_about_last_on_its_own() {
        use crate::ui::app::tests::{app, open, screen};
        let (mut app, _) = app();
        open(&mut app, Box::new(SettingsPage::new(None)));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
        let shown = screen(&mut app, &mut term);
        let lines: Vec<&str> = shown.lines().map(str::trim).collect();
        let at = |text: &str| {
            lines
                .iter()
                .position(|l| l.contains(text))
                .unwrap_or_else(|| panic!("{text}: {shown}"))
        };
        let heading = |text: &str| lines.iter().position(|l| *l == text).unwrap_or(0);
        let (appearance, system) = (heading("Appearance"), heading("System"));
        assert!(appearance > 0 && appearance < at("Language"), "{shown}");
        assert!(
            at("Output") < system && system < at("AUR helper"),
            "{shown}"
        );
        assert_eq!(lines[system - 1], "", "{shown}");
        assert!(at("Optional packages") < at("About"), "{shown}");
        assert_eq!(lines[at("Optional packages") + 1], "", "{shown}");
        assert_eq!(
            at("Optional packages") + 2,
            at("About"),
            "one blank line: {shown}"
        );
    }

    #[test]
    fn the_status_choice_keeps_the_right_of_the_start_page_all_important_or_clear() {
        use crate::ui::app::tests::{app, example, open, press, screen};
        let (mut app, mut term) = app();
        example(&mut app);
        let row = |shown: &str, name: &str| {
            let row = shown.lines().find(|l| l.contains(name)).unwrap_or_default();
            row.trim_end().to_string()
        };
        type Term = ratatui::Terminal<ratatui::backend::TestBackend>;
        let choose = |app: &mut crate::ui::App, term: &mut Term, keys: &[Key]| {
            for page in Target::Status.open(&mut app.ctx) {
                open(app, page);
            }
            screen(app, term);
            press(app, keys);
            screen(app, term)
        };
        let shown = choose(&mut app, &mut term, &[Key::Down, Key::Enter]);
        assert_eq!(app.ctx.settings.status.as_deref(), Some("important"));
        assert!(
            row(&shown, "Main menu status").ends_with("Important"),
            "{shown}"
        );
        press(&mut app, &[Key::Esc]);
        let shown = screen(&mut app, &mut term);
        assert!(row(&shown, "Update").ends_with("updates"), "{shown}");
        assert!(row(&shown, "Services").ends_with("failed"), "{shown}");
        assert!(row(&shown, "Packages").ends_with("Packages"), "{shown}");

        choose(&mut app, &mut term, &[Key::Down, Key::Enter, Key::Esc]);
        assert_eq!(app.ctx.settings.status.as_deref(), Some("none"));
        let shown = screen(&mut app, &mut term);
        assert!(row(&shown, "Update").ends_with("Update"), "{shown}");

        choose(
            &mut app,
            &mut term,
            &[Key::Up, Key::Up, Key::Enter, Key::Esc],
        );
        assert_eq!(app.ctx.settings.status, None, "all is the default");
        let shown = screen(&mut app, &mut term);
        assert!(row(&shown, "Packages").ends_with("1284"), "{shown}");
    }

    #[test]
    fn a_setting_not_written_says_so_until_a_write_succeeds() {
        use crate::ui::app::tests::{app, open, screen};
        use crate::ui::{Fresh, Msg};
        let (mut app, mut term) = app();
        let (tx, rx) = std::sync::mpsc::sync_channel(crate::ui::QUEUE);
        app.ctx.tx = tx;
        open(&mut app, Box::new(SettingsPage::new(None)));
        app.handle(Msg::Fresh(Fresh::Saved(
            Err("Read-only file system".into()),
        )));
        let shown = screen(&mut app, &mut term);
        assert!(
            shown.contains("settings.yaml not saved: Read-only file system"),
            "{shown}"
        );
        app.ctx.save_settings();
        let written = rx.recv_timeout(std::time::Duration::from_secs(10));
        app.handle(written.expect("the write reports back"));
        let shown = screen(&mut app, &mut term);
        assert!(!shown.contains("not saved"), "{shown}");
    }
}
