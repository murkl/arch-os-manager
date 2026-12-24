//! sudo with the password the interface holds, and pam_faillock, which locks the account after
//! refused ones.

use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use super::exec::{OrFail, say};
use super::{Cx, Event, Given, Result};

impl Cx {
    /// A run that elevates with the password held gets it on fd 4 and fd 5, never on the
    /// terminal, where any program of the run could ask for it in sudo's words. sudo takes it
    /// from fd 4, and the program renews sudo's time stamp from fd 5 each minute while this
    /// process lives. After a wrong one the same sudo gets the next the person types, since a
    /// prompt left without one counts towards the lock of pam_faillock too. Its question ends
    /// the line, so the program counts them against the passwords handed in. Where it took none, sudo
    /// then asks on the terminal, but a locked account ends the run.
    pub(super) fn elevate(&mut self, password: OwnedFd, renewal: OwnedFd) -> Result {
        if locked() {
            self.event(&Event::Settled);
        }
        let prompt = std::env::var("SUDO_PROMPT").unwrap_or_default();
        let taken = Command::new("sudo")
            .args(["--stdin", &format!("--prompt={prompt}\n"), "--validate"])
            .env_remove(Given::NAME)
            .stdin(password)
            .status()
            .is_ok_and(|status| status.success());
        if !taken {
            self.event(&Event::Refused);
            if locked() {
                return Err("account locked by pam_faillock").or_fail("sudo");
            }
        } else {
            self.event(&Event::Settled);
            let spawned = Command::new("/proc/self/exe")
                .arg0("system-manager")
                .args(["sudo-renew", &std::process::id().to_string(), "60"])
                .env_remove(Given::NAME)
                .stdin(renewal)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            if let Err(e) = spawned {
                say!("sudo-renew: {e}");
            }
        }
        self.elevated = true;
        Ok(())
    }
}

/// Whether pam_faillock turns the user away whatever the password is. sudo keeps that to
/// itself, the attempts that count tell it, until `unlock_time` after the last. A `deny` of 0
/// locks nobody, an `unlock_time` of 0 for good. A sudo without pam_faillock still takes the
/// password, so only a refusal makes it an error.
fn locked() -> bool {
    let said = |program: &str, args: &[&str]| {
        let out = Command::new(program)
            .args(args)
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let Some(user) = said("id", &["-un"]) else {
        return false;
    };
    let Some(listed) = said("faillock", &["--user", user.trim()]) else {
        return false;
    };
    let mut attempts: Vec<&str> = listed.lines().filter(|l| l.ends_with(" V")).collect();
    attempts.sort_unstable();
    let (deny, unlock) = (
        faillock_setting("deny", 3),
        faillock_setting("unlock_time", 600),
    );
    let Some(last) = attempts.last() else {
        return false;
    };
    if deny == 0 || (attempts.len() as i64) < deny {
        return false;
    }
    if unlock == 0 {
        return true;
    }
    let Some(last) = last.get(..19).and_then(seconds) else {
        return false;
    };
    last + unlock >= jiff::Timestamp::now().as_second()
}

/// `2026-12-24 11:08:00` of this machine's clock as seconds since the epoch.
fn seconds(local: &str) -> Option<i64> {
    let time = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", local).ok()?;
    let time = crate::data::zone().to_timestamp(time).ok()?;
    Some(time.as_second())
}

/// A number pam_faillock is set to, else its default. PAM's own goes before the one of
/// faillock.conf, and `never` is 0.
fn faillock_setting(name: &str, default: i64) -> i64 {
    [
        "/etc/security/faillock.conf",
        "/etc/pam.d/system-auth",
        "/etc/pam.d/sudo",
    ]
    .iter()
    .filter_map(|file| std::fs::read_to_string(file).ok())
    .flat_map(|text| {
        text.lines()
            .filter_map(|l| set_to(l, name))
            .collect::<Vec<_>>()
    })
    .next_back()
    .unwrap_or(default)
}

/// What a line sets `name` to, before any comment: `deny = 3`, `unlock_time=never`.
fn set_to(line: &str, name: &str) -> Option<i64> {
    let line = line.split('#').next()?;
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    line.rmatch_indices(name).find_map(|(at, _)| {
        if line[..at].chars().next_back().is_some_and(word) {
            return None;
        }
        let value = line[at + name.len()..]
            .trim_start()
            .strip_prefix('=')?
            .trim_start();
        if value.starts_with("never") {
            return Some(0);
        }
        let digits = value.len() - value.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        value[..digits].parse().ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_of_faillock_is_read_before_a_comment_and_as_a_whole_word() {
        assert_eq!(set_to("deny = 5", "deny"), Some(5));
        assert_eq!(
            set_to(
                "auth required pam_faillock.so preauth deny=4 unlock_time=never",
                "deny"
            ),
            Some(4)
        );
        assert_eq!(
            set_to(
                "auth required pam_faillock.so unlock_time=never",
                "unlock_time"
            ),
            Some(0)
        );
        assert_eq!(set_to("# deny = 3", "deny"), None);
        assert_eq!(set_to("even_deny_root", "deny"), None);
        assert_eq!(set_to("root_unlock_time = 900", "unlock_time"), None);
    }

    #[test]
    fn the_time_of_an_attempt_is_read_on_this_clock() {
        let now = jiff::Timestamp::now();
        let local = now.to_zoned_datetime(crate::data::zone().clone());
        let text = local.strftime("%Y-%m-%d %H:%M:%S").to_string();
        assert_eq!(seconds(&text), Some(now.as_second()));
        assert_eq!(seconds("When                Type"), None);
    }
}
