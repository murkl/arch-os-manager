//! The interface in the terminal it was started from.

use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use ratatui::crossterm::Command;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};

use crate::target::Target;
use crate::ui::{App, FRAME, Grid, Key, Msg};

pub fn run(start: Option<Target>) -> std::io::Result<()> {
    let (tx, rx) = mpsc::sync_channel(crate::run::QUEUE);
    let console = std::env::var("TERM").is_ok_and(|t| t == "linux");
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
    let mut app = App::new(tx, Arc::new(|| {}), console, start);
    // A start that fails halfway has taken the terminal already.
    let mut terminal = ratatui::try_init().inspect_err(|_| ratatui::restore())?;
    send(EnableBracketedPaste);
    let restore = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        release();
        restore(info);
    }));
    let mut grid = Grid::terminal();
    let result = (|| {
        let mut started = false;
        let mut wheel = false;
        loop {
            // The size is read here alone, so the grid and what the terminal holds agree.
            terminal.autoresize()?;
            grid.backend_mut().fit(terminal.get_frame().area());
            grid.draw(|f| app.draw(f))?;
            let frame = grid.backend_mut();
            if std::mem::take(&mut frame.changed) {
                terminal.current_buffer_mut().clone_from(&frame.buffer);
                terminal.apply_buffer_with_cursor(frame.cursor)?;
            }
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
        rustix::termios::tcgetattr(std::io::stderr()),
        Err(rustix::io::Errno::IO)
    ) && let Ok(null) = std::fs::File::options().write(true).open("/dev/null")
    {
        let _ = rustix::stdio::dup2_stderr(null);
    }
    release();
    ratatui::restore();
    app.attend(&rx);
    result
}

/// Gives the terminal back what the interface took of it.
fn release() {
    send(DisableMouseCapture);
    send(DisableBracketedPaste);
}

fn send(command: impl Command) {
    if let Err(e) = ratatui::crossterm::execute!(std::io::stdout(), command) {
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
