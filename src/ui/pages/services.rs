//! Services of the system and of the user: state, log, and the usual switches.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::run::{Job, start};
use crate::data::journal::Entry;
use crate::data::services::Service;
use crate::i18n::{t, tf};
use crate::ops;
use crate::run::query;
use crate::ui::fetch::Fetch;
use crate::ui::icon;
use crate::ui::widgets::detail::{Act, Block, Detail, loaded};
use crate::ui::widgets::list::{List, Row};
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Page, Tone};

fn id(s: &Service) -> String {
    format!("{}:{}", if s.user { "user" } else { "system" }, s.unit)
}

fn label(s: &Service) -> &str {
    s.unit.trim_end_matches(".service")
}

/// The question before a change that costs the graphical session, then what it costs.
fn warning(verb: &str, unit: &str) -> Option<String> {
    let unit: [(&str, &dyn std::fmt::Display); 1] = [("unit", &unit)];
    let (question, effect) = match verb {
        "restart" => (
            tf("Restart {unit}?", &unit),
            t("Ends the session. Unsaved work is lost."),
        ),
        "stop" => (
            tf("Stop {unit}?", &unit),
            t("Ends the session. Unsaved work is lost."),
        ),
        "disable" => (
            tf("Disable {unit}?", &unit),
            t("The next boot has no graphical session."),
        ),
        _ => return None,
    };
    Some(format!("{question}\n{effect}"))
}

fn state(s: &Service) -> (String, Tone) {
    match s.active.as_str() {
        "failed" => (t("failed").into(), Tone::Error),
        "active" => (t("running").into(), Tone::Ok),
        "activating" | "reloading" => (t("starting").into(), Tone::Accent),
        "" => (t("not loaded").into(), Tone::Muted),
        _ => (t("stopped").into(), Tone::Muted),
    }
}

pub struct ServicesPage {
    list: List<String>,
}

impl ServicesPage {
    pub fn new() -> ServicesPage {
        ServicesPage {
            list: List::searchable(),
        }
    }
}

impl Page for ServicesPage {
    fn title(&self) -> String {
        t("Services").into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        let Some(all) = loaded(&ctx.shared.services, area, buf, ctx) else {
            return;
        };
        let scope = |user| if user { t("User") } else { t("System") };
        let mut rows = Vec::new();
        // What failed comes first, of both scopes, and the cursor starts there. Its heading
        // says the state, so the name keeps the room and the note says what it is.
        let failed: Vec<&Service> = all.iter().filter(|s| s.failed()).collect();
        if !failed.is_empty() {
            rows.push(Row::heading(t("Failed")));
            rows.extend(failed.into_iter().map(|s| {
                let note = match s.description.as_str() {
                    "" => scope(s.user).to_string(),
                    about => format!("{} {} {about}", scope(s.user), ctx.style.glyphs.separator),
                };
                Row::new(id(s), label(s)).dot(Tone::Error).note(note)
            }));
        }
        for user in [false, true] {
            rows.push(Row::heading(scope(user)));
            rows.extend(
                all.iter()
                    .filter(|s| s.user == user && !s.failed())
                    .map(|s| {
                        let (text, tone) = state(s);
                        Row::new(id(s), label(s)).detail(text, tone).dot(tone)
                    }),
            );
        }
        self.list.set(rows);
        self.list.draw(area, buf, ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        // The filter is always there, so esc clears it first.
        let typed = self.list.filter.as_ref();
        let esc = match typed.is_some_and(|f| !f.text.is_empty()) {
            true => Does::ClearSearch,
            false => Does::Back,
        };
        vec![("↑↓", Does::Choose), ("⏎", Does::Open), ("esc", esc)]
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        self.list.key(key).flow(|id| {
            let Some(service) = ctx
                .shared
                .services
                .ready()
                .and_then(|all| all.iter().find(|s| self::id(s) == id))
                .cloned()
            else {
                return Flow::Stay;
            };
            Flow::Push(Box::new(ServicePage::new(service)))
        })
    }

    /// The filter is always there, and counts only with something in it.
    fn engaged(&self) -> bool {
        self.list
            .filter
            .as_ref()
            .is_some_and(|f| !f.text.is_empty())
    }

    fn typing(&self) -> bool {
        self.list.typing()
    }

    fn animating(&self, ctx: &Ctx) -> bool {
        matches!(ctx.shared.services, Loaded::Loading)
    }
}

pub struct ServicePage {
    service: Service,
    log: Fetch<Vec<Entry>>,
    detail: Detail,
}

impl ServicePage {
    fn new(service: Service) -> ServicePage {
        let (scope, unit) = (ops::services::scope(service.user), service.unit.clone());
        let log = Fetch::new(move || query(ops::services::LOG, &[scope, &unit]));
        ServicePage {
            service,
            log,
            detail: Detail::default(),
        }
    }

    fn build(&mut self, ctx: &Ctx) {
        // The state as the last reload saw it, which follows every switch.
        let s = ctx
            .shared
            .services
            .ready()
            .and_then(|all| all.iter().find(|x| id(x) == id(&self.service)))
            .cloned()
            .unwrap_or(self.service.clone());
        let (text, tone) = state(&s);
        let mut body = Vec::new();
        if !s.description.is_empty() {
            body.push(Block::Field(
                t("Description").into(),
                s.description.clone(),
                Tone::Normal,
            ));
        }
        body.push(Block::Field(t("State").into(), text, tone));
        if !s.enabled.is_empty() {
            let enabled = match s.enabled.as_str() {
                "enabled" | "enabled-runtime" => t("enabled"),
                "disabled" => t("starts when asked"),
                "static" | "indirect" => t("started by others"),
                "masked" => t("masked"),
                other => other,
            };
            body.push(Block::Field(
                t("Autostart").into(),
                enabled.to_string(),
                Tone::Normal,
            ));
        }
        body.push(Block::Blank);
        match &self.log.value {
            Loaded::Ready(entries) if !entries.is_empty() => {
                body.push(Block::Heading(t("Log").into()));
                body.push(Block::Code(
                    entries
                        .iter()
                        .map(|e| (format!("{}  {}", e.clock(), e.message), Tone::Muted))
                        .collect(),
                ));
            }
            Loaded::Ready(_) => body.push(Block::Text(t("No log entries.").into(), Tone::Muted)),
            Loaded::Loading if ctx.page_waited() => body.push(Block::Text(
                format!("{}  {}", ctx.style.spinner(), t("Loading")),
                Tone::Muted,
            )),
            Loaded::Failed(f) => body.push(Block::Text(f.headline(), Tone::Error)),
            Loaded::Loading | Loaded::Missing(_) => {}
        }
        let (op, unit) = (
            if s.user {
                ops::services::USER
            } else {
                ops::services::SYSTEM
            },
            s.unit.clone(),
        );
        let mut acts = Vec::new();
        let mut verb = |name: &str, verb: &'static str, glyph: &'static str| {
            let unit = unit.clone();
            let mut job = Job::new(op, vec![verb.into(), unit]);
            if s.session
                && let Some(text) = warning(verb, label(&s))
            {
                job = job.confirm(text);
            }
            acts.push(
                Act::new(name, move |ctx: &mut Ctx| {
                    Flow::Push(start(job.clone(), ctx))
                })
                .icon(glyph),
            );
        };
        if s.running() {
            verb(t("Restart"), "restart", icon::RESTART);
            verb(t("Stop"), "stop", icon::STOP);
        } else {
            verb(t("Start"), "start", icon::START);
        }
        match s.enabled.as_str() {
            "enabled" => verb(t("Disable"), "disable", icon::DISABLE),
            "disabled" => verb(t("Enable"), "enable", icon::ENABLE),
            _ => {}
        }
        self.detail.set(body, acts);
        // The facts stay while the log scrolls.
        self.detail.pin_head();
    }
}

impl Page for ServicePage {
    fn title(&self) -> String {
        label(&self.service).to_string()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        self.log.ensure(ctx);
        self.build(ctx);
        self.detail.draw(area, buf, ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        self.detail.hints()
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        self.detail.key(key, ctx)
    }

    fn done(&mut self, _: &mut Ctx) -> Flow {
        self.log.receive();
        Flow::Stay
    }

    fn animating(&self, _: &Ctx) -> bool {
        matches!(self.log.value, Loaded::Loading)
    }
}
