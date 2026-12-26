//! Settings: what is written to settings.yaml, and what follows from it on the system.

use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::features::FeaturesPage;
use super::run::ConfirmPage;
use crate::i18n::{self, Lang, t, tf};
use crate::ops;
use crate::ops::aur::helper_names;
use crate::ops::desktop::INTERVALS;
use crate::ops::pacnew::diff_tool_names;
use crate::run::{self, Failure};
use crate::settings::{OUTPUT, STATUS, Settings, flipped};
use crate::target::{SETTINGS, Target, commands};
use crate::ui::draw::{cut, put};
use crate::ui::fetch::Task;
use crate::ui::icon;
use crate::ui::widgets::detail::{Block, Detail};
use crate::ui::widgets::list::{Lead, List, Picked, Row, draw_row};
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Nav, Page, Style, Tone};

pub struct SettingsPage {
    list: List<Target>,
    focus: Option<Target>,
    /// The app menu entry is being put in place. Its row waits and takes no press.
    applying: Option<(Instant, Task<Result<crate::ops::desktop::Applied, Failure>>)>,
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
            // The variable goes before the choice made here.
            Target::DiffTool if ctx.diff_tool().is_some_and(|tool| named(ctx) == Some(tool)) => {
                let name = named(ctx).map(ops::pacnew::tool_name).unwrap_or_default();
                (format!("{name}, DIFFTOOL"), Tone::Muted, false)
            }
            Target::AurHelper | Target::DiffTool => {
                let (value, chosen) = match target {
                    Target::AurHelper => (run::aur(), &ctx.settings.aur_helper),
                    _ => (ctx.diff_tool().map(str::to_string), &ctx.settings.diff_tool),
                };
                let automatic = chosen.is_none() || (value.is_some() && value != *chosen);
                let value = value.unwrap_or_else(|| t("none").into());
                let text = if automatic {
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
            Target::AurReview => {
                let (text, tone) = on_off(ctx.settings.aur_review.unwrap_or(true));
                (text.into(), tone, false)
            }
            Target::Notifications => {
                let missing = ctx.features().is_some() && !ctx.available(ops::desktop::NOTIFY.op);
                if missing {
                    (
                        tf("needs {package}", &[("package", &"libnotify")]),
                        Tone::Muted,
                        true,
                    )
                } else {
                    let every = ctx.settings.interval();
                    let tone = if every.name == "off" {
                        Tone::Muted
                    } else {
                        Tone::Ok
                    };
                    (t(every.label).into(), tone, false)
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
            Target::Connector => match ctx.settings.connector {
                Some(true) => (t("on").into(), Tone::Warn, false),
                _ => (t("off").into(), Tone::Muted, false),
            },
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
        let on = flipped(ctx.settings.app_menu);
        ctx.set(move |s| s.app_menu = on);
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
        let aur = run::aur().is_some();
        let shown = |t: Target| match t {
            Target::Flatpak => flatpak,
            Target::AurReview => aur,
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
                if ctx.features().is_some() && !ctx.available(ops::desktop::NOTIFY.op) =>
            {
                Flow::Push(Box::new(FeaturesPage::new(Some("libnotify".into()))))
            }
            Target::Notifications => Flow::Push(choice(Target::Notifications, ctx)),
            Target::Desktop => {
                self.toggle(ctx);
                Flow::Stay
            }
            Target::Usage => {
                let on = flipped(ctx.settings.usage);
                ctx.set(move |s| s.usage = on);
                Flow::Stay
            }
            // The check, the update and the notification follow at once.
            Target::Flatpak => {
                let on = flipped(ctx.settings.flatpak);
                ctx.set(move |s| s.flatpak = on);
                ctx.reload();
                Flow::Stay
            }
            Target::AurReview if ctx.settings.aur_review == Some(false) => {
                ctx.set(|s| s.aur_review = None);
                Flow::Stay
            }
            Target::AurReview => Flow::Push(Box::new(ConfirmPage::new(
                target.label().into(),
                t(
                    "Disable the AUR review?\nNot recommended. Anyone can publish in the AUR, and packages are then built without showing their files.\n",
                ),
                Tone::Warn,
                |ctx| {
                    ctx.set(|s| s.aur_review = Some(false));
                    Flow::Pop
                },
            ))),
            Target::Connector if ctx.settings.connector == Some(true) => {
                ctx.set(|s| s.connector = None);
                Flow::Stay
            }
            Target::Connector => Flow::Push(Box::new(ConfirmPage::new(
                target.label().into(),
                t(
                    "Enable the connector?\nAny program of the session can then read the system and start operations. Root access still requires the password.\n",
                ),
                Tone::Warn,
                |ctx| {
                    ctx.set(|s| s.connector = Some(true));
                    Flow::Pop
                },
            ))),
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
            Lang::all()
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
            INTERVALS
                .iter()
                .map(|every| Row::new(every.name.to_string(), t(every.label)))
                .collect(),
            ctx.settings.interval().name.into(),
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
                    diff_tool_names().to_vec(),
                    t("first installed"),
                    &ctx.settings.diff_tool,
                ),
                _ => (
                    helper_names().to_vec(),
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
                    lead: crate::ui::widgets::list::Lead::Mark,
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
        let (key, default): (fn(&mut Settings) -> &mut Option<String>, _) = match self.target {
            Target::Language => (|s| &mut s.language, ""),
            Target::Theme => (|s| &mut s.theme, ""),
            Target::Notifications => (|s| &mut s.notify, INTERVALS[0].name),
            Target::Output => (|s| &mut s.output, OUTPUT[0]),
            Target::Status => (|s| &mut s.status, STATUS[0]),
            Target::DiffTool => (|s| &mut s.diff_tool, "auto"),
            _ => (|s| &mut s.aur_helper, "auto"),
        };
        let value = (id != default).then(|| id.to_string());
        ctx.set(move |s| *key(s) = value.clone());
        match self.target {
            Target::Language => i18n::set(Lang::from_code(id).unwrap_or_default()),
            // The timer follows at the reading, which puts it in place after the packages.
            Target::Notifications | Target::AurHelper => ctx.reload(),
            _ => {}
        }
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
            if let Some(booted) = sys.booted() {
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
        let (title, rows) = commands();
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

/// What DIFFTOOL names.
fn named(ctx: &Ctx) -> Option<&str> {
    ctx.features()?.named_tool.as_deref()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::features::{Features, Status};

    #[test]
    fn what_lowers_the_safety_is_switched_only_by_a_yes() {
        type Value = fn(&Ctx) -> Option<bool>;
        let cases: [(Target, &str, Value, bool); 2] = [
            (
                Target::Connector,
                "Any program of the session",
                |ctx| ctx.settings.connector,
                true,
            ),
            (
                Target::AurReview,
                "Not recommended.",
                |ctx| ctx.settings.aur_review,
                false,
            ),
        ];
        for (target, warning, value, risky) in cases {
            let mut ctx = Ctx::detached();
            let helper = vec![("paru".into(), Status::Ok(String::new()))];
            ctx.shared.features = Loaded::Ready(Features {
                list: helper,
                ..Features::default()
            });
            let mut page = SettingsPage::new(Some(target));
            ctx.shown(&mut page);
            let mut ask = |ctx: &mut Ctx| match page.key(Key::Enter, ctx) {
                Flow::Push(question) => question,
                _ => panic!("switched without a question"),
            };
            let mut question = ask(&mut ctx);
            assert!(ctx.shown(&mut *question).contains(warning));
            assert!(matches!(question.key(Key::Enter, &mut ctx), Flow::Pop));
            assert_eq!(value(&ctx), None);
            let mut question = ask(&mut ctx);
            question.key(Key::Right, &mut ctx);
            assert_eq!(value(&ctx), None);
            question.key(Key::Enter, &mut ctx);
            assert_eq!(value(&ctx), Some(risky));
            page.key(Key::Enter, &mut ctx);
            assert_eq!(value(&ctx), None);
        }
    }

    #[test]
    fn a_diff_tool_other_than_the_chosen_shows_as_automatic() {
        let mut ctx = Ctx::detached();
        ctx.shared.features = Loaded::Ready(Features {
            list: vec![("vim".into(), Status::Ok(String::new()))],
            ..Features::default()
        });
        let mut shown = |chosen: &str| {
            ctx.settings.diff_tool = Some(chosen.into());
            SettingsPage::new(None).value(Target::DiffTool, &ctx).0
        };
        assert_eq!(shown("vim"), "vim");
        assert_eq!(shown("meld"), "vim, automatic");
        // The variable goes before the choice, which the page would else not explain.
        ctx.shared.features = Loaded::Ready(Features {
            named_tool: Some("/opt/x/dplex".into()),
            ..Features::default()
        });
        let shown = SettingsPage::new(None).value(Target::DiffTool, &ctx).0;
        assert_eq!(shown, "dplex, DIFFTOOL");
    }
}
