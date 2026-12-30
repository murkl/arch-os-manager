//! What every page is handed: the settings, the shared values and what loads them, the style.

use std::sync::Arc;
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

use ratatui::layout::Rect;

use super::draw::Bar;
use super::portal::Desktop;
use super::theme::{DEFAULT, Theme};
use super::{Fresh, Host, Msg, PageId, Style, Tone, fetch};
use crate::connector::client;
use crate::data::cleanup::{Part, Plan};
use crate::data::firmware::Firmware;
use crate::data::journal::Entry;
use crate::data::mirrors::Mirrors;
use crate::data::news::Item;
use crate::data::packages::Installed;
use crate::data::services::Service;
use crate::data::system::System;
use crate::data::updates::Pending;
use crate::data::usage::Usage;
use crate::i18n::t;
use crate::ops::features::Features;
use crate::ops::{self, Op, Reading};
use crate::run::{self, Failure};
use crate::settings::{Settings, text_factor};
use crate::state::State;

/// A value read in the background: nothing yet, the value, or why not. A reload keeps the old value.
#[derive(Clone, Debug, Default)]
pub enum Loaded<T> {
    #[default]
    Loading,
    Ready(T),
    Failed(Failure),
    /// The operation needs this optional package, which is not installed.
    Missing(String),
}

impl Loaded<Features> {
    /// Why an action that needs something optional cannot run: `reason` where `there` does not
    /// find it, which only the optional packages tell once they are read.
    pub fn lacking(&self, there: impl FnOnce(&Features) -> bool, reason: &str) -> Option<String> {
        let why = match self {
            Loaded::Ready(features) if there(features) => return None,
            Loaded::Ready(_) => reason,
            Loaded::Loading => t("checking"),
            _ => t("unknown"),
        };
        Some(why.to_string())
    }
}

impl<T> Loaded<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Loaded::Ready(v) => Some(v),
            _ => None,
        }
    }

    /// Gives up a value still to come, for a reason that keeps it from ever coming. A value
    /// already there stays.
    pub fn give_up(&mut self, why: &Failure) {
        if matches!(self, Loaded::Loading) {
            *self = Loaded::Failed(why.clone());
        }
    }

    pub fn from(result: Result<T, Failure>) -> Loaded<T> {
        match result {
            Ok(v) => Loaded::Ready(v),
            Err(f) => Loaded::Failed(f),
        }
    }
}

/// What several pages show, read once at the start and after a run that changes it.
#[derive(Default)]
pub struct Shared {
    pub features: Loaded<Features>,
    pub system: Loaded<System>,
    pub updates: Loaded<Pending>,
    /// The news, and whether they came from the cache because the feed was out of reach.
    pub news: Loaded<(Vec<Item>, bool)>,
    pub installed: Loaded<Vec<Installed>>,
    /// Foreign packages the AUR does not know either: no update reaches them.
    pub dropped: Loaded<Vec<String>>,
    pub services: Loaded<Vec<Service>>,
    pub journal: Loaded<Vec<Entry>>,
    pub pacnew: Loaded<Vec<String>>,
    /// The plan, and the parts it holds: those the settings took, until every part is read.
    pub cleanup: Loaded<(Plan, Vec<Part>)>,
    pub mirrors: Loaded<Mirrors>,
    pub firmware: Loaded<Vec<Firmware>>,
}

/// A wait shorter than this never shows, so nothing flashes.
const GRACE: Duration = Duration::from_millis(300);
/// How long a check the person asked for shows, so a quick one is seen as well.
const CHECK: Duration = Duration::from_millis(800);
/// How long the footer tells that text was copied.
pub(super) const NOTICE: Duration = Duration::from_millis(1500);

/// A job reading a shared value or writing settings, until its value is in.
struct Load {
    id: u64,
    started: Instant,
    /// What it runs, none for a write.
    op: Option<Op>,
    /// From outside the machine: the splash does not wait for it.
    remote: bool,
}

/// The theme the settings name, by its id or by one of 2.6 and earlier, where light and dark were
/// themes of their own, else the default, which is the first.
fn chosen<'a>(themes: &'a [Theme], settings: &Settings) -> &'a Theme {
    let named = |id: &str| themes.iter().find(|t| t.id == id);
    let id = settings.theme.as_deref().unwrap_or(DEFAULT);
    let before = match id {
        "ayu-mirage" => "ayu",
        "catppuccin-frappe" | "catppuccin-latte" | "catppuccin-macchiato" | "catppuccin-mocha" => {
            "catppuccin"
        }
        "github-dark" => "github",
        "gruvbox-dark" | "gruvbox-light" => "gruvbox",
        "nord-light" => "nord",
        "one-dark" => "one",
        "solarized-dark" | "solarized-light" => "solarized",
        _ => id,
    };
    named(id).or_else(|| named(before)).unwrap_or(&themes[0])
}

/// The style of the theme the settings name, light or dark as they say or the desktop asks.
fn look(themes: &[Theme], settings: &Settings, desktop: Desktop, host: Host) -> Style {
    let light = match settings.mode() {
        "light" => true,
        "dark" => false,
        _ => desktop.light,
    };
    let colors = chosen(themes, settings).colors(light, desktop.accent);
    Style::new(&colors, host == Host::Console)
}

pub struct Ctx {
    pub settings: Settings,
    /// Why settings.yaml was not used at the start.
    pub settings_error: Option<String>,
    /// Why the settings chosen last could not be written, until a write succeeds.
    pub settings_unsaved: Option<String>,
    pub state: State,
    /// The default first.
    pub themes: Vec<Theme>,
    /// User theme files that were skipped, and why.
    pub theme_errors: Vec<String>,
    pub style: Style,
    /// The settings whose looks show, those chosen or of a preview.
    worn: Settings,
    /// What the desktop asks for.
    pub desktop: Desktop,
    pub host: Host,
    pub shared: Shared,
    /// What the machine uses, read anew every few seconds, none before the first reading.
    pub usage: Option<Usage>,
    /// The run of the connector, where it has one.
    pub(super) followed: Option<client::Run>,
    /// The area of the run another manager has.
    pub(super) elsewhere: Option<&'static str>,
    /// Counts the runs, so a page can tell its data may be stale.
    pub generation: u64,
    /// What a reload asked for reads anew, none where none is asked for.
    pub(super) reload: Option<Vec<Reading>>,
    /// The clean-up page was shown, so the plan is read of every part.
    pub whole_plan: bool,
    /// The reads of values from outside that wait for one on its way, by operation.
    queued: Vec<(Op, Box<dyn FnOnce() -> Fresh + Send>)>,
    /// Since when a check asked for shows and what it reads anew.
    pub(super) checking: Option<(Instant, Op)>,
    /// Jobs reading shared values or writing settings, oldest first.
    loads: Vec<Load>,
    load: u64,
    tx: SyncSender<Msg>,
    wake: Arc<dyn Fn() + Send + Sync>,
    pub(super) page: PageId,
    /// The action chosen, while it runs: the name of the run it starts.
    pub action: Option<String>,
    /// Where a text box is typed into this frame, for the terminal's own cursor.
    pub cursor: std::cell::Cell<Option<(u16, u16)>>,
    /// The scrollbar drawn on top this frame.
    pub(super) bar: std::cell::Cell<Option<Bar>>,
    /// The area whose scrollbar the pointer drags, and the first line it asks for.
    pub(super) drag: std::cell::Cell<Option<(Rect, usize)>>,
    /// The page on top and since when it shows.
    pub(super) shown: (PageId, Instant),
    /// When text was last copied.
    pub(super) copied: Option<Instant>,
}

impl Ctx {
    /// Styled by the theme the settings choose, nothing loaded yet.
    pub(super) fn new(
        tx: SyncSender<Msg>,
        wake: Arc<dyn Fn() + Send + Sync>,
        settings: Settings,
        settings_error: Option<String>,
        state: State,
        (themes, theme_errors): (Vec<Theme>, Vec<String>),
        host: Host,
    ) -> Ctx {
        let desktop = Desktop::default();
        Ctx {
            style: look(&themes, &settings, desktop, host),
            worn: settings.clone(),
            desktop,
            settings,
            settings_error,
            settings_unsaved: None,
            state,
            themes,
            theme_errors,
            host,
            shared: Shared::default(),
            usage: None,
            followed: None,
            elsewhere: None,
            generation: 0,
            reload: None,
            whole_plan: false,
            queued: Vec::new(),
            checking: None,
            loads: Vec::new(),
            load: 0,
            tx,
            wake,
            page: 0,
            action: None,
            cursor: Default::default(),
            bar: Default::default(),
            drag: Default::default(),
            shown: (0, Instant::now()),
            copied: None,
        }
    }

    /// The update another program started through the connector, while it goes on.
    pub fn update(&self) -> Option<&client::Run> {
        let run = self.followed.as_ref().filter(|run| run.going());
        run.filter(|run| run.op() == Some(ops::upgrade::RUN))
    }

    /// Whether an update goes on in the connector or in another manager.
    pub fn updating(&self) -> bool {
        self.update().is_some() || self.elsewhere == Some(ops::upgrade::RUN.area.name)
    }

    /// The first line of `area` the pointer asks for by its scrollbar.
    pub fn dragged(&self, area: Rect) -> Option<usize> {
        let (_, to) = self.drag.get().filter(|(of, _)| *of == area)?;
        Some(to)
    }

    /// Whether text was copied just now.
    pub fn copied(&self) -> bool {
        self.copied.is_some_and(|at| at.elapsed() < NOTICE)
    }

    /// Runs a job off the drawing thread and tells the page that started it once it is done.
    /// The result goes through the page's own channel: a `Fetch` or a `Task`.
    pub fn spawn(&self, job: impl FnOnce() + Send + 'static) {
        let (tx, wake, page) = (self.tx.clone(), self.wake.clone(), self.page);
        std::thread::spawn(move || {
            job();
            let _ = tx.send(Msg::Done(page));
            wake();
        });
    }

    /// Where the events of a run go: to the page that started it.
    pub fn run_sink(&self) -> impl Fn(run::Event) + Send + Sync + 'static {
        let (tx, wake, page) = (self.tx.clone(), self.wake.clone(), self.page);
        move |e| {
            let _ = tx.send(Msg::Run(page, e));
            wake();
        }
    }

    /// Hands the interface a message from another thread, and wakes it. False once it is gone.
    pub fn sender(&self) -> impl Fn(Msg) -> bool + Send + 'static {
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        move |msg| {
            let heard = tx.send(msg).is_ok();
            wake();
            heard
        }
    }

    /// Reads a shared value off the drawing thread.
    pub(super) fn fresh(&mut self, op: Op, job: impl FnOnce() -> Fresh + Send + 'static) {
        let send = self.begin(Some(op), false);
        std::thread::spawn(move || send(job()));
    }

    /// As `fresh`, for a value from outside the machine, which may take long. While one of the
    /// same operation is on its way, the read waits for its end, the latest asked for only: the
    /// newer value comes last.
    pub(super) fn remote(&mut self, op: Op, job: impl FnOnce() -> Fresh + Send + 'static) {
        if self.loads.iter().any(|l| l.remote && l.op == Some(op)) {
            self.queued.retain(|(waits, _)| *waits != op);
            self.queued.push((op, Box::new(job)));
            return;
        }
        let send = self.begin(Some(op), true);
        std::thread::spawn(move || send(job()));
    }

    /// A load has ended. A read that waited for it starts.
    pub fn loaded(&mut self, id: u64) {
        let Some(at) = self.loads.iter().position(|l| l.id == id) else {
            return;
        };
        let ended = self.loads.remove(at);
        if let (true, Some(op)) = (ended.remote, ended.op)
            && let Some(at) = self.queued.iter().position(|(waits, _)| *waits == op)
        {
            let (op, job) = self.queued.remove(at);
            self.remote(op, job);
        }
    }

    /// Notes a load, and returns what sends its value and then its end.
    fn begin(&mut self, op: Option<Op>, remote: bool) -> impl FnOnce(Fresh) + Send + 'static {
        self.load += 1;
        let id = self.load;
        self.loads.push(Load {
            id,
            started: Instant::now(),
            op,
            remote,
        });
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        move |fresh| {
            let _ = tx.send(Msg::Fresh(fresh));
            let _ = tx.send(Msg::Loaded(id));
            wake();
        }
    }

    /// Reads every shared value anew once this machine is read to its end. Asked again
    /// meanwhile, it still happens once.
    pub fn reload(&mut self) {
        self.changed(Reading::ALL);
    }

    /// As `reload`, for the shared values a run changed alone.
    pub fn changed(&mut self, readings: &[Reading]) {
        let asked = self.reload.get_or_insert_default();
        for reading in readings {
            if !asked.contains(reading) {
                asked.push(*reading);
            }
        }
    }

    /// Tells other programs that a run began or ended, where they may listen.
    pub fn announce(&self) {
        if self.settings.connector == Some(true) {
            fetch::serial(client::announce);
        }
    }

    /// What tells other programs how a run stands, where they may listen.
    pub fn teller(&self) -> Option<client::Teller> {
        (self.settings.connector == Some(true)).then(client::Teller::start)
    }

    /// Whether a reload asked for can start: a value from outside still on its way holds none
    /// up, as `remote` reads it in turn.
    pub fn due(&self) -> bool {
        self.reload.is_some() && self.loads.iter().all(|l| l.remote)
    }

    /// A reload the person asked for: the page shows that it checks, for `CHECK` at least.
    pub fn recheck(&mut self, op: Op) {
        self.reload();
        self.checking = Some((Instant::now(), op));
    }

    /// Whether a check asked for is under way or just ended: its value or the probe it waits for
    /// is read anew.
    pub fn checking(&self) -> bool {
        self.checking.is_some_and(|(since, value)| {
            let reads = self.reads(value) || self.reads(ops::features::PROBE.op);
            self.reload.is_some() || reads || since.elapsed() < CHECK
        })
    }

    /// Whether a value of this operation is on its way.
    pub fn reads(&self, op: Op) -> bool {
        self.loads.iter().any(|l| l.op == Some(op))
    }

    /// Something loads in the background.
    pub fn busy(&self) -> bool {
        !self.loads.is_empty() || self.reload.is_some()
    }

    /// Whether a wait begun at `since` lasted long enough to show.
    pub fn waited(&self, since: Instant) -> bool {
        since.elapsed() >= GRACE
    }

    /// Whether the page on top waited long enough to show that it waits.
    pub fn page_waited(&self) -> bool {
        self.waited(self.shown.1)
    }

    /// Something loads long enough in the background for the header to show it.
    pub fn busy_shown(&self) -> bool {
        self.loads.iter().any(|l| self.waited(l.started))
    }

    /// Something of this machine still loads, which the splash waits for.
    pub fn settling(&self) -> bool {
        self.loads.iter().any(|l| !l.remote) || self.reload.is_some()
    }

    /// What the oldest job the splash waits for does.
    pub fn doing(&self) -> Option<&'static str> {
        let mut near = self.loads.iter().filter(|l| !l.remote);
        near.find_map(|l| l.op).map(Op::title)
    }

    /// What a row says while its value is still being read: the spinner, in the accent colour,
    /// and not dimmed, once the page or a load waited long enough.
    pub fn loading(&self) -> (String, Tone, bool) {
        let spinner = if self.page_waited() || self.busy_shown() {
            self.style.spinner()
        } else {
            ""
        };
        (spinner.into(), Tone::Accent, false)
    }

    /// Writes on the thread of `fetch::serial`, and sends what came of it as a shared value.
    fn store(&mut self, job: impl FnOnce() -> Fresh + Send + 'static) {
        let send = self.begin(None, false);
        fetch::serial(move || send(job()));
    }

    /// Changes the settings here, for the operations and, behind the interface, in their file,
    /// which another window may have changed meanwhile. A failure shows in Settings.
    pub fn set(&mut self, change: impl Fn(&mut Settings) + Send + 'static) {
        change(&mut self.settings);
        run::configure(&self.settings, self.features());
        self.store(move || Fresh::Saved(Settings::update(change)));
    }

    pub fn theme(&self) -> &Theme {
        chosen(&self.themes, &self.settings)
    }

    /// Looks as the settings say, which takes a preview back.
    pub fn dress(&mut self) {
        self.wear(self.settings.clone());
    }

    /// Looks as these settings say, chosen or not.
    pub fn wear(&mut self, settings: Settings) {
        self.worn = settings;
        self.follow(self.desktop);
    }

    /// Takes what the desktop asks for, which shows where the settings or a preview follow it.
    pub fn follow(&mut self, desktop: Desktop) {
        self.desktop = desktop;
        self.style = look(&self.themes, &self.worn, desktop, self.host);
    }

    /// How many times as large text is to show.
    pub fn text_scale(&self) -> f64 {
        text_factor(self.worn.text_size()).unwrap_or(self.desktop.text)
    }

    pub fn features(&self) -> Option<&Features> {
        self.shared.features.ready()
    }

    /// The diff tool operations get, none while unknown.
    pub fn diff_tool(&self) -> Option<&str> {
        self.features()?
            .diff_tool(self.settings.diff_tool.as_deref())
    }

    /// Whether an operation can run here, unknown while the packages are still being checked.
    pub fn available(&self, op: Op) -> bool {
        self.features().is_some_and(|f| run::available(op, f))
    }
}

#[cfg(test)]
impl Ctx {
    /// A context of the default settings, which tells nobody what was read.
    pub fn detached() -> Ctx {
        let (tx, _) = std::sync::mpsc::sync_channel(1);
        let (settings, state) = Default::default();
        let themes = super::theme::all();
        Ctx::new(
            tx,
            Arc::new(|| {}),
            settings,
            None,
            state,
            themes,
            Host::Window,
        )
    }

    /// The operations whose values are on their way, oldest first, taken as arrived.
    pub fn started(&mut self) -> Vec<Op> {
        self.loads.drain(..).filter_map(|load| load.op).collect()
    }

    /// What a page shows, its rows one after the other.
    pub fn shown(&mut self, page: &mut dyn super::Page) -> String {
        let area = ratatui::layout::Rect::new(0, 0, 60, 20);
        let mut buf = ratatui::buffer::Buffer::empty(area);
        page.draw(area, &mut buf, self);
        buf.content().iter().map(|cell| cell.symbol()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_of_2_6_is_the_one_it_is_part_of_unless_a_file_has_its_id() {
        let mut ctx = Ctx::detached();
        let theme = |id: &str, ctx: &mut Ctx| {
            ctx.settings.theme = Some(id.into());
            ctx.theme().id.clone()
        };
        for (id, old) in [
            ("default", "adwaita-dark adwaita-light nightfox palenight"),
            ("ayu", "ayu-mirage"),
            (
                "catppuccin",
                "catppuccin-frappe catppuccin-latte catppuccin-macchiato catppuccin-mocha",
            ),
            ("dracula", "dracula"),
            ("everforest", "everforest"),
            ("github", "github-dark"),
            ("gruvbox", "gruvbox-dark gruvbox-light"),
            ("kanagawa", "kanagawa"),
            ("monokai-pro", "monokai-pro"),
            ("nord", "nord nord-light"),
            ("one", "one-dark"),
            ("rose-pine", "rose-pine"),
            ("solarized", "solarized-dark solarized-light"),
            ("tokyo-night", "tokyo-night"),
            // Never the id of a theme.
            ("default", "auto dark light nord-mine"),
        ] {
            for old in old.split(' ') {
                assert_eq!(theme(old, &mut ctx), id, "{old}");
            }
        }
        for id in ["adwaita-light", "gruvbox-dark", "dark"] {
            let mut own = ctx.themes[1].clone();
            own.id = id.into();
            ctx.themes.push(own);
            assert_eq!(theme(id, &mut ctx), id);
        }
    }

    #[test]
    fn a_missing_package_is_told_only_once_it_is_known() {
        let failed = Loaded::Failed(Failure::new(ops::features::PROBE.op, "offline"));
        let ready = Loaded::Ready(Features::default());
        let lacking = |features: &Loaded<Features>, there| {
            let reason = features.lacking(|_| there, "needs reflector");
            reason.unwrap_or_default()
        };
        assert_eq!(lacking(&Loaded::Loading, true), "checking");
        assert_eq!(lacking(&failed, true), "unknown");
        assert_eq!(lacking(&ready, false), "needs reflector");
        assert_eq!(lacking(&ready, true), "");
    }
}
