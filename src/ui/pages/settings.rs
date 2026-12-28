//! Settings: what is written to settings.yaml, and what follows from it on the system.

use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::features::FeaturesPage;
use super::run::ConfirmPage;
use super::splash::logo;
use crate::i18n::{self, Lang, t, tf};
use crate::ops;
use crate::ops::aur::helper_names;
use crate::ops::desktop::INTERVALS;
use crate::ops::pacnew::diff_tool_names;
use crate::paths;
use crate::run::{self, Failure};
use crate::settings::{OUTPUT, STATUS, Settings, TEXT_SIZES, flipped, text_factor};
use crate::target::{SETTINGS, Target};
use crate::ui::draw::{cut, put, waiting};
use crate::ui::fetch::Task;
use crate::ui::icon;
use crate::ui::theme::{AUTO, OF_DESKTOP, Theme};
use crate::ui::widgets::detail::{Block, Detail};
use crate::ui::widgets::list::{List, Picked, Row};
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Nav, Page, Tone};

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
        if let Some(why) = target.lacks(ctx) {
            return (why.into(), Tone::Muted, true);
        }
        match target {
            Target::Language => (i18n::current().name().into(), Tone::Muted, false),
            Target::Theme => {
                let theme = ctx.theme();
                let text = match &*theme.id {
                    AUTO if ctx.desktop.light => automatic(t("Light")),
                    AUTO => automatic(t("Dark")),
                    _ => theme.label().into(),
                };
                (text, Tone::Muted, false)
            }
            Target::TextSize => {
                let chosen = ctx.settings.text_size();
                let asked = Some(ctx.desktop.text);
                let named = TEXT_SIZES.iter().find(|(_, factor)| *factor == asked);
                let text = match (text_factor(chosen), named) {
                    (None, Some((size, _))) => automatic(text_size_label(size).0),
                    _ => text_size_label(chosen).0.into(),
                };
                (text, Tone::Muted, false)
            }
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
                let unchosen = chosen.is_none() || (value.is_some() && value != *chosen);
                let value = value.unwrap_or_else(|| t("none").into());
                let text = if unchosen { automatic(&value) } else { value };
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

/// What a setting comes to that nobody chose.
fn automatic(value: &str) -> String {
    tf("{name}, automatic", &[("name", &value)])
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

/// What a size of `TEXT_SIZES` is called, and what it follows.
fn text_size_label(size: &str) -> (&'static str, &'static str) {
    match size {
        "small" => (t("Small"), ""),
        "medium" => (t("Medium"), ""),
        "large" => (t("Large"), ""),
        _ => (t("Automatic"), t("follows the desktop")),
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
            _ if target.lacks(ctx).is_some() => Flow::Stay,
            t @ (Target::Language
            | Target::Theme
            | Target::TextSize
            | Target::AurHelper
            | Target::DiffTool
            | Target::Output
            | Target::Status) => Flow::Push(choice(t, ctx)),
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
                    "Enable the connector?\nMainly for the Arch OS extension for GNOME, over D-Bus. Any program of the session can then read the system and start operations. Root access still requires the password.\n",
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
}

pub fn choice(target: Target, ctx: &mut Ctx) -> Box<dyn Page> {
    let (rows, current): (Vec<Row<String>>, String) = match target {
        Target::Language => (
            Lang::all()
                .map(|l| Row::new(l.code().to_string(), l.name()))
                .collect(),
            i18n::current().code().into(),
        ),
        Target::Theme => {
            let row = |theme: &Theme| {
                let row = Row::new(theme.id.clone(), theme.label());
                match &*theme.id {
                    AUTO => row.detail(t("follows the desktop"), Tone::Muted),
                    _ => row,
                }
            };
            let mut rows: Vec<_> = ctx.themes.iter().map(row).collect();
            rows.insert(OF_DESKTOP, Row::heading(""));
            (rows, ctx.theme().id.clone())
        }
        Target::TextSize => (
            TEXT_SIZES
                .iter()
                .map(|(size, _)| {
                    let (name, does) = text_size_label(size);
                    Row::new(size.to_string(), name).detail(does, Tone::Muted)
                })
                .collect(),
            ctx.settings.text_size().into(),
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
                true if ctx.style.glyphs.icons => r.icon(icon::CHECK, Tone::Accent),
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
    Box::new(ChoicePage {
        target,
        list,
        current,
    })
}

impl ChoicePage {
    fn apply(&self, id: &str, ctx: &mut Ctx) {
        if id == self.current {
            return;
        }
        let (key, default): (fn(&mut Settings) -> &mut Option<String>, _) = match self.target {
            Target::Language => (|s| &mut s.language, ""),
            Target::Theme => (|s| &mut s.theme, AUTO),
            Target::TextSize => (|s| &mut s.text_size, TEXT_SIZES[0].0),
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
        let Some(id) = self.list.selected().and_then(|r| r.id.as_deref()) else {
            return;
        };
        match self.target {
            Target::Theme => ctx.wear(id),
            Target::TextSize => ctx.text = text_factor(id),
            _ => {}
        }
    }
}

impl Page for ChoicePage {
    fn title(&self) -> String {
        self.target.label().into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        self.list.draw(area, buf, ctx);
        // The scrollbar takes the cursor along as the list is drawn.
        if ctx.drag.get().is_some() {
            self.preview(ctx);
        }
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
                if matches!(key.nav(false), Some(Nav::Back | Nav::Quit)) {
                    ctx.dress();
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

    /// The card names the program itself.
    fn headed(&self) -> bool {
        false
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        // The card stands in the middle by all it shows, so it waits for the whole of it.
        if matches!(ctx.shared.system, Loaded::Loading) {
            if ctx.page_waited() {
                waiting(buf, area, t("Loading"), None, None, ctx);
            }
            return;
        }
        let pair = |name: &str, value: String| (name.to_string(), value);
        let mut groups = Vec::new();
        if let Some(sys) = ctx.shared.system.ready() {
            let desktop = sys.desktop.as_ref().map(|desktop| {
                let session = sys.session.as_deref().map(|kind| {
                    let mut kind = kind.to_string();
                    kind[..1].make_ascii_uppercase();
                    format!(" {} {kind}", ctx.style.glyphs.separator)
                });
                pair(
                    t("Desktop"),
                    format!("{desktop}{}", session.unwrap_or_default()),
                )
            });
            let booted = sys.booted().map(|booted| {
                let local = booted.to_zoned_datetime(crate::data::zone().clone());
                pair(t("Booted"), local.strftime("%Y-%m-%d %H:%M").to_string())
            });
            let versions = [
                pair(t("Kernel"), sys.kernel.clone()),
                pair("Pacman", sys.pacman.clone()),
            ];
            groups.push(desktop.into_iter().chain(versions).chain(booted).collect());
        }
        groups.push(vec![
            pair(t("Settings"), paths::shown(&paths::settings())),
            pair(t("Themes"), paths::shown(&paths::themes())),
            pair(t("Log"), paths::shown(&paths::log())),
        ]);
        groups.push(vec![pair(t("Commands"), "system-manager --help".into())]);

        let centered = |text: &str, tone, bold| Block::Centered(text.into(), tone, bold);
        // The lines after the first quote the file, which the log has as well.
        let first = |e: &String| e.lines().next().unwrap_or_default().to_string();
        let ignored = ctx.settings_error.iter().map(first);
        let ignored = ignored.map(|e| tf("settings.yaml ignored: {error}", &[("error", &e)]));
        let skipped = ctx.theme_errors.iter().map(first);
        let skipped = skipped.map(|e| tf("Theme skipped: {error}", &[("error", &e)]));
        let mut above: Vec<Block> = ignored
            .chain(skipped)
            .map(|told| centered(&told, Tone::Warn, false))
            .collect();
        if !above.is_empty() {
            above.extend([Block::Blank, Block::Blank]);
        }
        let project = env!("CARGO_PKG_REPOSITORY").trim_start_matches("https://");
        let below = [
            centered("System Manager", Tone::Accent, true),
            centered(project, Tone::Muted, false),
            Block::Blank,
            Block::Blank,
            Block::Card(groups),
        ];
        let head = |lines| vec![Block::Picture(lines), Block::Blank];
        // No room asked for, so the smallest.
        let logo = head(logo(&ctx.style, 0, 0));
        // An icon counts one cell and fills two.
        let icon = match ctx.style.glyphs.icons {
            true => head(vec![(format!("{} ", icon::ARCH), ctx.style.accent)]),
            false => Vec::new(),
        };
        let close = icon.iter().take(1).cloned().collect();
        // The first head that needs no scrolling, else the last.
        for head in [logo, icon.clone(), close, icon] {
            self.detail
                .set([&above, &head, &below[..]].concat(), Vec::new());
            if self.detail.height(area.width, ctx) <= area.height {
                break;
            }
        }
        let height = self.detail.height(area.width, ctx).min(area.height);
        let y = area.y + (area.height - height) / 2;
        self.detail.draw(Rect { y, height, ..area }, buf, ctx);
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
    use ratatui::style::Color;

    use super::*;
    use crate::data::system::System;
    use crate::ops::features::{Features, Status};
    use crate::ui::portal::Desktop;
    use crate::ui::{Host, Style};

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

    /// The rows of the about page.
    fn about(ctx: &mut Ctx, width: u16, height: u16) -> Vec<String> {
        let mut buf = Buffer::empty(Rect::new(0, 0, width, height));
        AboutPage::new().draw(buf.area, &mut buf, ctx);
        let rows = buf.content().chunks(width.into());
        rows.map(|row| row.iter().map(|cell| cell.symbol()).collect())
            .collect()
    }

    fn row_of(rows: &[String], text: &str) -> usize {
        let at = rows.iter().position(|row| row.contains(text));
        at.unwrap_or_else(|| panic!("no {text} in {rows:#?}"))
    }

    #[test]
    fn the_card_waits_for_the_machine_and_stands_in_the_middle() {
        let mut ctx = Ctx::detached();
        assert!(about(&mut ctx, 100, 27).concat().trim().is_empty());
        ctx.shared.system = Loaded::Ready(System {
            kernel: "7.3.11-zen1-2-zen".into(),
            pacman: "7.1.0".into(),
            booted: Some(0),
            desktop: Some("GNOME 51.2".into()),
            session: Some("wayland".into()),
            ..System::default()
        });
        // Wide enough for the paths, whatever home the tests run in.
        let width = 100 + paths::shown(&paths::log()).chars().count();
        let rows = about(&mut ctx, width as u16, 28);
        let blank = |row: &&String| row.trim().is_empty();
        let above = rows.iter().take_while(blank).count();
        let below = rows.iter().rev().take_while(blank).count();
        assert_eq!((above, below), (2, 2), "{rows:#?}");
        for text in ["GNOME 51.2 · Wayland", "zen1", "7.1.0", "Booted", "--help"] {
            row_of(&rows, text);
        }
        // The logo, the name with the project and what stands below share one middle.
        let name = row_of(&rows, "System Manager");
        assert!(rows[name - 2].contains('█') && rows[name - 1].trim().is_empty());
        for part in [&rows[..name], &rows[name..name + 2], &rows[name + 2..]] {
            let ends = |row: &String| {
                let left = row.chars().take_while(|c| *c == ' ').count();
                (left, row.trim_end().chars().count())
            };
            let part = || part.iter().filter(|row| !blank(row)).map(ends);
            let left = part().map(|(left, _)| left).min().unwrap();
            let right = width - part().map(|(_, right)| right).max().unwrap();
            assert!(left.abs_diff(right) <= 1, "{left} {right}: {rows:#?}");
        }

        // The console draws the logo in its own signs, and a machine that says nothing leaves
        // the rest.
        let theme = ctx.themes[0].clone();
        ctx.style = Style::new(&theme.colors, true);
        ctx.shared.system = Loaded::Failed(Failure::new(ops::system::STATE.op, "offline"));
        let rows = about(&mut ctx, 100, 28);
        assert!(rows.concat().contains("#####") && !rows.concat().contains('█'));
        assert!(!rows.concat().contains("Kernel"));
        assert!(row_of(&rows, "System Manager") < row_of(&rows, "settings.yaml"));
    }

    #[test]
    fn the_icon_stands_in_for_a_logo_without_room() {
        let mut ctx = Ctx::detached();
        ctx.shared.system = Loaded::Ready(System::default());
        let least = |ctx: &mut Ctx| {
            let shows = |height: &u16| about(ctx, 100, *height).concat().contains('█');
            let least = (10..60).find(shows).unwrap();
            // The icon takes one line where the logo takes nine, and the blank one below it goes
            // only where that spares the scrolling.
            for (height, gap, scrolls) in [
                (least - 1, 2, false),
                (least - 8, 2, false),
                (least - 9, 1, false),
                (least - 10, 2, true),
            ] {
                let rows = about(ctx, 100, height);
                assert!(!rows.concat().contains('█'), "{height}");
                let icon = row_of(&rows, icon::ARCH);
                let name = row_of(&rows, "System Manager");
                assert_eq!(name - icon, gap, "{height}: {rows:#?}");
                let mut page = AboutPage::new();
                let area = Rect::new(0, 0, 100, height);
                page.draw(area, &mut Buffer::empty(area), ctx);
                assert_eq!(page.hints(ctx).len() > 1, scrolls, "{height}");
            }
            least
        };
        let calm = least(&mut ctx);
        // A message takes a line of its own and two blank ones.
        ctx.settings_error = Some("line 1".into());
        assert_eq!(least(&mut ctx), calm + 3);

        // The icon fills the two cells in the middle of the name, in an odd width as well.
        for width in [100, 101] {
            let rows = about(&mut ctx, width, calm - 1);
            let left = |text| {
                let row = &rows[row_of(&rows, text)];
                row.chars().take_while(|c| *c == ' ').count()
            };
            assert_eq!(left(icon::ARCH), left("System Manager") + 6, "{width}");
        }

        // A font without icons leaves the name alone.
        ctx.style = Style::new(&ctx.themes[0].colors.clone(), true);
        assert!(!about(&mut ctx, 100, calm - 1).concat().contains(icon::ARCH));
    }

    #[test]
    fn a_page_short_of_rows_begins_with_what_is_wrong_and_scrolls_to_the_end() {
        let mut ctx = Ctx::detached();
        ctx.shared.system = Loaded::Ready(System::default());
        ctx.settings_error = Some("line 1\n --> quoted".into());
        ctx.theme_errors = vec!["mine.yaml".into()];
        let rows = about(&mut ctx, 36, 10);
        assert!(
            rows[0].contains("settings.yaml ignored: line 1"),
            "{rows:#?}"
        );
        assert!(rows[1].contains("Theme skipped: mine.yaml"), "{rows:#?}");
        assert!(!rows.concat().contains("quoted"), "{rows:#?}");
        let mut page = AboutPage::new();
        let mut buf = Buffer::empty(Rect::new(0, 0, 36, 10));
        page.draw(buf.area, &mut buf, &mut ctx);
        assert_eq!(page.hints(&ctx)[0], ("↑↓", Does::Scroll));
        page.key(Key::End, &mut ctx);
        let mut buf = Buffer::empty(buf.area);
        page.draw(buf.area, &mut buf, &mut ctx);
        let shown: String = buf.content().iter().map(|cell| cell.symbol()).collect();
        assert!(shown.contains("--help"), "{shown}");
    }

    /// Opens the choice of the text size and moves down one size.
    fn next_size(ctx: &mut Ctx) -> Box<dyn Page> {
        let mut page = choice(Target::TextSize, ctx);
        ctx.shown(&mut *page);
        page.key(Key::Down, ctx);
        page
    }

    #[test]
    fn a_text_size_shows_as_the_cursor_moves_and_stays_once_chosen() {
        let mut ctx = Ctx::detached();
        assert_eq!(ctx.text, None);
        let mut page = next_size(&mut ctx);
        assert_eq!((ctx.text, ctx.settings.text_size()), (Some(0.85), "auto"));
        for factor in [1.0, 1.25] {
            page.key(Key::Down, &mut ctx);
            assert_eq!(ctx.text, Some(factor));
        }
        assert!(matches!(page.key(Key::Esc, &mut ctx), Flow::Ignored));
        assert_eq!((ctx.text, ctx.settings.text_size()), (None, "auto"));
        assert_eq!([1.0, 1.3].map(|text| scale(&mut ctx, text)), [1.0, 1.3]);

        let mut page = next_size(&mut ctx);
        assert!(matches!(page.key(Key::Enter, &mut ctx), Flow::Pop));
        assert_eq!((ctx.text, ctx.settings.text_size()), (Some(0.85), "small"));
        assert_eq!([1.0, 1.3].map(|text| scale(&mut ctx, text)), [0.85; 2]);
        // Back takes the size chosen before, and the default leaves no key.
        let mut page = next_size(&mut ctx);
        assert_eq!(ctx.text, Some(1.0));
        page.key(Key::Esc, &mut ctx);
        assert_eq!(ctx.text, Some(0.85));
        let mut page = choice(Target::TextSize, &mut ctx);
        ctx.shown(&mut *page);
        page.key(Key::Up, &mut ctx);
        page.key(Key::Enter, &mut ctx);
        assert_eq!((ctx.text, &ctx.settings.text_size), (None, &None));
    }

    #[test]
    fn what_the_scrollbar_brings_the_cursor_to_shows_and_is_what_enter_takes() {
        let mut ctx = Ctx::detached();
        ctx.settings.theme = Some("nord".into());
        ctx.settings.text_size = Some("large".into());
        ctx.dress();
        let area = Rect::new(0, 0, 60, 2);
        let drag = |page: &mut Box<dyn Page>, to: usize, ctx: &mut Ctx| {
            ctx.drag.set(Some((area, to)));
            page.draw(area, &mut Buffer::empty(area), ctx);
            ctx.drag.set(None);
        };
        let worn = |ctx: &Ctx| [ctx.style.background, ctx.style.accent];
        let nord = worn(&ctx);

        let mut page = choice(Target::Theme, &mut ctx);
        drag(&mut page, 0, &mut ctx);
        assert_ne!(worn(&ctx), nord);
        // Back on the one in use, below the blank line, which Enter leaves as it is.
        drag(&mut page, ctx.themes.len(), &mut ctx);
        page.key(Key::Enter, &mut ctx);
        assert_eq!(worn(&ctx), nord);

        let mut page = choice(Target::TextSize, &mut ctx);
        drag(&mut page, 0, &mut ctx);
        page.key(Key::Enter, &mut ctx);
        assert_eq!((ctx.text, ctx.settings.text_size()), (Some(0.85), "small"));
    }

    /// How large text shows where the desktop asks for `text`.
    fn scale(ctx: &mut Ctx, text: f64) -> f64 {
        ctx.follow(Desktop {
            text,
            ..Desktop::default()
        });
        ctx.text_scale()
    }

    const LIGHT: Desktop = Desktop {
        text: 1.0,
        light: true,
        accent: Some([1.0, 0.0, 0.0]),
    };

    /// The background and the accent of a built-in theme.
    fn colours(ctx: &Ctx, id: &str) -> [Color; 2] {
        let theme = ctx.themes.iter().find(|theme| theme.id == id).unwrap();
        let style = Style::new(&theme.colors, false);
        [style.background, style.accent]
    }

    #[test]
    fn the_automatic_theme_follows_the_desktop_also_in_a_preview() {
        let mut ctx = Ctx::detached();
        let worn = |ctx: &Ctx| [ctx.style.background, ctx.style.accent];
        let [dark, light, nord] = ["dark", "light", "nord"].map(|id| colours(&ctx, id));
        assert_eq!((ctx.theme().id.as_str(), worn(&ctx)), (AUTO, dark));
        ctx.follow(LIGHT);
        let red = [light[0], Color::Rgb(0xCF, 0, 0)];
        assert_eq!(worn(&ctx), red);

        // Another theme in a preview stays, and back shows what the desktop asks for by then.
        let mut page = choice(Target::Theme, &mut ctx);
        assert!(ctx.shown(&mut *page).contains("follows the desktop"));
        page.key(Key::End, &mut ctx);
        assert_eq!(worn(&ctx), nord);
        ctx.follow(Desktop::default());
        assert_eq!(worn(&ctx), nord);
        page.key(Key::Esc, &mut ctx);
        assert_eq!(worn(&ctx), dark);

        // The other way round the preview follows, and the theme chosen comes back.
        let mut page = choice(Target::Theme, &mut ctx);
        ctx.shown(&mut *page);
        page.key(Key::End, &mut ctx);
        page.key(Key::Enter, &mut ctx);
        assert_eq!(ctx.settings.theme.as_deref(), Some("nord"));
        ctx.follow(LIGHT);
        assert_eq!(worn(&ctx), nord);
        let mut page = choice(Target::Theme, &mut ctx);
        ctx.shown(&mut *page);
        page.key(Key::Home, &mut ctx);
        assert_eq!(worn(&ctx), red);
        ctx.follow(Desktop::default());
        assert_eq!(worn(&ctx), dark);
        page.key(Key::Esc, &mut ctx);
        assert_eq!(worn(&ctx), nord);

        // The default leaves no key.
        let mut page = choice(Target::Theme, &mut ctx);
        ctx.shown(&mut *page);
        page.key(Key::Home, &mut ctx);
        page.key(Key::Enter, &mut ctx);
        assert_eq!((worn(&ctx), &ctx.settings.theme), (dark, &None));
    }

    #[test]
    fn light_or_dark_by_hand_keeps_the_accent_of_the_desktop() {
        let mut ctx = Ctx::detached();
        ctx.follow(LIGHT);
        let mut page = choice(Target::Theme, &mut ctx);
        ctx.shown(&mut *page);
        page.key(Key::Down, &mut ctx);
        page.key(Key::Down, &mut ctx);
        page.key(Key::Enter, &mut ctx);
        assert_eq!(ctx.settings.theme.as_deref(), Some("dark"));
        assert_eq!(ctx.style.background, colours(&ctx, "dark")[0]);
        let red = ctx.style.accent;
        ctx.follow(Desktop {
            accent: Some([0.0, 0.0, 1.0]),
            ..LIGHT
        });
        assert_eq!(ctx.style.background, colours(&ctx, "dark")[0]);
        assert_ne!(ctx.style.accent, red);
    }

    #[test]
    fn what_nobody_chose_says_what_it_comes_to() {
        let mut ctx = Ctx::detached();
        ctx.follow(LIGHT);
        let page = SettingsPage::new(None);
        let shown = |target, ctx: &Ctx| page.value(target, ctx).0;
        assert_eq!(shown(Target::Theme, &ctx), "Light, automatic");
        assert_eq!(shown(Target::TextSize, &ctx), "Medium, automatic");
        ctx.follow(Desktop { text: 1.1, ..LIGHT });
        assert_eq!(shown(Target::TextSize, &ctx), "Automatic");
        ctx.settings = Settings::parse("theme: light\ntext-size: medium\n").unwrap();
        assert_eq!(shown(Target::Theme, &ctx), "Light");
        assert_eq!(shown(Target::TextSize, &ctx), "Medium");
    }

    #[test]
    fn a_theme_that_is_gone_leaves_the_default_and_the_other_settings() {
        let mut ctx = Ctx::detached();
        ctx.settings = Settings::parse("theme: tokyo-night\nusage: false\n").unwrap();
        ctx.dress();
        assert_eq!(ctx.theme().id, AUTO);
        assert_eq!(ctx.settings.usage, Some(false));
        let shown = SettingsPage::new(None).value(Target::Theme, &ctx).0;
        assert_eq!(shown, "Dark, automatic");
    }

    #[test]
    fn the_adwaita_themes_of_2_6_are_light_and_dark_unless_a_file_has_their_id() {
        let mut ctx = Ctx::detached();
        for (old, id) in [("adwaita-dark", "dark"), ("adwaita-light", "light")] {
            ctx.settings.theme = Some(old.into());
            assert_eq!(ctx.theme().id, id);
        }
        let own = Theme {
            id: "adwaita-light".into(),
            ..ctx.themes[0].clone()
        };
        ctx.themes.push(own);
        assert_eq!(ctx.theme().id, "adwaita-light");
    }

    #[test]
    fn the_console_has_its_own_colours_and_offers_no_theme() {
        let mut ctx = Ctx::detached();
        ctx.host = Host::Console;
        let mut page = SettingsPage::new(Some(Target::Theme));
        assert!(ctx.shown(&mut page).contains("not on the console"));
        assert!(matches!(page.key(Key::Enter, &mut ctx), Flow::Stay));
        assert_eq!(Target::Theme.open(&mut ctx).len(), 1);
        ctx.host = Host::Terminal;
        assert_eq!(Target::Theme.open(&mut ctx).len(), 2);
    }

    #[test]
    fn a_terminal_keeps_the_text_size_and_offers_none() {
        for host in [Host::Terminal, Host::Console] {
            let mut ctx = Ctx::detached();
            ctx.host = host;
            ctx.settings.text_size = Some("large".into());
            let mut page = SettingsPage::new(Some(Target::TextSize));
            assert!(ctx.shown(&mut page).contains("window only"));
            assert!(matches!(page.key(Key::Enter, &mut ctx), Flow::Stay));
            assert_eq!(Target::TextSize.open(&mut ctx).len(), 1);
            assert_eq!(ctx.settings.text_size(), "large");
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
