//! An operation on its own pseudo terminal, so pacman and its kin behave as at a console.

use std::io::Write;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::process::Stdio;
use std::sync::{Arc, Condvar, Mutex};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::pty::OpenptFlags;
use rustix::termios::{LocalModes, Winsize};

use super::{GIVEN, Op, command, pipe};
use crate::ops;
use crate::process::attach;

/// The messages that may wait for the interface or the connector. A run that prints faster than
/// they are taken waits at its terminal, rather than filling memory: some 8 MiB of output at most.
pub const QUEUE: usize = 1024;

#[derive(Debug)]
pub enum Event {
    Output(Vec<u8>),
    /// What the operation told on fd 3.
    Told(ops::Event),
    /// The exit code. A signal counts as 128 plus its number.
    Exit(i32),
}

/// What waits to be typed at most. More is dropped: the program does not read.
const INPUT: usize = 64;

/// Programs started that have not ended. The process outlives them, since only it reads what
/// they write, and a program such as pacman may die at a write nobody reads.
static LIVE: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// Whether a program started here still runs.
pub fn running() -> bool {
    *LIVE.0.lock().unwrap() > 0
}

/// Waits until every program started here has ended.
pub fn wait() {
    let (count, ended) = &LIVE;
    drop(ended.wait_while(count.lock().unwrap(), |n| *n > 0));
}

pub struct Session {
    master: Arc<OwnedFd>,
    /// What is typed, written by a thread of its own: a terminal that is full holds a write
    /// until the program reads, and the interface never waits for that.
    input: std::sync::mpsc::SyncSender<Vec<u8>>,
    /// Where sudo takes the password from before the work begins. A pipe could be opened again
    /// through /proc and read by any program of the user.
    password: Option<UnixStream>,
}

impl Session {
    pub fn start(
        op: Op,
        args: &[String],
        size: (u16, u16),
        sink: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Session, String> {
        let mut given = GIVEN.lock().unwrap().clone();
        given.shown = true;
        if op.operation.sudo {
            // Only what elevates holds shutdown off: systemctl refuses a reboot while its
            // caller's own lock blocks it.
            given.holds = op.title().to_string();
            given.password = true;
        }
        Session::spawn_with(command(op, args, &given)?, size, sink, given.password)
    }

    /// Hands `password` to the sudo that waits for it.
    pub fn hand(&mut self, password: &str) {
        let Some(sudo) = &mut self.password else {
            return;
        };
        // In two parts, as one text would be another copy.
        let handed = sudo.write_all(password.as_bytes());
        if let Err(e) = handed.and_then(|()| sudo.write_all(b"\n")) {
            crate::warn!("password not handed on: {e}");
        }
    }

    /// Runs `cmd` on a new pseudo terminal, with fd 3 for its events and, where it `elevates`,
    /// fd 4 for the password.
    pub(super) fn spawn_with(
        mut cmd: std::process::Command,
        (rows, cols): (u16, u16),
        sink: impl Fn(Event) + Send + Sync + 'static,
        elevates: bool,
    ) -> Result<Session, String> {
        let password = elevates.then(UnixStream::pair).transpose();
        let (taken, password) = password.map_err(|e| e.to_string())?.unzip();
        let master =
            rustix::pty::openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)
                .map_err(err)?;
        rustix::pty::grantpt(&master).map_err(err)?;
        rustix::pty::unlockpt(&master).map_err(err)?;
        let path = rustix::pty::ptsname(&master, Vec::new()).map_err(err)?;
        let slave = rustix::fs::open(
            path.as_c_str(),
            OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(err)?;
        let master = Arc::new(master);
        let (input, typed) = std::sync::mpsc::sync_channel::<Vec<u8>>(INPUT);
        let terminal = master.clone();
        std::thread::spawn(move || {
            for bytes in typed {
                write_all(&terminal, &bytes);
                super::sudo::wipe(bytes);
            }
        });
        let session = Session {
            master,
            input,
            password,
        };
        session.resize(rows, cols);

        let (events, events_w) = pipe().map_err(|e| e.to_string())?;
        // The reader takes events between reads of the terminal without waiting for more.
        rustix::io::ioctl_fionbio(&events, true).map_err(err)?;
        let mut fds = vec![(events_w.as_raw_fd(), 3)];
        fds.extend(taken.iter().map(|taken| (taken.as_raw_fd(), 4)));
        cmd.env("TERM", "xterm-256color")
            .stdin(Stdio::from(slave.try_clone().map_err(|e| e.to_string())?))
            .stdout(Stdio::from(slave.try_clone().map_err(|e| e.to_string())?))
            .stderr(Stdio::from(slave));
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            std::os::unix::process::CommandExt::pre_exec(&mut cmd, move || {
                rustix::process::setsid()?;
                rustix::process::ioctl_tiocsctty(BorrowedFd::borrow_raw(0))?;
                attach(&fds)
            });
        }
        let mut child = cmd.spawn().map_err(|e| format!("system-manager: {e}"))?;
        *LIVE.0.lock().unwrap() += 1;
        drop(cmd);
        drop((events_w, taken));

        let sink = Arc::new(sink);
        let (terminal, out) = (session.master.clone(), sink.clone());
        std::thread::spawn(move || relay(terminal.as_fd(), events, &*out));
        std::thread::spawn(move || {
            let code = child.wait().map_or(1, crate::process::code);
            sink(Event::Exit(code));
            *LIVE.0.lock().unwrap() -= 1;
            LIVE.1.notify_all();
        });
        Ok(session)
    }

    pub fn write(&self, bytes: &[u8]) {
        if self.input.try_send(bytes.to_vec()).is_err() {
            crate::warn!("{} bytes typed are dropped", bytes.len());
        }
    }

    /// Signals what runs in the foreground of the terminal, as the terminal itself would, so a
    /// program that reads ^C as a key of its own still receives it. The kernel sends the
    /// interrupt: a sudo that runs its command is root's and takes no signal of this user's.
    pub fn signal(&self, signal: rustix::process::Signal) {
        // TIOCSIG of <asm-generic/ioctls.h>, which pty.c of the kernel serves on the master.
        const TIOCSIG: rustix::ioctl::Opcode = rustix::ioctl::opcode::write::<i32>(b'T', 0x36);
        if signal == rustix::process::Signal::INT {
            // SAFETY: the opcode takes the number of a signal by value.
            let sent = unsafe {
                let number = signal.as_raw() as usize;
                let number = rustix::ioctl::IntegerSetter::<TIOCSIG>::new_usize(number);
                rustix::ioctl::ioctl(&*self.master, number)
            };
            if sent.is_ok() {
                return;
            }
        }
        if let Ok(group) = rustix::termios::tcgetpgrp(&*self.master) {
            let _ = rustix::process::kill_process_group(group, signal);
        }
    }

    pub fn resize(&self, rows: u16, cols: u16) {
        let size = Winsize {
            ws_row: rows.max(1),
            ws_col: cols.max(1),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let _ = rustix::termios::tcsetwinsize(&*self.master, size);
    }

    /// Whether the terminal echoes. On Linux the master reports its slave's modes.
    pub fn echoes(&self) -> bool {
        self.modes().contains(LocalModes::ECHO)
    }

    /// Whether a program reads a line it hides. The terminal is raw while sudo runs one on a
    /// terminal of its own, whatever that one asks.
    pub fn hides(&self) -> bool {
        let modes = self.modes();
        modes.contains(LocalModes::ICANON) && !modes.contains(LocalModes::ECHO)
    }

    fn modes(&self) -> LocalModes {
        rustix::termios::tcgetattr(&*self.master)
            .map_or(LocalModes::empty(), |terminal| terminal.local_modes)
    }
}

/// Reads the terminal and the operation's events, which never block, in one place. After each
/// read of the terminal the events written meanwhile go first, so an event reaches the runtime
/// before any output written after it, as the hand-over before the AUR helper's first question.
fn relay(terminal: BorrowedFd<'_>, events: OwnedFd, sink: &dyn Fn(Event)) {
    let told = |line: &[u8]| {
        ops::Event::read(line)
            .into_iter()
            .for_each(|e| sink(Event::Told(e)))
    };
    let mut events = Some(events);
    let (mut open, mut pending, mut buf) = (true, Vec::new(), [0u8; 8192]);
    while open || events.is_some() {
        let mut fds = Vec::with_capacity(2);
        if open {
            fds.push(PollFd::new(&terminal, PollFlags::IN));
        }
        if let Some(e) = &events {
            fds.push(PollFd::new(e, PollFlags::IN));
        }
        match poll(&mut fds, None) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(_) => break,
        }
        let output = match open && !fds[0].revents().is_empty() {
            false => None,
            // Ends with EIO once no process holds the terminal any more.
            true => match rustix::io::read(terminal, &mut buf) {
                Ok(n) if n > 0 => Some(buf[..n].to_vec()),
                Err(Errno::INTR) => None,
                _ => {
                    open = false;
                    None
                }
            },
        };
        if events.as_ref().is_some_and(|e| !drain(e, &mut pending)) {
            events = None;
        }
        while let Some(at) = pending.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = pending.drain(..=at).collect();
            told(&line[..at]);
        }
        if let Some(bytes) = output {
            sink(Event::Output(bytes));
        }
    }
    if !pending.is_empty() {
        told(&pending);
    }
}

/// Takes what the operation wrote, without waiting. False once its end is closed.
fn drain(events: &OwnedFd, pending: &mut Vec<u8>) -> bool {
    let mut buf = [0u8; 4096];
    loop {
        match rustix::io::read(events, &mut buf) {
            Ok(0) => return false,
            Ok(n) => pending.extend_from_slice(&buf[..n]),
            Err(Errno::INTR) => {}
            Err(e) => return e == Errno::AGAIN,
        }
    }
}

fn write_all(terminal: &OwnedFd, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        match rustix::io::write(terminal, bytes) {
            Ok(n) => bytes = &bytes[n..],
            Err(Errno::INTR) => {}
            Err(_) => return,
        }
    }
}

fn err(e: rustix::io::Errno) -> String {
    format!("pseudo terminal: {e}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_given_to_a_run_is_read_once_and_opened_by_nobody_else() {
        let mut cmd = std::process::Command::new("/usr/bin/bash");
        // As sudo reads it, up to the line.
        let script = r#"read -r line <&4; echo "$line."
            exec 7</proc/self/fd/4 && echo opened again
            read -r -t 0.2 more <&4 || echo no more"#;
        cmd.args(["-c", script]).env_clear();
        let (tx, events) = std::sync::mpsc::channel();
        let sink = move |event| drop(tx.send(event));
        let mut session = Session::spawn_with(cmd, (24, 80), sink, true).unwrap();
        session.hand("a b");
        let mut out = Vec::new();
        while let Ok(event) = events.recv_timeout(std::time::Duration::from_secs(10)) {
            if let Event::Output(bytes) = event {
                out.extend(bytes);
            }
        }
        drop(session);
        let out = String::from_utf8(out).unwrap();
        assert!(out.starts_with("a b.") && out.contains("no more"), "{out}");
        assert!(!out.contains("opened again"), "{out}");
    }
}
