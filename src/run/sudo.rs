//! The sudo password: asked once, held in memory for the session, never written anywhere and
//! handed to sudo through sockets only.

use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, ExitCode, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rustix::process::{DumpableBehavior, Pid, getppid, set_dumpable_behavior};

/// What sudo prints when asking, through `$SUDO_PROMPT`, recognisable and readable in the details.
pub const PROMPT: &str = "[sudo] password (system-manager): ";

/// What sudo says after a wrong password.
pub const REJECTED: &str = "Sorry, try again.";

static PASSWORD: Mutex<Option<String>> = Mutex::new(None);

pub fn get() -> Option<String> {
    PASSWORD.lock().unwrap().clone()
}

/// Holds the password, an empty one never, since sudo would count it as a failed attempt.
pub fn set(password: String) {
    forget();
    if !password.is_empty() {
        // No core dump holds it, and no other process of the user reads it, as ssh-agent does.
        let _ = set_dumpable_behavior(DumpableBehavior::NotDumpable);
        *PASSWORD.lock().unwrap() = Some(password);
    }
}

pub fn forget() {
    if let Some(mut old) = PASSWORD.lock().unwrap().take() {
        // SAFETY: zero bytes are valid UTF-8.
        unsafe { old.as_bytes_mut().fill(0) };
    }
}

/// The end of a socket pair that holds `password` for one read, and the other end, which hands on
/// another one until it is dropped. A pipe could be opened again through /proc and read by any
/// program of the user.
pub fn holding(password: &str) -> std::io::Result<(OwnedFd, UnixStream)> {
    let (read, mut write) = UnixStream::pair()?;
    hand(&mut write, password)?;
    Ok((read.into(), write))
}

pub fn hand(write: &mut UnixStream, password: &str) -> std::io::Result<()> {
    write.write_all(format!("{password}\n").as_bytes())
}

/// How often the renewal looks whether the operation that started it still lives.
const TICK: Duration = Duration::from_secs(1);

/// Keeps sudo's time stamp of a run fresh while `parent`, which started this, lives: sudo takes
/// the password every `every`, read once from stdin, where the last line is the one sudo took.
/// The first refusal ends it, as each counts towards the lock of pam_faillock.
pub fn renew(parent: i32, every: Duration) -> ExitCode {
    // An interrupt is for the program in the foreground, and the operation may go on after it.
    // SAFETY: sets the disposition of two signals before any thread starts.
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGQUIT, libc::SIG_IGN);
    }
    // No other process of the user reads the password out of this one, no core dump holds it.
    let _ = set_dumpable_behavior(DumpableBehavior::NotDumpable);
    let mut held = String::new();
    if std::io::stdin().read_to_string(&mut held).is_err() {
        return ExitCode::FAILURE;
    }
    if held.ends_with('\n') {
        held.pop();
    }
    let (started, mut since) = (Pid::from_raw(parent), Instant::now());
    while getppid() == started {
        std::thread::sleep(TICK.min(every));
        if since.elapsed() >= every {
            since = Instant::now();
            if !renewed(held.rsplit('\n').next().unwrap_or_default()) {
                break;
            }
        }
    }
    // SAFETY: zero bytes are valid UTF-8.
    unsafe { held.as_bytes_mut().fill(0) };
    ExitCode::SUCCESS
}

/// Whether sudo renewed its time stamp, given the password on stdin. Without a prompt of its
/// own, as nobody reads it.
fn renewed(password: &str) -> bool {
    let Ok((password, _)) = holding(password) else {
        return false;
    };
    Command::new("sudo")
        .args(["--stdin", "--prompt=", "--validate"])
        .stdin(password)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_empty_password_is_never_held() {
        super::set(String::new());
        assert_eq!(super::get(), None);
    }
}
