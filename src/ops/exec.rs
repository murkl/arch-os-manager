//! The one place that starts programs for an operation, and what every operation shares: its
//! events on fd 3, the lock and the inhibitor of a run, and sudo with the password held.

use std::ffi::OsStr;
use std::fs::File;
use std::io::Write;
use std::os::fd::{BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::panic::Location;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use super::Area;

pub type Result<T = ()> = std::result::Result<T, Fail>;

/// Why an operation ends without success.
#[derive(Debug)]
pub enum Fail {
    /// A code the area declares under `errors` or `declined`.
    Exit(i32),
    /// What nothing foresaw: a program that failed, or a file that
    /// is not as expected.
    Failed {
        code: i32,
        at: &'static Location<'static>,
        command: String,
    },
}

/// Ends the operation with a code its area declares.
pub fn exit<T>(code: i32) -> Result<T> {
    Err(Fail::Exit(code))
}

/// A line of what an operation answers. Ends it where nobody reads any more.
pub fn answer(line: std::fmt::Arguments) {
    if writeln!(std::io::stdout().lock(), "{line}").is_err() {
        std::process::exit(141);
    }
}

/// `tell!("changed\t{seconds}")`: a line of the answer.
macro_rules! tell {
    ($($line:tt)*) => { $crate::ops::exec::answer(format_args!($($line)*)) };
}
pub(crate) use tell;

/// Turns what the system refused into the failure of the operation, named by `what`.
pub trait OrFail<T> {
    fn or_fail(self, what: impl std::fmt::Display) -> Result<T>;
}

impl<T, E: std::fmt::Display> OrFail<T> for std::result::Result<T, E> {
    #[track_caller]
    fn or_fail(self, what: impl std::fmt::Display) -> Result<T> {
        let at = Location::caller();
        self.map_err(|e| {
            eprintln!("{what}: {e}");
            Fail::Failed {
                code: 1,
                at,
                command: what.to_string(),
            }
        })
    }
}

/// The argument at `index`, which the page that starts the operation passes.
#[track_caller]
pub fn arg(args: &[String], index: usize) -> Result<&str> {
    args.get(index)
        .map(String::as_str)
        .ok_or(format!("argument {}", index + 1))
        .or_fail("missing")
}

/// How the programs an operation starts are named.
enum Trace {
    Off,
    /// With verbose output, on the terminal.
    Terminal,
    /// On fd 3, for the page to show.
    Events,
}

/// What an operation works with.
pub struct Cx {
    events: Option<File>,
    trace: Trace,
    /// sudo took the password, so makepkg asks it the same way.
    elevated: bool,
    /// Whether tools prompt, as with verbose output. Else an operation spares each prompt with
    /// the tool's flag.
    pub asks: bool,
    /// Kept while the operation lives, and by no program it starts.
    _lock: Option<File>,
}

impl Cx {
    /// What comes before every operation: a closed terminal stops none, a run holds its lock
    /// and shutdown off, and sudo has the password before the first program asks.
    pub fn enter(area: &Area) -> Result<Cx> {
        // SAFETY: sets the disposition of one signal before any thread starts.
        // Ignored, not handled, so every program of the run inherits it: sudo passes pacman no
        // hangup.
        unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
        let env = |name| std::env::var(name).unwrap_or_default();
        let mut cx = Cx {
            events: owned(3).map(File::from),
            trace: Trace::Off,
            elevated: false,
            asks: env("SM_TERMINAL") == "on",
            _lock: None,
        };
        let run = env("SM_RUN");
        if !run.is_empty() {
            cx._lock = lock(area).or_fail("lock")?;
            inhibit(&run);
        }
        if env("SM_PASSWORD") == "on" {
            cx.elevate(!env("SM_PROGRAM").is_empty())?;
        }
        cx.trace = match env("SM_TERMINAL").as_str() {
            "on" => Trace::Terminal,
            "off" => Trace::Events,
            _ => Trace::Off,
        };
        Ok(cx)
    }

    /// A run that elevates with the password held gets it on fd 4 and fd 5, never on the
    /// terminal, where any program of the run could ask for it in sudo's words. sudo takes it
    /// from fd 4, and the program renews sudo's time stamp from fd 5 each minute while this
    /// process lives. After a wrong one the same sudo gets the next the person types, since a
    /// prompt left without one counts towards the lock of pam_faillock too. Its question ends
    /// the line, so the program counts them against the passwords handed in. `last` on fd 3
    /// says that no other password is needed, or none helps, `refused` that sudo took none.
    /// sudo then asks on the terminal, but a locked account ends the run.
    fn elevate(&mut self, renews: bool) -> Result {
        let (Some(password), Some(renewal)) = (owned(4), owned(5)) else {
            return Err("fd 4 and 5").or_fail("no password");
        };
        if locked() {
            self.event("last");
        }
        let prompt = std::env::var("SUDO_PROMPT").unwrap_or_default();
        let taken = Command::new("sudo")
            .args(["--stdin", &format!("--prompt={prompt}\n"), "--validate"])
            .env_remove("SM_PASSWORD")
            .stdin(password)
            .status()
            .is_ok_and(|status| status.success());
        if !taken {
            self.event("refused");
            if locked() {
                eprintln!("account locked by pam_faillock");
                return exit(1);
            }
        } else {
            self.event("last");
            if renews {
                let spawned = Command::new("/proc/self/exe")
                    .arg0("system-manager")
                    .args(["sudo-renew", &std::process::id().to_string(), "60"])
                    .env_remove("SM_PASSWORD")
                    .stdin(renewal)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                if let Err(e) = spawned {
                    eprintln!("sudo-renew: {e}");
                }
            }
        }
        self.elevated = true;
        Ok(())
    }

    /// A program with its arguments, started by `run`, `out`, `status` or `ok`.
    pub fn cmd<S: AsRef<OsStr>>(
        &self,
        program: &str,
        args: impl IntoIterator<Item = S>,
    ) -> Cmd<'_> {
        let mut inner = Command::new(program);
        inner.args(args).env_remove("SM_PASSWORD");
        if self.elevated {
            // makepkg else runs pacman through `sudo -k`, which asks each time.
            inner.env("PACMAN_AUTH", "sudo");
        }
        Cmd {
            cx: self,
            inner,
            allowed: &[],
        }
    }

    /// A program as root.
    pub fn sudo<S: AsRef<OsStr>>(
        &self,
        program: &str,
        args: impl IntoIterator<Item = S>,
    ) -> Cmd<'_> {
        let args = args.into_iter().map(|a| a.as_ref().to_os_string());
        self.cmd("sudo", std::iter::once(program.into()).chain(args))
    }

    /// The phase a run is in. The sentence for it is in the operation's steps.
    pub fn step(&self, key: &str) {
        self.event(&format!("step\t{key}"));
    }

    fn event(&self, line: &str) {
        if let Some(mut events) = self.events.as_ref() {
            let _ = events.write_all(format!("{line}\n").as_bytes());
        }
    }

    /// Where the operation failed: code, file, line, command, for the page to show.
    pub fn failed(&self, code: i32, at: &Location, command: &str) {
        let file = at.file().rsplit('/').next().unwrap_or_default();
        self.event(&format!("fail\t{code}\t{file}\t{}\t{command}", at.line()));
    }

    fn traced(&self, command: &str) {
        match self.trace {
            Trace::Off => {}
            Trace::Terminal => eprintln!("\n\x1b[1;36m$\x1b[0m {command}"),
            Trace::Events => self.event(&format!("cmd\t{command}")),
        }
    }
}

/// A program about to start.
pub struct Cmd<'a> {
    cx: &'a Cx,
    inner: Command,
    allowed: &'static [i32],
}

impl Cmd<'_> {
    /// Codes by which the program says that nothing went wrong.
    pub fn allow(mut self, codes: &'static [i32]) -> Self {
        self.allowed = codes;
        self
    }

    /// Without what it says on stderr.
    pub fn quiet(mut self) -> Self {
        self.inner.stderr(Stdio::null());
        self
    }

    /// Runs it on the terminal or the pipes of the operation. Any code not allowed fails.
    #[track_caller]
    pub fn run(mut self) -> Result {
        let at = Location::caller();
        let (code, ()) = self.start(|inner| inner.status().map(|s| (s, ())));
        self.checked(code, at)
    }

    /// Runs it and returns what it printed, without the line breaks at the end.
    #[track_caller]
    pub fn out(mut self) -> Result<String> {
        let at = Location::caller();
        let (code, out) = self.start(|inner| {
            let out = inner.stdout(Stdio::piped()).spawn()?.wait_with_output()?;
            Ok((out.status, out.stdout))
        });
        self.checked(code, at)?;
        let text = String::from_utf8_lossy(&out);
        Ok(text.trim_end_matches('\n').to_string())
    }

    /// The code it ends with, for a condition.
    pub fn status(mut self) -> i32 {
        self.start(|inner| inner.status().map(|s| (s, ()))).0
    }

    /// Whether it ends with 0.
    pub fn ok(self) -> bool {
        self.status() == 0
    }

    /// The code it ended with and what `wait` took from it. A program that is not there ends
    /// with 127, as in a shell.
    fn start<T: Default>(
        &mut self,
        wait: impl FnOnce(&mut Command) -> std::io::Result<(std::process::ExitStatus, T)>,
    ) -> (i32, T) {
        self.cx.traced(&shown(&self.inner));
        match wait(&mut self.inner) {
            Ok((status, value)) => {
                let code = status.code().or(status.signal().map(|s| 128 + s));
                (code.unwrap_or(1), value)
            }
            Err(e) => {
                eprintln!("{}: {e}", self.inner.get_program().to_string_lossy());
                (127, T::default())
            }
        }
    }

    fn checked(&self, code: i32, at: &'static Location<'static>) -> Result {
        if code == 0 || self.allowed.contains(&code) {
            return Ok(());
        }
        Err(Fail::Failed {
            code,
            at,
            command: shown(&self.inner),
        })
    }
}

/// A command as a shell would read it back.
fn shown(command: &Command) -> String {
    std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|word| quoted(&word.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./=:,+@%".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        return word.to_string();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// Where a program lies on the PATH.
pub fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|folder| folder.join(program))
        .find(|file| std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0))
}

/// The text of a file, which the operation cannot go on without.
#[track_caller]
pub fn read(path: &str) -> Result<String> {
    std::fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .or_fail(path)
}

/// The fd the program got at `number`, kept from every program started here. None where it got
/// none, as when a person calls an operation by hand.
fn owned(number: RawFd) -> Option<OwnedFd> {
    // SAFETY: nothing else in this process uses the numbers 3 to 5, which are read once, before
    // anything is opened.
    let fd = unsafe { BorrowedFd::borrow_raw(number) };
    rustix::io::fcntl_getfd(fd).ok()?;
    rustix::io::fcntl_setfd(fd, rustix::io::FdFlags::CLOEXEC).ok()?;
    // SAFETY: open, as just asked, and owned by nobody else.
    Some(unsafe { OwnedFd::from_raw_fd(number) })
}

/// The lock a run of an area holds, for a query to wait on, in this user's runtime folder, which
/// only this user writes. None without one, as for root through sudo.
pub fn lock_path(area: &str) -> Option<PathBuf> {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty())?);
    let own = std::fs::metadata(&runtime).ok()?.uid() == rustix::process::geteuid().as_raw();
    own.then(|| runtime.join(format!("system-manager-{area}.lock")))
}

/// Takes the lock of the area, shared, so runs never wait for each other.
fn lock(area: &Area) -> std::io::Result<Option<File>> {
    let Some(path) = lock_path(area.name) else {
        return Ok(None);
    };
    let file = File::options().append(true).create(true).open(path)?;
    rustix::fs::flock(&file, rustix::fs::FlockOperation::LockShared)?;
    Ok(Some(file))
}

/// Holds shutdown and sleep off while this process lives, where logind answers.
fn inhibit(why: &str) {
    let mut list = Command::new("systemd-inhibit");
    list.arg("--list")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if !list.status().is_ok_and(|status| status.success()) {
        return;
    }
    let _ = Command::new("systemd-inhibit")
        .args([
            "--what=shutdown:sleep",
            "--mode=block",
            "--who=System Manager",
        ])
        .arg(format!("--why={why}"))
        .args([
            "tail",
            &format!("--pid={}", std::process::id()),
            "-f",
            "/dev/null",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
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
    fn a_command_is_shown_as_a_shell_reads_it() {
        let mut command = Command::new("sudo");
        command.args(["install", "-m", "644", "--", "a b", "it's", "", "$HOME"]);
        assert_eq!(
            shown(&command),
            r"sudo install -m 644 -- 'a b' 'it'\''s' '' '$HOME'"
        );
    }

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
