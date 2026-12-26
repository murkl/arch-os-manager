//! The interface: pages on a stack, drawn into a cell grid that a terminal or a window shows.

mod app;
mod ctx;
mod draw;
mod fetch;
mod highlight;
pub(crate) mod icon;
mod logo;
mod pages;
mod raster;
mod signs;
mod style;
mod target;
pub(crate) mod term;
pub(crate) mod theme;
mod widgets;
pub(crate) mod window;

pub use app::App;
pub use ctx::{Ctx, Loaded};
#[cfg(test)]
pub use draw::card;
pub use fetch::settle;
pub use style::Style;

use std::io;
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::{Buffer, Cell, CellWidth};
use ratatui::layout::{Position, Rect, Size};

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
use crate::ops::features::Features;
use crate::run::{self, Failure};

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

/// The cell grid ratatui draws into. A terminal or a window shows it once it changed, so a frame
/// that looks as the one before costs neither of them anything.
struct Grid {
    buffer: Buffer,
    /// Where ratatui put the cursor of a text box, none while no box is typed into.
    cursor: Option<Position>,
    /// A cell, the cursor or the size changed since the grid was last shown.
    changed: bool,
}

impl Grid {
    /// A grid to draw into, which nothing has shown yet.
    fn terminal() -> Terminal<Grid> {
        Terminal::new(Grid {
            buffer: Buffer::empty(Rect::new(0, 0, 80, 24)),
            cursor: None,
            changed: true,
        })
        .expect("an in-memory grid")
    }

    /// Takes the size of `area`, and returns whether it had another.
    fn fit(&mut self, area: Rect) -> bool {
        let other = self.buffer.area != area;
        if other {
            self.buffer = Buffer::empty(area);
            self.changed = true;
        }
        other
    }
}

impl Backend for Grid {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        for (x, y, cell) in content {
            if let Some(c) = self.buffer.cell_mut((x, y)) {
                *c = cell.clone();
                self.changed = true;
            }
            // A wide character covers the cells after it, which ratatui leaves out, as a
            // terminal overwrites them by itself.
            for covered in 1..cell.cell_width() {
                if let Some(c) = self.buffer.cell_mut((x + covered, y)) {
                    *c = cell.clone();
                    c.set_symbol(" ");
                }
            }
        }
        Ok(())
    }
    fn hide_cursor(&mut self) -> io::Result<()> {
        self.changed |= self.cursor.take().is_some();
        Ok(())
    }
    // Shown wherever ratatui put it, so this has nothing left to do.
    fn show_cursor(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn get_cursor_position(&mut self) -> io::Result<Position> {
        Ok(self.cursor.unwrap_or(Position::ORIGIN))
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, at: P) -> io::Result<()> {
        let at = Some(at.into());
        self.changed |= self.cursor != at;
        self.cursor = at;
        Ok(())
    }
    fn clear(&mut self) -> io::Result<()> {
        self.buffer.reset();
        self.changed = true;
        Ok(())
    }
    fn clear_region(&mut self, _: ClearType) -> io::Result<()> {
        self.clear()
    }
    fn size(&self) -> io::Result<Size> {
        Ok(self.buffer.area.as_size())
    }
    fn window_size(&mut self) -> io::Result<WindowSize> {
        Ok(WindowSize {
            columns_rows: self.buffer.area.as_size(),
            pixels: Size::default(),
        })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub type PageId = u64;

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
/// gone, so the terminal is restored and what waits for the disk is written. Every signal is
/// taken, so none ends the process while it stays with a run it left.
pub fn end_on_signals(tx: SyncSender<Msg>, wake: Arc<dyn Fn() + Send + Sync>) {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_else(|e| {
        crate::warn!("signals: {e}");
        String::new()
    });
    // An interrupt the program was started to ignore stays ignored.
    let interrupt = crate::process::ending(&status, &[SIGINT]);
    match signal_hook::iterator::Signals::new([SIGTERM, SIGHUP].into_iter().chain(interrupt)) {
        Ok(mut signals) => {
            std::thread::spawn(move || {
                for signal in signals.forever() {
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
    Cleanup(Result<(Plan, Vec<Part>), Failure>),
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ratatui::Terminal;
    use ratatui::buffer::{Buffer, Cell};
    use ratatui::layout::Rect;
    use ratatui::style::Style;

    use super::Grid;

    fn sources(folder: &Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => sources(&path, found),
                false => found.push(path),
            }
        }
    }

    /// In a process of its own, as a signal stays taken for the life of a process.
    #[test]
    fn an_interrupt_ends_the_interface_and_never_the_process() {
        use signal_hook::consts::SIGINT;
        const ALONE: &str = "SM_TEST_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let name = "ui::tests::an_interrupt_ends_the_interface_and_never_the_process";
            let mut again = std::process::Command::new(std::env::current_exe().unwrap());
            let ended = again.args(["--exact", name]).env(ALONE, "1");
            let ended = ended.output().unwrap();
            let told = String::from_utf8_lossy(&ended.stdout);
            assert!(ended.status.success(), "{:?} {told}", ended.status);
            assert!(told.contains("1 passed"), "{told}");
            return;
        }
        // Started to ignore it, the program goes on ignoring it.
        let own = std::fs::read_to_string("/proc/self/status").unwrap();
        let taken = !crate::process::ending(&own, &[SIGINT]).is_empty();
        let wait = std::time::Duration::from_secs(if taken { 10 } else { 0 });
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        super::end_on_signals(tx, std::sync::Arc::new(|| {}));
        for _ in 0..2 {
            signal_hook::low_level::raise(SIGINT).unwrap();
            let quit = matches!(rx.recv_timeout(wait), Ok(super::Msg::Quit));
            assert_eq!(quit, taken);
        }
    }

    #[test]
    fn a_grid_changes_only_with_what_it_shows() {
        let mut grid = Grid::terminal();
        let mut frame = |text: &str, cursor: Option<(u16, u16)>, width| {
            grid.backend_mut().fit(Rect::new(0, 0, width, 1));
            let draw = |frame: &mut ratatui::Frame| {
                frame.buffer_mut().set_string(0, 0, text, Style::default());
                if let Some(at) = cursor {
                    frame.set_cursor_position(at);
                }
            };
            grid.draw(draw).unwrap();
            std::mem::take(&mut grid.backend_mut().changed)
        };
        assert!(frame("one", None, 4));
        assert!(!frame("one", None, 4));
        assert!(frame("two", None, 4));
        assert!(frame("two", Some((1, 0)), 4));
        assert!(!frame("two", Some((1, 0)), 4));
        assert!(frame("two", None, 4));
        assert!(frame("two", None, 5));
        assert!(!frame("two", None, 5));
    }

    #[test]
    fn a_symbol_covers_the_cells_the_buffer_gives_it() {
        let grid = Grid {
            buffer: Buffer::empty(Rect::new(0, 0, 4, 1)),
            cursor: None,
            changed: false,
        };
        let mut terminal = Terminal::new(grid).unwrap();
        for text in ["XXXX", "ｶﾞ"] {
            let draw = |frame: &mut ratatui::Frame| {
                frame.buffer_mut().set_string(0, 0, text, Style::default());
            };
            terminal.draw(draw).unwrap();
        }
        let cells = terminal.backend().buffer.content().iter();
        assert_eq!(cells.map(Cell::symbol).collect::<String>(), "ｶﾞ   ");
    }

    #[test]
    fn a_card_over_a_wide_symbol_shows_its_border() {
        let ctx = crate::ui::Ctx::detached();
        let area = Rect::new(0, 0, 72, 3);
        let grid = Grid {
            buffer: Buffer::empty(area),
            cursor: None,
            changed: false,
        };
        let mut terminal = Terminal::new(grid).unwrap();
        let rows = |buffer: &Buffer| -> Vec<String> {
            let row = |y| (0..3).map(|x| buffer[(x, y)].symbol()).collect();
            (1..3).map(row).collect()
        };
        let mut drawn = Vec::new();
        for asked in [false, true] {
            let draw = |frame: &mut ratatui::Frame| {
                let buf = frame.buffer_mut();
                for (y, text) in ["aaaa", "a日aa", "ｶﾞaa"].into_iter().enumerate() {
                    buf.set_string(0, y as u16, text, Style::default());
                }
                if asked {
                    crate::ui::card(area, buf, 3, &ctx);
                }
            };
            drawn = rows(terminal.draw(draw).unwrap().buffer);
        }
        let [_, _, corner, _, _, side] = ctx.style.glyphs.border;
        assert_eq!(drawn, [format!("a {side}"), format!("  {corner}")]);
        assert_eq!(rows(&terminal.backend().buffer), drawn);
    }

    #[test]
    fn only_the_command_line_knows_the_interface() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut found = Vec::new();
        sources(&src, &mut found);
        found.retain(|path| path.extension().is_some_and(|e| e == "rs"));
        found.retain(|path| !path.starts_with(src.join("ui")) && *path != src.join("cli.rs"));
        assert!(found.len() > 20);
        found.retain(|path| std::fs::read_to_string(path).unwrap().contains("crate::ui"));
        assert_eq!(found, Vec::<std::path::PathBuf>::new());
    }
}
