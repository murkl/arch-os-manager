//! The interface in the terminal it was started from.

use std::io;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::{Backend, ClearType, CrosstermBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::crossterm::Command;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};
use ratatui::layout::{Position, Size};

use crate::target::Target;
use crate::ui::{App, FRAME, Host, Key, Msg};

pub fn run(start: Option<Target>) -> io::Result<()> {
    let (tx, rx) = mpsc::sync_channel(crate::run::QUEUE);
    let host = match std::env::var("TERM").is_ok_and(|t| t == "linux") {
        true => Host::Console,
        false => Host::Terminal,
    };
    let keys = tx.clone();
    std::thread::spawn(move || {
        let mut last = None;
        while let Ok(e) = event::read() {
            let msg = match e {
                Event::Key(k) if k.kind != KeyEventKind::Release => key(k).map(|key| {
                    let again = held(&mut last, key, Instant::now());
                    if again || k.kind == KeyEventKind::Repeat {
                        Msg::Held(key)
                    } else {
                        Msg::Key(key)
                    }
                }),
                Event::Mouse(m) => match m.kind {
                    MouseEventKind::ScrollUp => Some(Msg::Key(Key::WheelUp)),
                    MouseEventKind::ScrollDown => Some(Msg::Key(Key::WheelDown)),
                    _ => None,
                },
                Event::Resize(..) => Some(Msg::Resize),
                Event::Paste(text) => Some(Msg::Paste(text)),
                _ => None,
            };
            if let Some(msg) = msg
                && keys.send(msg).is_err()
            {
                break;
            }
        }
    });
    crate::ui::end_on_signals(tx.clone(), Arc::new(|| {}));
    let mut app = App::new(tx, Arc::new(|| {}), host, start);
    // A start that fails halfway has taken the terminal already.
    let mut terminal = ratatui::try_init()
        .and_then(|_| Terminal::new(Screen::new(CrosstermBackend::new(io::stdout()))))
        .inspect_err(|_| ratatui::restore())?;
    send(EnableBracketedPaste);
    let restore = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        release();
        restore(info);
    }));
    let result = (|| {
        let mut started = false;
        let mut wheel = false;
        loop {
            terminal.draw(|f| app.draw(f))?;
            if app.wheel() != wheel {
                wheel = !wheel;
                match wheel {
                    true => send(EnableMouseCapture),
                    false => send(DisableMouseCapture),
                }
            }
            if !started {
                app.start();
                started = true;
            }
            let drawn = Instant::now();
            let wake = app.wake(drawn);
            match rx.recv_timeout(wake.saturating_duration_since(drawn)) {
                Ok(msg) => {
                    app.handle(msg);
                    // What follows within a frame is drawn with it, and a flood still gets drawn.
                    let (due, budget) = (drawn + FRAME, Instant::now() + FRAME);
                    while !app.done() && Instant::now() < budget {
                        match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                            Ok(msg) => app.handle(msg),
                            Err(RecvTimeoutError::Timeout) => break,
                            Err(RecvTimeoutError::Disconnected) => return Ok(()),
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
            if !app.done() && Instant::now() >= wake {
                app.handle(Msg::Tick);
            }
            if app.done() {
                return Ok(());
            }
        }
    })();
    // A terminal that is gone fails every message to it, and an `eprintln!` that fails ends the
    // program before it has tidied up.
    if matches!(
        rustix::termios::tcgetattr(io::stderr()),
        Err(rustix::io::Errno::IO)
    ) && let Ok(null) = std::fs::File::options().write(true).open("/dev/null")
    {
        let _ = rustix::stdio::dup2_stderr(null);
    }
    release();
    ratatui::restore();
    app.attend(rx);
    result
}

/// The terminal ratatui draws into, spared what changes nothing: after an empty diff crossterm
/// still resets the colours, and ratatui sets the cursor again with every frame.
struct Screen<B> {
    inner: B,
    /// Whether the cursor shows, none before the first frame.
    shown: Option<bool>,
    /// Where the cursor stands, none once cells were written.
    cursor: Option<Position>,
}

impl<B> Screen<B> {
    fn new(inner: B) -> Screen<B> {
        Screen {
            inner,
            shown: None,
            cursor: None,
        }
    }
}

impl<B: Backend> Backend for Screen<B> {
    type Error = B::Error;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), B::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let mut content = content.peekable();
        if content.peek().is_none() {
            return Ok(());
        }
        self.cursor = None;
        self.inner.draw(content)
    }
    fn hide_cursor(&mut self) -> Result<(), B::Error> {
        if self.shown.replace(false) == Some(false) {
            return Ok(());
        }
        self.inner.hide_cursor()
    }
    fn show_cursor(&mut self) -> Result<(), B::Error> {
        if self.shown.replace(true) == Some(true) {
            return Ok(());
        }
        self.inner.show_cursor()
    }
    fn get_cursor_position(&mut self) -> Result<Position, B::Error> {
        self.inner.get_cursor_position()
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, at: P) -> Result<(), B::Error> {
        let at = at.into();
        if self.cursor.replace(at) == Some(at) {
            return Ok(());
        }
        self.inner.set_cursor_position(at)
    }
    fn clear(&mut self) -> Result<(), B::Error> {
        self.clear_region(ClearType::All)
    }
    fn clear_region(&mut self, region: ClearType) -> Result<(), B::Error> {
        self.inner.clear_region(region)
    }
    fn size(&self) -> Result<Size, B::Error> {
        self.inner.size()
    }
    fn window_size(&mut self) -> Result<WindowSize, B::Error> {
        self.inner.window_size()
    }
    fn flush(&mut self) -> Result<(), B::Error> {
        self.inner.flush()
    }
}

/// Gives the terminal back what the interface took of it.
fn release() {
    send(DisableMouseCapture);
    send(DisableBracketedPaste);
}

fn send(command: impl Command) {
    if let Err(e) = ratatui::crossterm::execute!(io::stdout(), command) {
        crate::warn!("terminal mode: {e}");
    }
}

/// Faster than a hand presses a key twice, slower than a keyboard repeats it: GNOME every 30 ms
/// and the console every 33 ms by default.
const REPEAT: Duration = Duration::from_millis(80);

/// Whether a key is held: a terminal sends its repeats as presses, so the same key again within
/// `REPEAT` of its last one counts as held.
fn held(last: &mut Option<(Key, Instant)>, key: Key, now: Instant) -> bool {
    let held = last.is_some_and(|(k, at)| k == key && now.duration_since(at) < REPEAT);
    *last = Some((key, now));
    held
}

fn key(k: KeyEvent) -> Option<Key> {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    Some(match k.code {
        KeyCode::Char('h') | KeyCode::Backspace if ctrl => Key::CtrlBackspace,
        KeyCode::Left if ctrl => Key::CtrlLeft,
        KeyCode::Right if ctrl => Key::CtrlRight,
        KeyCode::Char(c) if ctrl => Key::Ctrl(c.to_ascii_lowercase()),
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Esc,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        KeyCode::Tab => Key::Tab,
        KeyCode::BackTab => Key::BackTab,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use ratatui::style::Style;
    use ratatui::{Frame, TerminalOptions, Viewport};

    use super::*;

    type Shows = (&'static str, Option<(u16, u16)>);

    fn show(frame: &mut Frame, (text, cursor): Shows) {
        frame.buffer_mut().set_string(0, 0, text, Style::default());
        if let Some(at) = cursor {
            frame.set_cursor_position(at);
        }
    }

    /// What a terminal receives from the start through these frames to the end.
    fn written(frames: &[Shows]) -> String {
        let mut out = Vec::new();
        let viewport = Viewport::Fixed(Rect::new(0, 0, 4, 1));
        let screen = Screen::new(CrosstermBackend::new(&mut out));
        let mut terminal = Terminal::with_options(screen, TerminalOptions { viewport }).unwrap();
        for shows in frames {
            terminal.draw(|frame| show(frame, *shows)).unwrap();
        }
        drop(terminal);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_frame_writes_only_what_it_changes() {
        const RESET: &str = "\x1b[39m\x1b[49m\x1b[59m\x1b[0m";
        const HIDE: &str = "\x1b[?25l";
        const SHOW: &str = "\x1b[?25h";
        let one = format!("\x1b[1;1Hone{RESET}{HIDE}");
        // The end shows a cursor that is hidden.
        assert_eq!(written(&[("one", None)]), format!("{one}{SHOW}"));
        assert_eq!(written(&[("one", None); 3]), format!("{one}{SHOW}"));
        // The cursor appears, stands, and moves.
        let at = |x| ("one", Some((x, 0)));
        let typed = format!("{one}{SHOW}\x1b[1;2H");
        assert_eq!(written(&[("one", None), at(1), at(1)]), typed);
        let moved = format!("{typed}\x1b[1;3H");
        assert_eq!(written(&[("one", None), at(1), at(2), at(2)]), moved);
        // Written cells take the cursor with them, so it goes back to where it stood.
        let beside = format!("{typed}\x1b[1;3HE{RESET}\x1b[1;2H");
        let over = ("onE", Some((1, 0)));
        assert_eq!(written(&[("one", None), at(1), over, over]), beside);
        // It disappears once.
        let gone = [("one", None), at(1), ("one", None), ("one", None)];
        assert_eq!(written(&gone), format!("{typed}{HIDE}{SHOW}"));
    }

    #[test]
    fn a_resized_terminal_is_drawn_anew() {
        let mut terminal = Terminal::new(Screen::new(TestBackend::new(4, 1))).unwrap();
        for (left, shown) in [("xxx", "日 "), ("xxxxxx", "日本  ")] {
            // Another size leaves neither the cells nor the cursor where they were.
            terminal.backend_mut().inner = TestBackend::with_lines([left]);
            let shows = ("日本", Some((2, 0)));
            terminal.draw(|frame| show(frame, shows)).unwrap();
            let inner = &terminal.backend().inner;
            inner.assert_buffer_lines([shown]);
            assert_eq!(inner.cursor_position(), Position::new(2, 0));
        }
    }
}
