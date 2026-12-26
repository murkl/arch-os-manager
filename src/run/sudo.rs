//! The sudo password: asked once, held in memory for the session, never written anywhere and
//! handed to sudo through sockets only.

use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, ExitCode, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::{Failure, Run};
use crate::ops::system;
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
        guard();
        *PASSWORD.lock().unwrap() = Some(password);
    }
}

pub fn forget() {
    if let Some(old) = PASSWORD.lock().unwrap().take() {
        wipe(old);
    }
}

/// The password belongs to the whole process, so a test that holds, reads or forgets one runs
/// alone.
#[cfg(test)]
pub fn alone() -> std::sync::MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// From here on no core dump holds the memory of this process, and no other process of the user
/// reads it, as ssh-agent does.
pub fn guard() {
    let _ = set_dumpable_behavior(DumpableBehavior::NotDumpable);
}

/// Overwrites a password before its memory goes back.
pub fn wipe(mut password: String) {
    // SAFETY: zero bytes are valid UTF-8.
    unsafe { password.as_bytes_mut().fill(0) };
    std::hint::black_box(&password);
}

/// What a run of `system validate` came to.
pub enum Proof {
    /// sudo goes, with the password where one is held.
    Given,
    /// The person has to type it, again where sudo refused it.
    Asked(bool),
    Failed(Failure),
}

/// What sudo made of the password `given`, or of none. None while it still checks.
pub fn proof(run: &Run, given: bool) -> Option<Proof> {
    let f = match run.result()? {
        Ok(()) => return Some(Proof::Given),
        Err(f) => f,
    };
    let proof = match f.code {
        Some(system::PASSWORD) if !given => Proof::Asked(false),
        // sudo took it and asks the next command again, as where it keeps no time stamp.
        Some(system::PASSWORD) if !run.rejected => Proof::Given,
        // sudo also refuses a user it turns away, after taking the password: its words name that
        // cause, the code of the check does not.
        Some(system::PASSWORD) => match Failure::classify(f.op, None, None, f.tail.clone()) {
            Failure { known: None, .. } => Proof::Asked(true),
            said => Proof::Failed(Failure {
                known: said.known,
                page: said.page,
                ..f
            }),
        },
        _ => Proof::Failed(f),
    };
    if !matches!(proof, Proof::Given) {
        forget();
    }
    Some(proof)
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
/// How often sudo takes the password again.
const EVERY: Duration = Duration::from_secs(60);

/// Keeps sudo's time stamp of a run fresh while `parent`, which started this, lives: sudo takes
/// the password every `EVERY`, read once from stdin, where the last line is the one sudo took.
/// The first refusal ends it, as each counts towards the lock of pam_faillock.
pub fn renew(parent: i32) -> ExitCode {
    // An interrupt is for the program in the foreground, and the operation may go on after it.
    // SAFETY: sets the disposition of two signals before any thread starts.
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGQUIT, libc::SIG_IGN);
    }
    guard();
    let mut held = String::new();
    if std::io::stdin().read_to_string(&mut held).is_err() {
        return ExitCode::FAILURE;
    }
    if held.ends_with('\n') {
        held.pop();
    }
    let (started, mut since) = (Pid::from_raw(parent), Instant::now());
    while getppid() == started {
        std::thread::sleep(TICK);
        if since.elapsed() >= EVERY {
            since = Instant::now();
            if !renewed(held.rsplit('\n').next().unwrap_or_default()) {
                break;
            }
        }
    }
    wipe(held);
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
        let _alone = super::alone();
        super::set(String::new());
        assert_eq!(super::get(), None);
    }
}
