//! The stack of pages, the shared values, and the keys no page takes.

use std::sync::Arc;
use std::sync::mpsc::SyncSender;

use ratatui::Frame;

use super::{
    Ctx, Does, Flow, Fresh, Host, Key, Loaded, Msg, Nav, Page, PageId, draw, pages, portal,
};
use crate::connector::{client, read};
use crate::data;
use crate::data::updates::Pending;
use crate::i18n;
use crate::integration::Reminder;
use crate::ops::features::Features;
use crate::ops::{self, Reading};
use crate::run::{self, Failure, query};
use crate::settings::Settings;
use crate::state::State;
use crate::target::Target;

pub struct App {
    pages: Vec<(PageId, Box<dyn Page>)>,
    next: PageId,
    pub ctx: Ctx,
    quit: bool,
    /// The window is there without the focus. Of a terminal nobody knows.
    unfocused: bool,
    /// The notification of a question, while nobody sees that.
    reminder: Option<Reminder>,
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
        host: Host,
        start: Option<Target>,
    ) -> App {
        let (settings, settings_error) = Settings::load();
        if let Some(e) = &settings_error {
            crate::warn!("settings.yaml not used: {e}");
        }
        run::configure(&settings, None);
        // Read before the interface draws a time.
        crate::data::zone();
        i18n::set(settings.language());
        let (themes, theme_errors) = crate::ui::theme::all();
        for e in &theme_errors {
            crate::warn!("theme skipped: {e}");
        }
        let mut ctx = Ctx::new(
            tx.clone(),
            wake.clone(),
            settings,
            settings_error,
            State::load(),
            (themes, theme_errors),
            host,
        );
        // Sixteen colours of its own and one size of text leave the console nothing to follow.
        if host != Host::Console {
            let send = ctx.sender();
            ctx.follow(portal::follow(move |desktop| {
                send(Msg::Desktop(desktop));
            }));
        }
        sample(tx, wake);
        listen(ctx.sender());
        watch(ctx.sender());
        let mut app = App {
            pages: Vec::new(),
            next: 0,
            ctx,
            quit: false,
            unfocused: false,
            reminder: None,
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
        self.reload(Reading::ALL);
    }

    /// Takes how the run of the connector stands, and reads anew what one that ended changed.
    fn followed(&mut self, run: Option<client::Run>) {
        let going = |run: &Option<client::Run>| run.as_ref().filter(|r| r.going()).map(|r| r.id);
        let next = going(&run);
        let before = std::mem::replace(&mut self.ctx.followed, run);
        if going(&before).is_some_and(|id| next != Some(id))
            && let Some(op) = before.and_then(|run| run.op())
        {
            self.ctx.changed(op.operation.changes);
        }
    }

    fn push(&mut self, page: Box<dyn Page>) {
        self.next += 1;
        self.pages.push((self.next, page));
    }

    pub fn done(&self) -> bool {
        self.quit
    }

    /// The window got or lost the focus.
    pub fn focus(&mut self, focused: bool) {
        self.unfocused = !focused;
        self.remind();
    }

    /// The question of a run nobody sees.
    fn unseen(&self) -> Option<String> {
        let mut pages = self.pages.iter().filter(|_| self.unfocused);
        pages.find_map(|(_, page)| page.question())
    }

    /// Shows a notification as long as a question goes unseen.
    fn remind(&mut self) {
        match (self.unseen(), self.reminder.take()) {
            (Some(question), None) if self.ctx.available(ops::desktop::NOTIFY.op) => {
                self.reminder = Some(Reminder::show(question));
            }
            (Some(_), standing) => self.reminder = standing,
            (None, Some(standing)) => super::fetch::serial(|| standing.withdraw()),
            (None, None) => {}
        }
    }

    /// Stays with a run the interface left, through a closed terminal or by choice, until it
    /// ends: its events still reach its page, which goes on without the person.
    pub fn attend(&mut self, rx: std::sync::mpsc::Receiver<Msg>) {
        self.focus(true);
        let left = |app: &App| app.pages.iter().any(|(_, page)| page.unannounced());
        let ran = left(self);
        let mut missed = None;
        if run::running() {
            crate::info!("waiting for the run to end");
            // Written without a panic where the terminal is gone.
            if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
                use std::io::Write;
                let _ = writeln!(
                    std::io::stderr(),
                    "system-manager: waiting for the run to end"
                );
            }
        }
        // A run that ended still has its page to tell how.
        while run::running() || left(self) {
            if let Ok(msg @ Msg::Run(..)) = rx.recv_timeout(crate::ui::BEAT) {
                self.handle(msg);
            }
            for (_, page) in &mut self.pages {
                missed = page.unattended(&mut self.ctx).or(missed);
            }
        }
        // Another start waits for an answer as long as this end is open.
        drop(rx);
        if let Some((title, text)) = missed
            && self.ctx.available(ops::desktop::NOTIFY.op)
        {
            crate::integration::tell(&title, &text);
        }
        if ran {
            crate::integration::recheck();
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

    /// Whether the page on top tells the wheel from the arrow keys.
    pub fn wheel(&self) -> bool {
        self.pages.last().is_some_and(|(_, p)| p.wheel())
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
            Msg::Key(_) | Msg::Close => {
                self.ctx.page = top;
                let (_, page) = self.pages.last_mut().expect("the start page stays");
                let typing = page.typing();
                let (key, flow) = match msg {
                    Msg::Key(key) => (key, page.key(key, &mut self.ctx)),
                    _ => (Key::Ctrl('c'), page.close(&mut self.ctx)),
                };
                let flow = match flow {
                    Flow::Ignored => match key.nav(typing) {
                        Some(Nav::Back) => Flow::Pop,
                        Some(Nav::Quit) => Flow::Quit,
                        _ => Flow::Stay,
                    },
                    flow => flow,
                };
                self.apply(flow);
            }
            Msg::Tick => self.tick(top),
            Msg::Followed(run) => {
                self.followed(run);
                self.tick(top);
            }
            Msg::Resize | Msg::Held(_) => {}
            Msg::Desktop(desktop) => self.ctx.follow(desktop),
            Msg::Done(id) => self.deliver(id, |page, ctx| page.done(ctx)),
            Msg::Run(id, event) => self.deliver(id, |page, ctx| page.run(event, ctx)),
            Msg::Fresh(fresh) => self.fresh(fresh),
            Msg::Loaded(id) => self.ctx.loaded(id),
            Msg::Usage(usage) => self.ctx.usage = Some(usage),
            Msg::Copied => self.ctx.copied = Some(std::time::Instant::now()),
            Msg::Quit => self.quit = true,
            Msg::Show(target, _) => self.show(target),
            Msg::Elsewhere(area) => {
                // That of the connector is told by itself.
                let area = area.filter(|_| self.ctx.followed.as_ref().is_none_or(|r| !r.going()));
                let before = std::mem::replace(&mut self.ctx.elsewhere, area);
                if before.is_some() && area.is_none() {
                    self.ctx.reload();
                }
            }
            Msg::Packages => self.ctx.reload(),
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
            let asked = self.ctx.reload.take().unwrap_or_default();
            self.reload(&asked);
        }
        self.remind();
    }

    /// The page another start asked for, over the start page, unless the person would lose what
    /// is under way.
    fn show(&mut self, target: Option<Target>) {
        if self.pages.iter().any(|(_, page)| page.engaged()) {
            return;
        }
        // Read anew, as by a start of its own. The update page shows that it checks, as the
        // other program may know of an update that it does not.
        match target {
            Some(Target::Upgrade) => self.ctx.recheck(ops::upgrade::LIST.op),
            _ => self.ctx.reload(),
        }
        if let Some(target) = target {
            self.pages.truncate(1);
            // A preview goes with its page.
            self.ctx.dress();
            for page in target.open(&mut self.ctx) {
                self.push(page);
            }
        }
    }

    fn tick(&mut self, top: PageId) {
        self.ctx.page = top;
        if let Some((_, page)) = self.pages.last_mut() {
            let flow = page.tick(&mut self.ctx);
            self.apply(flow);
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
        self.ctx.bar.set(None);
        if page.bare() {
            frame.buffer_mut().set_style(area, self.ctx.style.base());
            page.draw(area, frame.buffer_mut(), &mut self.ctx);
        } else {
            let path = page.headed().then_some(&path[..]);
            let content = draw::frame(area, frame.buffer_mut(), &self.ctx, path);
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
        self.ctx.drag.set(None);
        // The terminal's own cursor where a text box was drawn, hidden everywhere else.
        if let Some(at) = self.ctx.cursor.get() {
            frame.set_cursor_position(at);
        }
    }

    /// Reads the shared values named anew. What is shown stays until the new value arrives.
    fn reload(&mut self, asked: &[Reading]) {
        self.ctx.generation += 1;
        let again = asked.contains(&Reading::Features);
        let gated: Vec<Reading> = GATED.into_iter().filter(|g| asked.contains(g)).collect();
        // The optional packages decide what the gated readings run. Read anew or without an
        // answer, they are probed first, and every gated reading follows the probe.
        match self.ctx.features().filter(|_| !again).cloned() {
            Some(features) => self.gated(&features, &gated),
            None => {
                let probe = || Fresh::Features(run::features());
                self.ctx.fresh(ops::features::PROBE.op, probe);
            }
        }
        let ctx = &mut self.ctx;
        for reading in asked {
            match reading {
                Reading::System => ctx.fresh(ops::system::STATE.op, || {
                    Fresh::System(query(ops::system::STATE, &[]))
                }),
                Reading::News => ctx.remote(ops::upgrade::NEWS.op, || Fresh::News(load_news())),
                Reading::Installed => ctx.fresh(ops::packages::INSTALLED.op, || {
                    Fresh::Installed(query(ops::packages::INSTALLED, &[]))
                }),
                Reading::Services => {
                    ctx.fresh(ops::services::LIST.op, || Fresh::Services(load_services()))
                }
                Reading::Journal => ctx.fresh(ops::system::ERRORS.op, || {
                    Fresh::Journal(query(ops::system::ERRORS, &[]))
                }),
                Reading::Mirrors => ctx.fresh(ops::mirrors::LIST.op, || {
                    Fresh::Mirrors(query(ops::mirrors::LIST, &[]))
                }),
                // Read above, by the probe or behind it.
                Reading::Features
                | Reading::Updates
                | Reading::Pacnew
                | Reading::Cleanup
                | Reading::Firmware => {}
            }
        }
    }

    /// The rest waits for the optional packages: which are there decides what runs.
    fn after_features(&mut self, features: &Features) {
        run::configure(&self.ctx.settings, Some(features));
        self.gated(features, &GATED);
    }

    /// Reads those of `asked` that need an optional package, each where its package is there.
    fn gated(&mut self, features: &Features, asked: &[Reading]) {
        let ctx = &mut self.ctx;
        let plan = pages::cleanup::reader(ctx);
        let missing = |op| run::missing(op, features).map(str::to_string);
        macro_rules! gated {
            ($field:ident, $op:expr, $queue:ident, $variant:ident, $load:expr) => {
                if asked.contains(&Reading::$variant) {
                    match missing($op) {
                        Some(package) => ctx.shared.$field = Loaded::Missing(package),
                        None => ctx.$queue($op, move || Fresh::$variant($load)),
                    }
                }
            };
        }
        gated!(
            updates,
            ops::upgrade::LIST.op,
            remote,
            Updates,
            query(ops::upgrade::LIST, &[])
        );
        gated!(
            pacnew,
            ops::pacnew::LIST.op,
            fresh,
            Pacnew,
            query(ops::pacnew::LIST, &[])
        );
        gated!(cleanup, ops::cleanup::PLAN.op, fresh, Cleanup, plan());
        gated!(
            firmware,
            ops::firmware::LIST.op,
            fresh,
            Firmware,
            query(ops::firmware::LIST, &[])
        );
    }

    fn fresh(&mut self, fresh: Fresh) {
        let s = &mut self.ctx.shared;
        match fresh {
            Fresh::Features(r) => {
                s.features = Loaded::from(r);
                if let Some(features) = s.features.ready().cloned() {
                    // The timer follows the settings and libnotify, which an install or a
                    // removal may just have changed.
                    let probed = features.clone();
                    // Awaited before the exit. From the file, which may be repaired by now.
                    super::fetch::serial(move || {
                        let (settings, unusable) = Settings::load();
                        let settings = unusable.is_none().then_some(&settings);
                        if let Err(f) = crate::integration::apply(settings, &probed) {
                            crate::warn!("update notification: {}", f.detail);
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
                if s.updates.ready().is_some_and(Pending::none) {
                    super::fetch::serial(crate::integration::withdraw);
                }
            }
            Fresh::News(r) => {
                s.news = Loaded::from(r);
                if let Some((items, _)) = s.news.ready()
                    && self.ctx.state.news_read.is_none()
                {
                    let older = data::news::seen(items);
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
                        self.ctx.remote(ops::packages::AUR_INFO.op, move || {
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

/// The readings that need an optional package, and so wait for the probe.
const GATED: [Reading; 4] = [
    Reading::Updates,
    Reading::Pacnew,
    Reading::Cleanup,
    Reading::Firmware,
];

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

/// Listens for the run of the connector, also while that is off: a run begun before goes on.
fn listen(send: impl Fn(Msg) -> bool + Send + 'static) {
    std::thread::spawn(move || {
        if let Err(e) = client::follow(|run| send(Msg::Followed(run))) {
            crate::warn!("the run of the connector is not shown: {e}");
            send(Msg::Followed(None));
        }
    });
}

/// Where pacman keeps what is installed, and its lock while it works.
const PACMAN: &str = "/var/lib/pacman";

/// Looks for what changes the system beside this program, until the app is gone.
fn watch(send: impl Fn(Msg) -> bool + Send + 'static) {
    let pacman = std::path::Path::new(PACMAN);
    let packages = move || {
        let installed = std::fs::metadata(pacman.join("local")).ok()?;
        // In the middle of its work every package would count.
        let locked = pacman.join("db.lck").exists();
        installed.modified().ok().filter(|_| !locked)
    };
    std::thread::spawn(move || {
        let mut outside = Outside::new(packages());
        loop {
            let news = match run::running() {
                true => outside.own(),
                false => outside.look(read::elsewhere(), packages()),
            };
            if !news.into_iter().all(&send) {
                return;
            }
            std::thread::sleep(USAGE);
        }
    });
}

/// What was seen of the changes from outside.
struct Outside {
    /// The area of the run of another manager.
    run: Option<&'static str>,
    /// When the packages changed last.
    packages: Option<std::time::SystemTime>,
    /// A run explains the next change of the packages, and its end reads them anew.
    explained: bool,
}

impl Outside {
    fn new(packages: Option<std::time::SystemTime>) -> Outside {
        Outside {
            run: None,
            packages,
            explained: false,
        }
    }

    /// A run goes on here.
    fn own(&mut self) -> Vec<Msg> {
        self.explained = true;
        Vec::new()
    }

    fn look(
        &mut self,
        run: Option<&'static str>,
        packages: Option<std::time::SystemTime>,
    ) -> Vec<Msg> {
        let mut news = Vec::new();
        if run != self.run {
            self.run = run;
            self.explained = true;
            news.push(Msg::Elsewhere(run));
        }
        // None while pacman works.
        if run.is_none() && packages.is_some() {
            if packages != self.packages && !self.explained {
                news.push(Msg::Packages);
            }
            (self.packages, self.explained) = (packages, false);
        }
        news
    }
}

/// Of the foreign packages, those the AUR does not know.
fn load_dropped(foreign: &[String]) -> Result<Vec<String>, Failure> {
    let args: Vec<&str> = foreign.iter().map(String::as_str).collect();
    let found = query(ops::packages::AUR_INFO, &args)?;
    Ok(data::aur::unknown(foreign, &found))
}

/// The feed, or the copy from the last time it was reached.
fn load_news() -> Result<(Vec<data::news::Item>, bool), Failure> {
    let archive = crate::paths::news_archive();
    let kept: Vec<data::news::Item> = std::fs::read_to_string(&archive)
        .ok()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();
    match query(ops::upgrade::NEWS, &[]) {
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
            if let Err(e) = crate::files::write_atomic(&archive, &json) {
                crate::warn!("news not kept: {e}");
            }
        }),
        Err(e) => crate::warn!("news not kept: {e}"),
    }
}

fn load_services() -> Result<Vec<data::services::Service>, Failure> {
    use ops::services::scope;
    let user = std::thread::spawn(|| query(ops::services::LIST, &[scope(true)]));
    let mut all = query(ops::services::LIST, &[scope(false)])?;
    // Without a service manager of the user's own, as over ssh, the system's still count.
    match user.join() {
        Ok(Ok(user)) => all.extend(user),
        Ok(Err(f)) => crate::warn!("services of the user: {}", f.detail),
        Err(_) => crate::warn!("services of the user: panicked"),
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::features::Status;

    /// An app without a page, which tells nobody what it read.
    fn app() -> App {
        App {
            pages: Vec::new(),
            next: 0,
            ctx: Ctx::detached(),
            quit: false,
            unfocused: false,
            reminder: None,
        }
    }

    #[test]
    fn a_reload_reads_what_it_is_asked_for() {
        let (probe, state) = (ops::features::PROBE.op, ops::system::STATE.op);
        let (services, errors) = (ops::services::LIST.op, ops::system::ERRORS.op);
        let mut app = app();
        // The start reads everything, and what needs an optional package waits for the probe.
        app.start();
        let free = [
            probe,
            state,
            ops::upgrade::NEWS.op,
            ops::packages::INSTALLED.op,
            services,
            errors,
            ops::mirrors::LIST.op,
        ];
        assert_eq!(app.ctx.started(), free);
        let fwupd = ("fwupd".to_string(), Status::Ok(String::new()));
        let features = Features {
            list: vec![fwupd],
            ..Features::default()
        };
        app.fresh(Fresh::Features(Ok(features.clone())));
        let gated = [
            ops::upgrade::LIST.op,
            ops::pacnew::LIST.op,
            ops::cleanup::PLAN.op,
            ops::firmware::LIST.op,
        ];
        assert_eq!(app.ctx.started(), gated);

        // Asked twice before it is due, a reload reads each value once, and only those.
        app.ctx.changed(&[Reading::Services, Reading::Journal]);
        app.ctx.changed(&[Reading::Journal]);
        assert!(app.ctx.busy());
        let before = app.ctx.generation;
        app.handle(Msg::Resize);
        assert_eq!(app.ctx.started(), [services, errors]);
        assert_eq!(app.ctx.generation, before + 1);
        // The value shown stays until the new one is there.
        assert_eq!(app.ctx.features(), Some(&features));

        // What needs an optional package is read at once where the probe has its answer.
        app.ctx.changed(&[Reading::Firmware, Reading::System]);
        app.handle(Msg::Resize);
        assert_eq!(app.ctx.started(), [ops::firmware::LIST.op, state]);
        // Without one it waits for a probe, as it does where the run changes the packages.
        for (asked, known) in [
            (Reading::Cleanup, Loaded::Loading),
            (Reading::Features, Loaded::Ready(features)),
        ] {
            app.ctx.shared.features = known;
            app.ctx.changed(&[asked]);
            app.handle(Msg::Resize);
            assert_eq!(app.ctx.started(), [probe], "{asked:?}");
        }
        // A package that is not there is told, not asked.
        app.fresh(Fresh::Features(Ok(Features::default())));
        assert_eq!(app.ctx.started(), &gated[..3]);
        let missing = matches!(&app.ctx.shared.firmware, Loaded::Missing(p) if p == "fwupd");
        assert!(missing);

        // After a failed probe the next run asks again, whatever it changed.
        let failed = Failure::new(probe, "timeout");
        app.fresh(Fresh::Features(Err(failed)));
        app.ctx.changed(&[Reading::Journal]);
        app.handle(Msg::Resize);
        assert_eq!(app.ctx.started(), [probe, errors]);
        app.fresh(Fresh::Features(Ok(Features::default())));
        assert_eq!(app.ctx.started(), &gated[..3]);

        // A run that changes nothing counts, and reads nothing.
        let before = app.ctx.generation;
        app.ctx.changed(&[]);
        app.handle(Msg::Resize);
        assert_eq!(app.ctx.started(), []);
        assert_eq!(app.ctx.generation, before + 1);
        assert!(!app.ctx.busy());
    }

    #[test]
    fn what_a_followed_run_changed_is_read_once_it_ended() {
        let run = |state: &str| {
            let run = serde_json::json!({
                "id": 7, "operation": "services user", "title": "x", "state": state,
            });
            Msg::Followed(client::crossed(run))
        };
        let mut app = app();
        app.push(Box::new(pages::home::HomePage::new()));
        // One that had ended before changed nothing since the start.
        for state in ["failed", "running", "stopping"] {
            app.handle(run(state));
            assert_eq!(app.ctx.generation, 0, "{state}");
        }
        app.handle(run("done"));
        assert_eq!(app.ctx.generation, 1);
        app.ctx.started();
        app.handle(Msg::Followed(None));
        assert_eq!(app.ctx.generation, 1);
        // The service died with its run.
        app.handle(run("running"));
        app.handle(Msg::Followed(None));
        assert_eq!(app.ctx.generation, 2);
    }

    /// A page as busy as told, and named.
    struct Engaged(bool);

    impl Page for Engaged {
        fn title(&self) -> String {
            "before".into()
        }
        fn draw(&mut self, _: ratatui::layout::Rect, _: &mut ratatui::buffer::Buffer, _: &mut Ctx) {
        }
        fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
            Vec::new()
        }
        fn key(&mut self, _: Key, _: &mut Ctx) -> Flow {
            Flow::Ignored
        }
        fn engaged(&self) -> bool {
            self.0
        }
        fn question(&self) -> Option<String> {
            self.0.then(|| "Import it?".into())
        }
    }

    #[test]
    fn the_path_stands_above_every_page_but_the_card() {
        let mut app = app();
        app.push(Box::new(pages::home::HomePage::new()));
        app.push(Box::new(pages::settings::SettingsPage::new(None)));
        let backend = ratatui::backend::TestBackend::new(100, 29);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let mut rows = |app: &mut App| {
            let shown = terminal.draw(|frame| app.draw(frame)).unwrap().buffer;
            let rows = shown.content().chunks(100);
            rows.map(|row| row.iter().map(|cell| cell.symbol()).collect())
                .collect::<Vec<String>>()
        };
        let before = rows(&mut app);
        assert!(
            before[1].contains("System Manager › Settings"),
            "{before:?}"
        );
        app.push(Box::new(pages::settings::AboutPage::new()));
        let card = rows(&mut app);
        assert!(card[..4].concat().trim().is_empty(), "{card:?}");
        assert!(card[27].contains("esc back"), "{card:?}");
        assert!(card[27].trim_end().ends_with(crate::version()), "{card:?}");
        // In a larger window the keys stand at its bottom, as on every page.
        let backend = ratatui::backend::TestBackend::new(100, 80);
        let mut large = ratatui::Terminal::new(backend).unwrap();
        let mut keys = |app: &mut App| {
            let shown = large.draw(|frame| app.draw(frame)).unwrap().buffer;
            let text = |row: &[ratatui::buffer::Cell]| -> String {
                row.iter().map(|cell| cell.symbol()).collect()
            };
            let mut rows = shown.content().chunks(100);
            rows.position(|row| text(row).contains("esc "))
        };
        assert_eq!(keys(&mut app), Some(78));
        app.handle(Msg::Key(Key::Esc));
        assert_eq!(keys(&mut app), Some(78));
        assert_eq!(rows(&mut app)[..4], before[..4]);
    }

    #[test]
    fn another_start_shows_its_page_unless_the_person_is_engaged() {
        let show = |engaged, target| {
            let mut app = app();
            app.push(Box::new(pages::home::HomePage::new()));
            app.push(Box::new(Engaged(engaged)));
            let (took, _) = std::sync::mpsc::sync_channel(1);
            app.handle(Msg::Show(target, took));
            let titles = app.pages.iter().skip(1).map(|(_, page)| page.title());
            titles.collect::<Vec<_>>()
        };
        assert_eq!(show(false, Some(Target::News)), ["News"]);
        assert_eq!(show(true, Some(Target::News)), ["before"]);
        assert_eq!(show(false, None), ["before"]);
    }

    #[test]
    fn another_start_takes_back_what_the_choice_it_closes_previewed() {
        let mut app = app();
        app.push(Box::new(pages::home::HomePage::new()));
        for target in [Target::TextSize, Target::Mode, Target::Theme] {
            for page in target.open(&mut app.ctx) {
                app.push(page);
            }
            let before = (app.ctx.text_scale(), app.ctx.style.background);
            let (_, page) = app.pages.last_mut().unwrap();
            app.ctx.shown(&mut **page);
            app.handle(Msg::Key(Key::Down));
            assert_ne!((app.ctx.text_scale(), app.ctx.style.background), before);
            let (took, _) = std::sync::mpsc::sync_channel(1);
            app.handle(Msg::Show(Some(Target::News), took));
            assert_eq!((app.ctx.text_scale(), app.ctx.style.background), before);
        }
    }

    /// Another program may know of an update this one has not seen.
    #[test]
    fn another_start_reads_everything_anew_unless_the_person_is_engaged() {
        for (engaged, target, reads, checks) in [
            (false, Some(Target::Upgrade), true, true),
            (false, Some(Target::News), true, false),
            (false, None, true, false),
            (true, Some(Target::Upgrade), false, false),
        ] {
            let mut app = app();
            app.ctx.shared.updates = Loaded::Ready(Pending::default());
            app.push(Box::new(pages::home::HomePage::new()));
            app.push(Box::new(Engaged(engaged)));
            let (took, _) = std::sync::mpsc::sync_channel(1);
            app.handle(Msg::Show(target, took));
            assert_eq!(app.ctx.generation, u64::from(reads), "{target:?}");
            assert_eq!(app.ctx.checking(), checks, "{target:?}");
            let (_, page) = app.pages.last_mut().unwrap();
            let shown = app.ctx.shown(&mut **page);
            assert!(!shown.contains("up to date"), "{shown}");
        }
    }

    #[test]
    fn a_page_nobody_touched_makes_way_for_another_start() {
        for &target in crate::target::HOME.concat().iter() {
            // They ask as soon as they open.
            if [Target::Finish, Target::Reboot].contains(&target) {
                continue;
            }
            let mut ctx = Ctx::detached();
            for page in target.open(&mut ctx) {
                assert!(!page.engaged(), "{target:?}");
            }
        }
    }

    #[test]
    fn a_question_is_unseen_only_in_a_window_without_the_focus() {
        for (asks, focus, unseen) in [
            (true, None, false),
            (true, Some(true), false),
            (true, Some(false), true),
            (false, Some(false), false),
        ] {
            let mut app = app();
            app.push(Box::new(Engaged(asks)));
            focus.into_iter().for_each(|focused| app.focus(focused));
            assert_eq!(app.unseen().is_some(), unseen, "{asks} {focus:?}");
        }
    }

    #[test]
    fn the_run_of_another_manager_shows_until_it_ended_and_is_read_anew() {
        let mut app = app();
        app.push(Box::new(pages::home::HomePage::new()));
        app.handle(Msg::Elsewhere(Some("cleanup")));
        assert!(!app.ctx.updating());
        app.handle(Msg::Elsewhere(Some("upgrade")));
        assert!(app.ctx.updating());
        let mut home = pages::home::HomePage::new();
        assert!(app.ctx.shown(&mut home).contains("running"));
        assert_eq!(app.ctx.generation, 0);
        app.handle(Msg::Elsewhere(None));
        assert!(!app.ctx.updating());
        assert_eq!(app.ctx.generation, 1);

        // The connector tells of its own, and of its end.
        let run = serde_json::json!({
            "id": 7, "operation": "upgrade run", "title": "x", "state": "running",
        });
        app.ctx.started();
        app.ctx.followed = client::crossed(run);
        app.handle(Msg::Elsewhere(Some("upgrade")));
        app.handle(Msg::Elsewhere(None));
        assert_eq!(app.ctx.generation, 1);
        app.handle(Msg::Packages);
        assert_eq!(app.ctx.generation, 2);
    }

    #[test]
    fn packages_another_program_changed_are_told_once_it_is_done() {
        let at = |s| Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(s));
        let told = |news: Vec<Msg>| {
            let word = |msg: &Msg| match msg {
                Msg::Elsewhere(Some(_)) => "run",
                Msg::Elsewhere(None) => "end",
                Msg::Packages => "packages",
                _ => unreachable!(),
            };
            news.iter().map(word).collect::<Vec<_>>()
        };
        let mut outside = Outside::new(at(1));
        assert!(told(outside.look(None, at(1))).is_empty());
        // Its lock is there, then gone.
        assert!(told(outside.look(None, None)).is_empty());
        assert_eq!(told(outside.look(None, at(2))), ["packages"]);
        assert!(told(outside.look(None, at(2))).is_empty());
        // What a run changed is read at its end.
        assert_eq!(told(outside.look(Some("upgrade"), at(3))), ["run"]);
        assert!(told(outside.look(Some("upgrade"), at(4))).is_empty());
        assert_eq!(told(outside.look(None, at(5))), ["end"]);
        assert!(told(outside.look(None, at(5))).is_empty());
        outside.own();
        assert!(told(outside.look(None, at(6))).is_empty());
        assert_eq!(told(outside.look(None, at(7))), ["packages"]);
    }

    #[test]
    fn closing_the_window_leaves_a_followed_run_without_a_question() {
        let run = serde_json::json!({
            "id": 7, "operation": "upgrade run", "title": "x", "state": "running",
        });
        let run = client::crossed(run).unwrap();
        for (msg, quits) in [(Msg::Key(Key::Ctrl('c')), false), (Msg::Close, true)] {
            let mut app = app();
            app.push(Box::new(pages::home::HomePage::new()));
            app.push(Box::new(pages::follow::FollowPage::new(run.clone())));
            app.handle(msg);
            assert_eq!(app.done(), quits);
        }
    }
}
