//! The stack of pages, the shared values, and the keys no page takes.

use std::sync::Arc;
use std::sync::mpsc::SyncSender;

use ratatui::Frame;

use super::target::Target;
use super::{Ctx, Does, Flow, Fresh, Key, Loaded, Msg, Nav, Page, PageId, draw, pages};
use crate::data::{self, features::Features};
use crate::i18n::{self, Lang};
use crate::ops;
use crate::run::{self, Failure, query};
use crate::settings::Settings;
use crate::state::State;

pub struct App {
    pages: Vec<(PageId, Box<dyn Page>)>,
    next: PageId,
    pub ctx: Ctx,
    quit: bool,
}

/// The pages over the start page: one asked for, as the update from the tray, at once and
/// waiting for its own value, else the splash.
fn opening(start: Option<Target>, ctx: &mut Ctx) -> Vec<Box<dyn Page>> {
    match start {
        Some(target) => target.open(ctx),
        None => vec![Box::new(pages::splash::SplashPage::new(ctx))],
    }
}

impl App {
    pub fn new(
        tx: SyncSender<Msg>,
        wake: Arc<dyn Fn() + Send + Sync>,
        console: bool,
        start: Option<Target>,
    ) -> App {
        let (settings, settings_error) = Settings::load();
        if let Some(e) = &settings_error {
            crate::warn!("settings.yaml not used: {e}");
        }
        run::configure(&settings, None);
        // Read before the interface draws a time.
        crate::data::zone();
        i18n::set(
            settings
                .language
                .as_deref()
                .and_then(Lang::from_code)
                .unwrap_or_else(Lang::detect),
        );
        let (themes, theme_errors) = crate::theme::all();
        for e in &theme_errors {
            crate::warn!("theme skipped: {e}");
        }
        let ctx = Ctx::new(
            tx.clone(),
            wake.clone(),
            settings,
            settings_error,
            State::load(),
            (themes, theme_errors),
            console,
        );
        sample(tx, wake);
        let mut app = App {
            pages: Vec::new(),
            next: 0,
            ctx,
            quit: false,
        };
        app.push(Box::new(pages::home::HomePage::new()));
        for page in opening(start, &mut app.ctx) {
            app.push(page);
        }
        app
    }

    /// Reads everything, once the splash is on the screen: begun before, the processes it
    /// starts hold the first frame back.
    pub fn start(&mut self) {
        self.reload();
    }

    fn push(&mut self, page: Box<dyn Page>) {
        self.next += 1;
        self.pages.push((self.next, page));
    }

    pub fn done(&self) -> bool {
        self.quit
    }

    /// Stays with a run the interface left, through a closed terminal or by choice, until it
    /// ends: its events still reach its page, which goes on without the person.
    pub fn attend(&mut self, rx: &std::sync::mpsc::Receiver<Msg>) {
        if !run::running() {
            return;
        }
        crate::info!("waiting for the run to end");
        // Written without a panic where the terminal is gone.
        if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "system-manager: waiting for the run to end"
            );
        }
        while run::running() {
            if let Ok(msg @ Msg::Run(..)) = rx.recv_timeout(crate::ui::BEAT) {
                self.handle(msg);
            }
            for (_, page) in &mut self.pages {
                page.unattended();
            }
        }
    }

    /// When the driver wakes for a tick: on the next beat of what moves, the header's spinner
    /// included, else on the next idle one. On a grid, so events in between do not delay it.
    pub fn wake(&self, now: std::time::Instant) -> std::time::Instant {
        let page = self.pages.last().map(|(_, p)| p);
        let pace = match page {
            Some(p) if p.animating(&self.ctx) => p.pace(),
            _ if self.ctx.busy() => super::BEAT,
            _ => super::IDLE,
        };
        super::next_beat(now, pace)
    }

    pub fn handle(&mut self, msg: Msg) {
        let top = self.pages.last().map(|(id, _)| *id).unwrap_or(0);
        let typing = self.pages.last().is_some_and(|(_, p)| p.typing());
        let msg = match msg {
            Msg::Held(key) if key.repeats(typing) => Msg::Key(key),
            Msg::Held(_) => return,
            msg => msg,
        };
        // A check that ended is over: a later load is none the person asked for.
        if !self.ctx.checking() {
            self.ctx.checking = None;
        }
        match msg {
            Msg::Key(key) => {
                self.ctx.page = top;
                let (_, page) = self.pages.last_mut().expect("the start page stays");
                let typing = page.typing();
                let flow = match page.key(key, &mut self.ctx) {
                    Flow::Ignored => match key.nav(typing) {
                        Some(Nav::Back) => Flow::Pop,
                        Some(Nav::Quit) => Flow::Quit,
                        _ => Flow::Stay,
                    },
                    flow => flow,
                };
                self.apply(flow);
            }
            Msg::Tick => {
                self.ctx.page = top;
                if let Some((_, page)) = self.pages.last_mut() {
                    let flow = page.tick(&mut self.ctx);
                    self.apply(flow);
                }
            }
            Msg::Resize | Msg::Held(_) => {}
            Msg::Done(id) => self.deliver(id, |page, ctx| page.done(ctx)),
            Msg::Run(id, event) => self.deliver(id, |page, ctx| page.run(event, ctx)),
            Msg::Fresh(fresh) => self.fresh(fresh),
            Msg::Loaded(id) => self.ctx.loaded(id),
            Msg::Usage(usage) => self.ctx.usage = Some(usage),
            Msg::Quit => self.quit = true,
            Msg::Paste(text) => {
                self.ctx.page = top;
                let (_, page) = self.pages.last_mut().expect("the start page stays");
                // Elsewhere its letters would be commands, a q among them.
                if !page.paste(&text, &mut self.ctx) && typing {
                    for c in text.chars().filter(|c| !c.is_control()) {
                        self.handle(Msg::Key(Key::Char(c)));
                    }
                }
            }
        }
        if self.ctx.due() {
            self.ctx.reload = false;
            self.reload();
        }
    }

    /// Hands a result to the page that asked. Its next step counts only while it is on top.
    fn deliver(&mut self, id: PageId, f: impl FnOnce(&mut Box<dyn Page>, &mut Ctx) -> Flow) {
        let top = self.pages.last().map(|(i, _)| *i);
        let Some((_, page)) = self.pages.iter_mut().find(|(i, _)| *i == id) else {
            return;
        };
        self.ctx.page = id;
        let flow = f(page, &mut self.ctx);
        if top == Some(id) {
            self.apply(flow);
        }
    }

    fn apply(&mut self, flow: Flow) {
        match flow {
            Flow::Stay | Flow::Ignored => {}
            Flow::Push(page) => self.push(page),
            Flow::PushAll(pages) => pages.into_iter().for_each(|p| self.push(p)),
            Flow::Replace(page) => {
                self.pages.truncate(self.pages.len() - self.closes());
                self.push(page);
            }
            Flow::Pop => {
                self.pages.truncate(self.pages.len() - self.closes());
                if let Some((id, _)) = self.pages.last() {
                    self.ctx.page = *id;
                }
            }
            Flow::Quit => self.quit = true,
        }
    }

    /// The pages back closes: the top one, and the one beneath where its action is done. The
    /// start page stays.
    fn closes(&self) -> usize {
        let below = self.pages.last().is_some_and(|(_, p)| p.closes_below());
        (1 + usize::from(below)).min(self.pages.len().saturating_sub(1))
    }

    pub fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        let path: Vec<String> = self.pages.iter().skip(1).map(|(_, p)| p.title()).collect();
        let over_home = self.pages.len() > 1 && self.pages.len() - self.closes() == 1;
        let (id, page) = self.pages.last_mut().expect("the start page stays");
        self.ctx.page = *id;
        if self.ctx.shown.0 != *id {
            self.ctx.shown = (*id, std::time::Instant::now());
        }
        self.ctx.cursor.set(None);
        if page.bare() {
            frame.buffer_mut().set_style(area, self.ctx.style.base());
            page.draw(area, frame.buffer_mut(), &mut self.ctx);
        } else {
            let content = draw::frame(area, frame.buffer_mut(), &self.ctx, &path);
            page.draw(content, frame.buffer_mut(), &mut self.ctx);
            let mut hints = page.hints(&self.ctx);
            // Back to the start page leads to the menu, and says so.
            if over_home {
                for (_, does) in &mut hints {
                    if *does == Does::Back {
                        *does = Does::Menu;
                    }
                }
            }
            draw::footer(area, frame.buffer_mut(), &self.ctx, &hints);
        }
        // The terminal's own cursor where a text box was drawn, hidden everywhere else.
        if let Some(at) = self.ctx.cursor.get() {
            frame.set_cursor_position(at);
        }
    }

    /// Reads every shared value anew. What is shown stays until the new value arrives.
    fn reload(&mut self) {
        self.ctx.generation += 1;
        let ctx = &mut self.ctx;
        ctx.fresh(ops::features::PROBE, || Fresh::Features(Features::load()));
        ctx.fresh(ops::system::STATE, || {
            Fresh::System(query(ops::system::STATE, &[]).map(|o| data::system::System::parse(&o)))
        });
        ctx.remote(ops::upgrade::NEWS, || Fresh::News(load_news()));
        ctx.fresh(ops::packages::INSTALLED, || {
            Fresh::Installed(
                query(ops::packages::INSTALLED, &[]).map(|o| data::packages::parse_installed(&o)),
            )
        });
        ctx.fresh(ops::services::LIST, || Fresh::Services(load_services()));
        ctx.fresh(ops::system::ERRORS, || {
            Fresh::Journal(query(ops::system::ERRORS, &[]).map(|o| data::journal::parse(&o)))
        });
        ctx.fresh(ops::mirrors::LIST, || {
            Fresh::Mirrors(
                query(ops::mirrors::LIST, &[]).map(|o| data::mirrors::Mirrors::parse(&o)),
            )
        });
    }

    /// The rest waits for the optional packages: which are there decides what runs.
    fn after_features(&mut self, features: &Features) {
        run::configure(&self.ctx.settings, Some(features));
        let ctx = &mut self.ctx;
        let missing = |op| run::missing(op, features).map(str::to_string);
        macro_rules! gated {
            ($field:ident, $op:expr, $queue:ident, $variant:ident, $load:expr) => {
                match missing($op) {
                    Some(package) => ctx.shared.$field = Loaded::Missing(package),
                    None => ctx.$queue($op, move || Fresh::$variant($load)),
                }
            };
        }
        gated!(
            updates,
            ops::upgrade::LIST,
            remote,
            Updates,
            query(ops::upgrade::LIST, &[]).map(|o| data::updates::parse(&o))
        );
        gated!(
            pacnew,
            ops::pacnew::LIST,
            fresh,
            Pacnew,
            query(ops::pacnew::LIST, &[]).map(|o| o.lines().map(str::to_string).collect())
        );
        gated!(
            cleanup,
            ops::cleanup::PLAN,
            fresh,
            Cleanup,
            query(ops::cleanup::PLAN, &[]).map(|o| data::cleanup::Plan::parse(&o))
        );
        gated!(
            firmware,
            ops::firmware::LIST,
            fresh,
            Firmware,
            load_firmware()
        );
    }

    fn fresh(&mut self, fresh: Fresh) {
        let s = &mut self.ctx.shared;
        match fresh {
            Fresh::Features(r) => {
                s.features = Loaded::from(r);
                if let Some(features) = s.features.ready().cloned() {
                    // The entry and the timer follow the settings, this program and libnotify,
                    // which an install or a removal may just have changed.
                    let settings = self.ctx.settings.clone();
                    let probed = features.clone();
                    // In order with the settings page applying them, and awaited before the exit.
                    super::fetch::serial(move || {
                        if let Err(f) = crate::integration::apply(&settings, &probed) {
                            crate::warn!("menu entry and notification: {}", f.detail);
                        }
                    });
                    self.after_features(&features);
                } else if let Loaded::Failed(f) = &s.features {
                    // What waits for the probe would wait for ever.
                    s.updates.give_up(f);
                    s.pacnew.give_up(f);
                    s.cleanup.give_up(f);
                    s.firmware.give_up(f);
                }
            }
            Fresh::System(r) => s.system = Loaded::from(r),
            Fresh::Updates(r) => {
                s.updates = Loaded::from(r);
                // Installed, here or elsewhere: a notification still about them goes.
                if s.updates
                    .ready()
                    .is_some_and(|p| p.updates.is_empty() && p.failed.is_empty())
                {
                    super::fetch::serial(crate::integration::withdraw);
                }
            }
            Fresh::News(r) => {
                s.news = Loaded::from(r);
                if let Some((items, _)) = s.news.ready()
                    && self.ctx.state.news_read.is_none()
                {
                    // First start: only the newest counts as unread, not the whole feed.
                    let older: Vec<String> = items.iter().skip(1).map(|i| i.link.clone()).collect();
                    self.ctx.state.news_read = Some(older.clone());
                    super::fetch::serial(move || {
                        State::update(|state| {
                            state.news_read.get_or_insert(older);
                        });
                    });
                }
            }
            Fresh::Installed(r) => {
                s.installed = Loaded::from(r);
                if let Some(installed) = s.installed.ready() {
                    let foreign: Vec<String> = installed
                        .iter()
                        .filter(|p| p.foreign)
                        .map(|p| p.name.clone())
                        .collect();
                    if foreign.is_empty() {
                        s.dropped = Loaded::Ready(Vec::new());
                    } else {
                        self.ctx.remote(ops::packages::AUR_INFO, move || {
                            Fresh::Dropped(load_dropped(&foreign))
                        });
                    }
                }
            }
            Fresh::Dropped(r) => s.dropped = Loaded::from(r),
            Fresh::Services(r) => s.services = Loaded::from(r),
            Fresh::Journal(r) => s.journal = Loaded::from(r),
            Fresh::Pacnew(r) => s.pacnew = Loaded::from(r),
            Fresh::Cleanup(r) => s.cleanup = Loaded::from(r),
            Fresh::Mirrors(r) => s.mirrors = Loaded::from(r),
            Fresh::Firmware(r) => s.firmware = Loaded::from(r),
            Fresh::Saved(Ok(())) => self.ctx.settings_unsaved = None,
            Fresh::Saved(Err(e)) => {
                crate::error!("settings not saved: {e}");
                self.ctx.settings_unsaved = Some(e);
            }
        }
    }
}

/// How often the usage is read. The processors' share is the one over this time.
const USAGE: std::time::Duration = std::time::Duration::from_secs(2);

/// Reads the usage off the drawing thread, until the app is gone.
fn sample(tx: SyncSender<Msg>, wake: Arc<dyn Fn() + Send + Sync>) {
    use data::usage::{self, Ticks, Usage};
    let ticks = || {
        std::fs::read_to_string("/proc/stat")
            .ok()
            .and_then(|s| Ticks::parse(&s))
    };
    std::thread::spawn(move || {
        let mut before = ticks();
        loop {
            std::thread::sleep(USAGE);
            let now = ticks();
            let cpu = before.zip(now).and_then(|(b, n)| n.since(b));
            before = now.or(before);
            let memory = std::fs::read_to_string("/proc/meminfo")
                .ok()
                .and_then(|s| usage::memory(&s));
            let disk = rustix::fs::statvfs("/")
                .ok()
                .and_then(|v| usage::disk(v.f_blocks, v.f_bfree, v.f_bavail));
            if tx.send(Msg::Usage(Usage { cpu, memory, disk })).is_err() {
                return;
            }
            wake();
        }
    });
}

/// Of the foreign packages, those the AUR does not know.
fn load_dropped(foreign: &[String]) -> Result<Vec<String>, Failure> {
    let args: Vec<&str> = foreign.iter().map(String::as_str).collect();
    let out = query(ops::packages::AUR_INFO, &args)?;
    let found = data::aur::parse(&out).map_err(|e| Failure::new(ops::packages::AUR_INFO, e))?;
    Ok(data::aur::unknown(foreign, &found))
}

/// The feed, or the copy from the last time it was reached.
fn load_news() -> Result<(Vec<data::news::Item>, bool), Failure> {
    let archive = crate::paths::news_archive();
    let kept: Vec<data::news::Item> = std::fs::read_to_string(&archive)
        .ok()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();
    // An answer that is no feed, as a captive portal gives, counts as none.
    let fetched = query(ops::upgrade::NEWS, &[])
        .and_then(|xml| data::news::parse(&xml).map_err(|e| Failure::new(ops::upgrade::NEWS, e)));
    match fetched {
        Ok(feed) => {
            let all = data::news::merge(feed, kept);
            keep_news(archive, &all);
            Ok((all, false))
        }
        Err(failure) if kept.is_empty() => Err(failure),
        Err(_) => Ok((kept, true)),
    }
}

/// Every item seen, for offline, written on the thread the end waits for.
fn keep_news(archive: std::path::PathBuf, all: &[data::news::Item]) {
    match serde_json::to_vec(all) {
        Ok(json) => super::fetch::serial(move || {
            if let Err(e) = crate::paths::write_atomic(&archive, &json) {
                crate::warn!("news not kept: {e}");
            }
        }),
        Err(e) => crate::warn!("news not kept: {e}"),
    }
}

fn load_services() -> Result<Vec<data::services::Service>, Failure> {
    let user = std::thread::spawn(|| query(ops::services::LIST, &["user"]));
    let system = query(ops::services::LIST, &["system"])?;
    let mut all =
        data::services::parse(&system, false).map_err(|e| Failure::new(ops::services::LIST, e))?;
    // Without a service manager of the user's own, as over ssh, the system's still count.
    match user.join() {
        Ok(Ok(user)) => all.extend(
            data::services::parse(&user, true).map_err(|e| Failure::new(ops::services::LIST, e))?,
        ),
        Ok(Err(f)) => crate::warn!("services of the user: {}", f.detail),
        Err(_) => crate::warn!("services of the user: panicked"),
    }
    Ok(all)
}

fn load_firmware() -> Result<Vec<data::firmware::Firmware>, Failure> {
    let out = query(ops::firmware::LIST, &[])?;
    data::firmware::parse(&out).map_err(|e| Failure::new(ops::firmware::LIST, e))
}
