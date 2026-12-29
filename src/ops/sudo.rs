//! sudo for a run: asked once before it begins, and its time stamp kept until the run ends.

use std::io::Read;
use std::os::fd::OwnedFd;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::exec::{OrFail, deafen, say};
use super::{Cx, Event, Given, Result, exit};

/// What sudo prints when asking, recognisable and readable in the details.
pub const PROMPT: &str = "[sudo] password (system-manager): ";

/// How often the time stamp is renewed, which sudo keeps for 5 minutes unless set otherwise.
const EVERY: Duration = Duration::from_secs(30);

impl Cx {
    /// sudo takes the password from the socket `password`, not from the terminal, which any
    /// program of the user could read. What it says goes to the terminal, its question to the
    /// page.
    pub(super) fn elevate(&self, password: OwnedFd) -> Result {
        let (mut said, says) = std::io::pipe().or_fail("pipe")?;
        let mut sudo = Command::new("sudo")
            .args(["--stdin", &format!("--prompt={PROMPT}"), "--validate"])
            .env_remove(Given::NAME)
            .stdin(password)
            .stdout(says.try_clone().or_fail("pipe")?)
            .stderr(says)
            .spawn()
            .or_fail("sudo")?;
        let (mut text, mut chunk, mut rejected) = (String::new(), [0; 1024], false);
        while let Ok(n @ 1..) = said.read(&mut chunk) {
            text += &String::from_utf8_lossy(&chunk[..n]);
            while let Some(at) = text.find(PROMPT) {
                text.replace_range(at..at + PROMPT.len(), "");
                self.event(&Event::Password { rejected });
                rejected = true;
            }
            if let Some(end) = text.rfind('\n') {
                say!("{}", &text[..end]);
                text.drain(..=end);
            }
        }
        // Its last words may lack the line break.
        if !text.is_empty() {
            say!("{text}");
        }
        if !sudo.wait().or_fail("sudo")?.success() {
            return exit(1);
        }
        std::thread::spawn(|| {
            deafen();
            renew(EVERY, validated);
        });
        Ok(())
    }
}

/// Whether sudo last let something through. A run begins only once it did.
static CONFIRMED: AtomicBool = AtomicBool::new(true);

/// Notes that sudo let a program of the operation through.
pub(super) fn confirm() {
    CONFIRMED.store(true, Ordering::Relaxed);
}

/// Keeps the time stamp while the operation lives. One that ran out stays so, and the next sudo
/// asks on the terminal. Until that one is through, nothing is asked: sudo logs each refusal.
fn renew(every: Duration, validated: fn() -> bool) {
    loop {
        std::thread::sleep(every);
        // Taken back before sudo is asked, so what it lets through meanwhile counts.
        if CONFIRMED.swap(false, Ordering::Relaxed) && validated() {
            confirm();
        }
    }
}

fn validated() -> bool {
    let ended = Command::new("sudo")
        .args(["--non-interactive", "--validate"])
        .env_remove(Given::NAME)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    ended.is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(5);

    #[test]
    fn a_time_stamp_that_ran_out_is_left_alone_until_sudo_lets_one_through() {
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        const EVERY: Duration = Duration::from_millis(1);
        fn refused() -> bool {
            // Sudo lets a program through while it refuses the third.
            if ASKED.fetch_add(1, Ordering::SeqCst) == 2 {
                confirm();
            }
            false
        }
        std::thread::spawn(|| renew(EVERY, refused));
        for asked in [1, 2, 4] {
            let since = Instant::now();
            while ASKED.load(Ordering::SeqCst) < asked && since.elapsed() < LIMIT {
                std::thread::sleep(EVERY);
            }
            std::thread::sleep(50 * EVERY);
            assert_eq!(ASKED.load(Ordering::SeqCst), asked);
            confirm();
        }
    }
}
