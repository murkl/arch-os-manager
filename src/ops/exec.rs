//! The one place that starts programs for an operation, and what every operation shares: its
//! events on fd 3, the lock and the inhibitor of a run, and sudo with the password held.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::hash::BuildHasher;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::panic::Location;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use signal_hook::consts::SIGINT;

use super::Area;

/// The programs of the operation that run now.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// An interrupt came while one of them ran.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// The scratch folders there are, which go where a signal ends the operation.
static SCRATCH: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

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
    /// Whether tools prompt, as with verbose output.
    asks: bool,
    /// The diff tool chosen in the settings, empty for none.
    diff: String,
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
        take_signals();
        let env = |name| std::env::var(name).unwrap_or_default();
        let mut cx = Cx {
            events: owned(3).map(File::from),
            trace: Trace::Off,
            elevated: false,
            asks: env("SM_TERMINAL") == "on",
            diff: env("SM_DIFF"),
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
        // Every tool answers in the words the operations read.
        inner
            .args(args)
            .env("LC_ALL", "C.UTF-8")
            .env_remove("SM_PASSWORD");
        if self.elevated {
            // makepkg else runs pacman through `sudo -k`, which asks each time.
            inner.env("PACMAN_AUTH", "sudo");
        }
        Cmd {
            cx: self,
            inner,
            allowed: &[],
            quiet: false,
            merged: false,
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

    /// The flags that spare a tool's prompts, unless it may ask.
    pub fn unasked(&self, flags: &'static [&'static str]) -> &'static [&'static str] {
        if self.asks { &[] } else { flags }
    }

    /// The diff tool chosen in the settings, empty for none.
    pub fn diff(&self) -> &str {
        &self.diff
    }

    /// Runs what takes the terminal of the run, which the runtime shows from the line
    /// `terminal on` on fd 3 until `terminal off`.
    pub fn on_terminal<T>(&self, work: impl FnOnce() -> T) -> T {
        self.event("terminal\ton");
        let done = work();
        self.event("terminal\toff");
        done
    }

    /// The phase a run is in. The sentence for it is in the operation's steps.
    pub fn step(&self, key: &str) {
        self.event(&format!("step\t{key}"));
    }

    /// Names what a run found, for what may come after it.
    pub fn found(&self, name: &str) {
        self.event(&format!("found\t{name}"));
    }

    /// Whether the package lists are newer than the system, as after an update that broke off:
    /// pacman -S would then mix versions. A package it ignores stays as it is. pacman ends with
    /// 1 when nothing is pending, so only what it lists counts.
    pub fn behind(&self) -> bool {
        let (pending, _) = self.cmd("pacman", ["-Qu"]).said();
        let counts = |line: &str| !line.is_empty() && !line.ends_with(" [ignored]");
        pending.split('\n').any(counts)
    }

    /// Whether a package is being built. An AUR helper builds in one folder per package and
    /// clears it first, so a second build of it breaks the first, and it holds no lock while
    /// makepkg runs. pgrep ends with 1 when nothing matches.
    #[track_caller]
    pub fn building(&self) -> Result<bool> {
        let built = self.cmd("pgrep", ["-x", "makepkg"]).mute().allow(&[1]);
        Ok(built.code()? == 0)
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
    quiet: bool,
    merged: bool,
}

impl Cmd<'_> {
    /// Codes by which the program says that nothing went wrong.
    pub fn allow(mut self, codes: &'static [i32]) -> Self {
        self.allowed = codes;
        self
    }

    /// Without what it says on stderr, a program that is not there included.
    pub fn quiet(mut self) -> Self {
        self.inner.stderr(Stdio::null());
        self.quiet = true;
        self
    }

    /// Without what it prints.
    pub fn mute(mut self) -> Self {
        self.inner.stdout(Stdio::null());
        self
    }

    /// With what it says on stderr among what `out` and `said` return, in the order it came.
    pub fn merged(mut self) -> Self {
        self.merged = true;
        self
    }

    /// In the person's language, for a program the person works in.
    pub fn localized(mut self) -> Self {
        self.inner.env_remove("LC_ALL");
        self
    }

    /// With `fd` at `number` in the program, as `4>file` puts it in a shell.
    pub fn fd(mut self, number: RawFd, fd: OwnedFd) -> Self {
        // SAFETY: between fork and exec it only duplicates the fd, which is async-signal-safe,
        // and the command keeps the fd open until then.
        unsafe {
            self.inner
                .pre_exec(move || crate::script::attach(&[(fd.as_raw_fd(), number)]))
        };
        self
    }

    /// Runs it on the terminal or the pipes of the operation. Any code not allowed fails.
    #[track_caller]
    pub fn run(self) -> Result {
        self.code().map(drop)
    }

    /// As `run`, and returns the code it ended with.
    #[track_caller]
    pub fn code(mut self) -> Result<i32> {
        let at = Location::caller();
        let (code, ()) = self.start(|inner| inner.status().map(|s| (s, ())));
        self.checked(code, at)?;
        Ok(code)
    }

    /// Runs it and returns what it printed, without the line breaks at the end.
    #[track_caller]
    pub fn out(self) -> Result<String> {
        let (text, ended) = self.said();
        ended.map(|_| text)
    }

    /// As `out`, with the code it ended with apart, for where what it printed holds either way.
    #[track_caller]
    pub fn said(mut self) -> (String, Result<i32>) {
        let at = Location::caller();
        let merged = self.merged;
        let (code, out) = self.start(|inner| {
            if merged {
                return on_one_pipe(inner);
            }
            let out = inner.stdout(Stdio::piped()).spawn()?.wait_with_output()?;
            Ok((out.status, out.stdout))
        });
        let text = String::from_utf8_lossy(&out);
        let text = text.trim_end_matches('\n').to_string();
        (text, self.checked(code, at).map(|()| code))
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
        wait: impl FnOnce(&mut Command) -> std::io::Result<(ExitStatus, T)>,
    ) -> (i32, T) {
        self.cx.traced(&shown(&self.inner));
        RUNNING.fetch_add(1, Ordering::SeqCst);
        let ended = wait(&mut self.inner);
        RUNNING.fetch_sub(1, Ordering::SeqCst);
        match ended {
            Ok((status, value)) => {
                // A program that took the interrupt and went on to its end decides by its
                // code. One that died of it takes the operation with it.
                if INTERRUPTED.swap(false, Ordering::SeqCst) && status.signal() == Some(SIGINT) {
                    end_by(SIGINT);
                }
                let code = status.code().or(status.signal().map(|s| 128 + s));
                (code.unwrap_or(1), value)
            }
            Err(e) => {
                if !self.quiet {
                    eprintln!("{}: {e}", self.inner.get_program().to_string_lossy());
                }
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

/// Runs a command with stdout and stderr on one pipe and returns what came through it.
fn on_one_pipe(command: &mut Command) -> std::io::Result<(ExitStatus, Vec<u8>)> {
    let (mut reader, writer) = std::io::pipe()?;
    let mut child = command.stdout(writer.try_clone()?).stderr(writer).spawn()?;
    // The command holds its ends of the pipe until it gets others, and the pipe ends with the
    // last of them.
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let mut out = Vec::new();
    reader.read_to_end(&mut out)?;
    Ok((child.wait()?, out))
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

/// The folder a variable of the XDG base directories names, else `default` in the home folder:
/// `base("XDG_CACHE_HOME", "/.cache")`.
#[track_caller]
pub fn base(variable: &str, default: &str) -> Result<OsString> {
    let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(folder) = set(variable) {
        return Ok(folder);
    }
    let mut home = set("HOME").ok_or("not set").or_fail("HOME")?;
    home.push(default);
    Ok(home)
}

/// The GNOME extension that shows pending updates in the top bar.
pub const ARCH_UPDATE: &str = "arch-update@RaphaelRochet";

/// Its folder where it is installed, this user's before the system's.
pub fn arch_update_dir() -> Option<PathBuf> {
    let own = base("XDG_DATA_HOME", "/.local/share").ok()?;
    let installed = |mut base: OsString| {
        base.push(format!("/gnome-shell/extensions/{ARCH_UPDATE}"));
        let dir = PathBuf::from(base);
        dir.join("metadata.json").is_file().then_some(dir)
    };
    [own, "/usr/share".into()].into_iter().find_map(installed)
}

/// A folder of the operation's own, removed when the operation ends, also where a signal ends
/// it.
pub struct Scratch(PathBuf);

impl Scratch {
    /// A new one among the temporary files, which only this user enters, as `mktemp -d` makes
    /// it. The name is taken only where nothing has it, so nobody else can lay it out before.
    #[track_caller]
    pub fn new() -> Result<Scratch> {
        const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
        let set = std::env::var_os("TMPDIR").filter(|dir| !dir.is_empty());
        let within = set.map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
        loop {
            let mut random = std::hash::RandomState::new().hash_one(std::process::id());
            let mut letter = || {
                let letter = LETTERS[(random % 62) as usize];
                random /= 62;
                char::from(letter)
            };
            let name: String = (0..10).map(|_| letter()).collect();
            let dir = within.join(format!("tmp.{name}"));
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                made => {
                    made.or_fail(dir.display())?;
                    SCRATCH.lock().unwrap().push(dir.clone());
                    return Ok(Scratch(dir));
                }
            }
        }
    }

    /// The path of a file in it.
    pub fn file(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Takes the signals that end an operation, where the program was not started to ignore them.
/// An interrupt at the terminal reaches the program in the foreground too, so while one runs,
/// how that one ends decides, and pacman gets to finish what it cleans up.
fn take_signals() {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let Ok(mut signals) = signal_hook::iterator::Signals::new(crate::cli::ending(&status)) else {
        return;
    };
    std::thread::spawn(move || {
        for signal in signals.forever() {
            if signal == SIGINT && RUNNING.load(Ordering::SeqCst) > 0 {
                INTERRUPTED.store(true, Ordering::SeqCst);
                continue;
            }
            end_by(signal);
        }
    });
}

/// Ends the operation as the signal does, its scratch folders removed first.
fn end_by(signal: i32) -> ! {
    for dir in SCRATCH.lock().unwrap().iter() {
        let _ = std::fs::remove_dir_all(dir);
    }
    let _ = signal_hook::low_level::emulate_default_handler(signal);
    std::process::exit(128 + signal);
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
