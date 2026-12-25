//! The interface: pages on a stack, drawn into a cell grid that a terminal or a window shows.

mod app;
mod detail;
mod draw;
mod editor;
mod fetch;
mod gauge;
mod highlight;
pub(crate) mod icon;
mod input;
mod list;
mod logo;
mod pages;
mod raster;
mod signs;
mod style;
mod target;
pub(crate) mod term;
pub(crate) mod theme;
pub(crate) mod window;

pub use app::App;
#[cfg(test)]
pub use draw::card;
pub use fetch::settle;
pub use style::Style;
pub use target::{PAGES, Target, commands};

use std::sync::mpsc::SyncSender;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::data::cleanup::Plan;
use crate::data::firmware::Firmware;
use crate::data::journal::Entry;
use crate::data::mirrors::Mirrors;
use crate::data::news::Item;
use crate::data::packages::Installed;
use crate::data::services::Service;
use crate::data::system::System;
use crate::data::updates::Pending;
use crate::data::usage::Usage;
use crate::ops::features::Features;
use crate::ops::{self, Op};
use crate::run::{self, Failure};
use crate::settings::Settings;
use crate::state::State;
use crate::ui::theme::Theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Enter,
    Esc,
    Backspace,
    /// Many terminals send it as ^H.
    CtrlBackspace,
    Delete,
    Tab,
    BackTab,
    Up,
    Down,
    Left,
    Right,
    CtrlLeft,
    CtrlRight,
    PageUp,
    PageDown,
    Home,
    End,
    /// A notch of the mouse wheel: a list moves as with the arrows, facts above actions scroll.
    WheelUp,
    WheelDown,
}

/// What a key means outside a text box. In front of one, only the keys that cannot be typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Up,
    Down,
    PageUp,
    PageDown,
    Top,
    Bottom,
    Open,
    Back,
    Quit,
    Filter,
}

impl Key {
    pub fn nav(self, typing: bool) -> Option<Nav> {
        let nav = match self {
            Key::Up | Key::WheelUp => Nav::Up,
            Key::Down | Key::WheelDown => Nav::Down,
            Key::PageUp => Nav::PageUp,
            Key::PageDown => Nav::PageDown,
            Key::Enter => Nav::Open,
            Key::Esc => Nav::Back,
            Key::Ctrl('c') => Nav::Quit,
            _ if typing => return None,
            Key::Home | Key::Char('g') => Nav::Top,
            Key::End | Key::Char('G') => Nav::Bottom,
            Key::Char('k') => Nav::Up,
            Key::Char('j') => Nav::Down,
            Key::Char('l') | Key::Right => Nav::Open,
            Key::Char('h') | Key::Left | Key::Backspace => Nav::Back,
            Key::Char('q') => Nav::Quit,
            Key::Char('f') | Key::Char('/') => Nav::Filter,
            _ => return None,
        };
        Some(nav)
    }

    /// Whether holding the key repeats it: moving and typing do, everything else happens once
    /// per press, so a held enter answers no question that follows.
    pub fn repeats(self, typing: bool) -> bool {
        matches!(
            self.nav(false),
            Some(Nav::Up | Nav::Down | Nav::PageUp | Nav::PageDown)
        ) || typing
            && matches!(
                self,
                Key::Char(_)
                    | Key::Backspace
                    | Key::CtrlBackspace
                    | Key::Ctrl('w')
                    | Key::Delete
                    | Key::Left
                    | Key::Right
                    | Key::CtrlLeft
                    | Key::CtrlRight
            )
    }

    /// The bytes a terminal sends for the key, for the details view of a run. `application` is
    /// the cursor key mode a program sets, as less does, which reads arrows only in it.
    pub fn bytes(self, application: bool) -> Vec<u8> {
        match self {
            Key::Up | Key::Down | Key::Right | Key::Left | Key::Home | Key::End if application => {
                let last = match self {
                    Key::Up => b'A',
                    Key::Down => b'B',
                    Key::Right => b'C',
                    Key::Left => b'D',
                    Key::Home => b'H',
                    _ => b'F',
                };
                vec![0x1b, b'O', last]
            }
            Key::Char(c) => c.to_string().into_bytes(),
            Key::Ctrl(c) => match c.to_ascii_lowercase() {
                c @ ('a'..='z' | '@' | '[' | '\\' | ']' | '^' | '_' | ' ') => {
                    vec![(c as u8) & 0x1f]
                }
                c @ '4'..='7' => vec![c as u8 - b'4' + 0x1c],
                _ => Vec::new(),
            },
            Key::Enter => b"\r".to_vec(),
            Key::Esc => b"\x1b".to_vec(),
            Key::Backspace => b"\x7f".to_vec(),
            Key::CtrlBackspace => b"\x08".to_vec(),
            Key::Delete => b"\x1b[3~".to_vec(),
            Key::Tab => b"\t".to_vec(),
            Key::BackTab => b"\x1b[Z".to_vec(),
            // The wheel scrolls. Typed, it would answer a question with an arrow.
            Key::WheelUp | Key::WheelDown => Vec::new(),
            Key::Up => b"\x1b[A".to_vec(),
            Key::Down => b"\x1b[B".to_vec(),
            Key::Right => b"\x1b[C".to_vec(),
            Key::Left => b"\x1b[D".to_vec(),
            Key::CtrlRight => b"\x1b[1;5C".to_vec(),
            Key::CtrlLeft => b"\x1b[1;5D".to_vec(),
            Key::PageUp => b"\x1b[5~".to_vec(),
            Key::PageDown => b"\x1b[6~".to_vec(),
            Key::Home => b"\x1b[H".to_vec(),
            Key::End => b"\x1b[F".to_vec(),
        }
    }
}

/// The step of what moves: a running bar moves a cell, the spinner turns every third. The
/// drivers wake on the beat rather than a while after the last event, so every frame stands
/// exactly as long as the next.
pub const BEAT: Duration = Duration::from_millis(40);
/// A frame of what moves smoothly, and the shortest time between two draws.
pub const FRAME: Duration = Duration::from_millis(16);
/// The beat of a page where nothing moves.
const IDLE: Duration = Duration::from_millis(500);

/// The start every animation counts from.
fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// Beats of `pace` passed by `now`.
pub fn beats(now: Instant, pace: Duration) -> u64 {
    (now.saturating_duration_since(epoch()).as_nanos() / pace.as_nanos()) as u64
}

/// The first beat of `pace` after `now`, or the start where `now` lies before it.
pub fn next_beat(now: Instant, pace: Duration) -> Instant {
    let start = epoch();
    if now < start {
        return start;
    }
    start + Duration::from_nanos((beats(now, pace) + 1) * pace.as_nanos() as u64)
}

pub type PageId = u64;

/// Messages waiting for the interface at most. A run that prints faster than the interface takes
/// it waits at its terminal, rather than filling memory: some 8 MiB of output at most.
pub const QUEUE: usize = 1024;

pub enum Msg {
    Key(Key),
    /// A key held down, sent again by the keyboard's repeat.
    Held(Key),
    Tick,
    Resize,
    /// A job a page started is done: its result waits in the page's own channel.
    Done(PageId),
    Run(PageId, run::Event),
    Fresh(Fresh),
    /// A reading job sent its value: its load ends.
    Loaded(u64),
    Usage(Usage),
    /// Text pasted into the terminal as one, typed where a text box has the keys.
    Paste(String),
    /// The window copied the marked text.
    Copied,
    /// The process is asked to end, or its terminal is gone.
    Quit,
}

/// Ends the interface the way a key does once the process is asked to end or its terminal is
/// gone, so the terminal is restored and what waits for the disk is written.
pub fn end_on_signals(tx: SyncSender<Msg>, wake: Arc<dyn Fn() + Send + Sync>) {
    use signal_hook::consts::{SIGHUP, SIGTERM};
    match signal_hook::iterator::Signals::new([SIGTERM, SIGHUP]) {
        Ok(mut signals) => {
            std::thread::spawn(move || {
                if let Some(signal) = signals.forever().next() {
                    crate::info!("signal {signal}");
                    let _ = tx.send(Msg::Quit);
                    wake();
                }
            });
        }
        Err(e) => crate::warn!("signals: {e}"),
    }
}

/// A shared value read anew.
pub enum Fresh {
    Features(Result<Features, Failure>),
    System(Result<System, Failure>),
    Updates(Result<Pending, Failure>),
    News(Result<(Vec<Item>, bool), Failure>),
    Installed(Result<Vec<Installed>, Failure>),
    Dropped(Result<Vec<String>, Failure>),
    Services(Result<Vec<Service>, Failure>),
    Journal(Result<Vec<Entry>, Failure>),
    Pacnew(Result<Vec<String>, Failure>),
    Cleanup(Result<Plan, Failure>),
    Mirrors(Result<Mirrors, Failure>),
    Firmware(Result<Vec<Firmware>, Failure>),
    /// settings.yaml written, or why not.
    Saved(Result<(), String>),
}

pub enum Flow {
    Stay,
    /// The key meant nothing here. The app applies back, quit and abort.
    Ignored,
    Push(Box<dyn Page>),
    /// Several at once, as a search result that lives below the settings page.
    PushAll(Vec<Box<dyn Page>>),
    Replace(Box<dyn Page>),
    Pop,
    Quit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Normal,
    Muted,
    Accent,
    Ok,
    Warn,
    Error,
}

/// What a key does, as the footer names it. Every page takes its words from here, so one deed
/// reads the same everywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Does {
    Choose,
    Scroll,
    Open,
    /// Opens the marked rows, this many.
    OpenMarked(usize),
    Run,
    Answer,
    Edit,
    Use,
    Hide,
    Show,
    Mark,
    Read,
    Unread,
    Details,
    Compact,
    Search,
    Filter,
    CloseSearch,
    CloseFilter,
    ClearSearch,
    /// Closes a question over the page.
    Close,
    Reload,
    Save,
    /// Closes the page. The app names it `Menu` where that leads to the start page.
    Back,
    Menu,
    Stop,
    Quit,
}

impl Does {
    pub fn label(self) -> String {
        use crate::i18n::{t, tf};
        match self {
            Does::OpenMarked(n) => return tf("open {n}", &[("n", &n)]),
            Does::Choose => t("choose"),
            Does::Scroll => t("scroll"),
            Does::Open => t("open"),
            Does::Run => t("run"),
            Does::Answer => t("answer"),
            Does::Edit => t("edit"),
            Does::Use => t("use"),
            Does::Hide => t("hide"),
            Does::Show => t("show"),
            Does::Mark => t("mark"),
            Does::Read => t("read"),
            Does::Unread => t("unread"),
            Does::Details => t("details"),
            Does::Compact => t("compact"),
            Does::Search => t("search"),
            Does::Filter => t("filter"),
            Does::CloseSearch => t("close search"),
            Does::CloseFilter => t("close filter"),
            Does::Close => t("close"),
            Does::ClearSearch => t("clear search"),
            Does::Reload => t("reload"),
            Does::Save => t("save"),
            Does::Back => t("back"),
            Does::Menu => t("main menu"),
            Does::Stop => t("stop"),
            Does::Quit => t("quit"),
        }
        .to_string()
    }
}

pub trait Page {
    /// The page's name in the header path.
    fn title(&self) -> String;
    fn draw(
        &mut self,
        area: ratatui::layout::Rect,
        buf: &mut ratatui::buffer::Buffer,
        ctx: &mut Ctx,
    );
    /// The keys the footer names, as key and what it does.
    fn hints(&self, ctx: &Ctx) -> Vec<(&'static str, Does)>;
    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow;
    /// A job of this page is done: its result is ready to take.
    fn done(&mut self, _ctx: &mut Ctx) -> Flow {
        Flow::Stay
    }
    fn run(&mut self, _event: run::Event, _ctx: &mut Ctx) -> Flow {
        Flow::Stay
    }
    /// Takes pasted text as a whole, else it is typed where a text box has the keys.
    fn paste(&mut self, _text: &str, _ctx: &mut Ctx) -> bool {
        false
    }
    fn tick(&mut self, _ctx: &mut Ctx) -> Flow {
        Flow::Stay
    }
    /// The interface is gone and a run still lives: what the page does without the person.
    fn unattended(&mut self) {}
    /// A text box has the keys, so letters are typed rather than read as commands.
    fn typing(&self) -> bool {
        false
    }
    /// Tells the wheel from the arrow keys. A terminal then hands over the mouse, and marks text
    /// only with shift held.
    fn wheel(&self) -> bool {
        false
    }
    /// Moves by itself, so the driver wakes on every beat.
    fn animating(&self, _ctx: &Ctx) -> bool {
        false
    }
    /// The beat it moves on while animating, the spinner's unless it moves smoothly.
    fn pace(&self) -> Duration {
        BEAT
    }
    /// Drawn on the whole screen, without the header and the keys.
    fn bare(&self) -> bool {
        false
    }
    /// Back closes the page beneath as well, whose action is done.
    fn closes_below(&self) -> bool {
        false
    }
}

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
        use crate::i18n::t;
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

/// What several pages show, read once at the start and after every run.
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
    pub cleanup: Loaded<Plan>,
    pub mirrors: Loaded<Mirrors>,
    pub firmware: Loaded<Vec<Firmware>>,
}

/// A wait shorter than this never shows, so nothing flashes.
pub const GRACE: Duration = Duration::from_millis(300);
/// How long a check the person asked for shows, so a quick one is seen as well.
pub const CHECK: Duration = Duration::from_millis(800);
/// How long the footer tells that text was copied.
const NOTICE: Duration = Duration::from_millis(1500);

/// A job reading a shared value or writing settings, until its value is in.
struct Load {
    id: u64,
    started: Instant,
    /// What it runs, none for a write.
    op: Option<Op>,
    /// From outside the machine: the splash does not wait for it.
    remote: bool,
}

/// The theme the settings name, else the default, else the first there is.
fn chosen<'a>(themes: &'a [Theme], settings: &Settings) -> &'a Theme {
    let id = settings
        .theme
        .as_deref()
        .unwrap_or(crate::ui::theme::DEFAULT);
    themes
        .iter()
        .find(|t| t.id == id)
        .or_else(|| themes.iter().find(|t| t.id == crate::ui::theme::DEFAULT))
        .unwrap_or(&themes[0])
}

pub struct Ctx {
    pub settings: Settings,
    /// Why settings.yaml was not used at the start.
    pub settings_error: Option<String>,
    /// Why the settings chosen last could not be written, until a write succeeds.
    pub settings_unsaved: Option<String>,
    pub state: State,
    pub themes: Vec<Theme>,
    /// User theme files that were skipped, and why.
    pub theme_errors: Vec<String>,
    pub style: Style,
    /// The console: sixteen colours and ASCII glyphs.
    pub console: bool,
    pub shared: Shared,
    /// What the machine uses, read anew every few seconds, none before the first reading.
    pub usage: Option<Usage>,
    /// Counts the runs, so a page can tell its data may be stale.
    pub generation: u64,
    /// The password was proven, or is not needed, this session.
    pub authorized: bool,
    reload: bool,
    /// The reads of values from outside that wait for one on its way, by operation.
    queued: Vec<(Op, Box<dyn FnOnce() -> Fresh + Send>)>,
    /// Since when a check asked for shows and what it reads anew.
    checking: Option<(Instant, Op)>,
    /// Jobs reading shared values or writing settings, oldest first.
    loads: Vec<Load>,
    load: u64,
    tx: SyncSender<Msg>,
    wake: Arc<dyn Fn() + Send + Sync>,
    page: PageId,
    /// The action chosen, while it runs: the name of the run it starts.
    pub action: Option<String>,
    /// Where a text box is typed into this frame, for the terminal's own cursor.
    pub cursor: std::cell::Cell<Option<(u16, u16)>>,
    /// The page on top and since when it shows.
    shown: (PageId, Instant),
    /// When text was last copied.
    copied: Option<Instant>,
}

impl Ctx {
    /// Styled by the theme the settings choose, nothing loaded yet.
    fn new(
        tx: SyncSender<Msg>,
        wake: Arc<dyn Fn() + Send + Sync>,
        settings: Settings,
        settings_error: Option<String>,
        state: State,
        (themes, theme_errors): (Vec<Theme>, Vec<String>),
        console: bool,
    ) -> Ctx {
        let style = Style::new(&chosen(&themes, &settings).colors, console);
        Ctx {
            settings,
            settings_error,
            settings_unsaved: None,
            state,
            themes,
            theme_errors,
            style,
            console,
            shared: Shared::default(),
            usage: None,
            generation: 0,
            authorized: false,
            reload: false,
            queued: Vec::new(),
            checking: None,
            loads: Vec::new(),
            load: 0,
            tx,
            wake,
            page: 0,
            action: None,
            cursor: Default::default(),
            shown: (0, Instant::now()),
            copied: None,
        }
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

    /// Hands the interface a message from another thread, and wakes it.
    pub fn sender(&self) -> impl Fn(Msg) + Send + 'static {
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        move |msg| {
            let _ = tx.send(msg);
            wake();
        }
    }

    /// Reads a shared value off the drawing thread.
    fn fresh(&mut self, op: Op, job: impl FnOnce() -> Fresh + Send + 'static) {
        let send = self.begin(Some(op), false);
        std::thread::spawn(move || send(job()));
    }

    /// As `fresh`, for a value from outside the machine, which may take long. While one of the
    /// same operation is on its way, the read waits for its end, the latest asked for only: the
    /// newer value comes last.
    fn remote(&mut self, op: Op, job: impl FnOnce() -> Fresh + Send + 'static) {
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
        self.reload = true;
    }

    /// Whether a reload asked for can start: a value from outside still on its way holds none
    /// up, as `remote` reads it in turn.
    pub fn due(&self) -> bool {
        self.reload && self.loads.iter().all(|l| l.remote)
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
            let reads = |l: &Load| l.op == Some(value) || l.op == Some(ops::features::PROBE.op);
            self.reload || self.loads.iter().any(reads) || since.elapsed() < CHECK
        })
    }

    /// Something loads in the background.
    pub fn busy(&self) -> bool {
        !self.loads.is_empty() || self.reload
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
        self.loads.iter().any(|l| !l.remote) || self.reload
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

    /// Changes the settings here and, behind the interface, in their file, which another window
    /// may have changed meanwhile. A failure shows in Settings.
    pub fn set(&mut self, change: impl Fn(&mut Settings) + Send + 'static) {
        change(&mut self.settings);
        self.store(move || Fresh::Saved(Settings::update(change)));
    }

    pub fn theme(&self) -> &Theme {
        chosen(&self.themes, &self.settings)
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
        let themes = crate::ui::theme::all();
        Ctx::new(tx, Arc::new(|| {}), settings, None, state, themes, false)
    }

    /// What a page shows, its rows one after the other.
    pub fn shown(&mut self, page: &mut dyn Page) -> String {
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
