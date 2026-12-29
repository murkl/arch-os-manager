//! Starts the programs of an operation, and what every operation shares: its events on fd 3, the
//! lock and the inhibitor of a run.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::hash::BuildHasher;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use dbus::Message;
use dbus::arg::{PropMap, Variant};
use dbus::channel::{BusType, Channel};
use rustix::fs::{FlockOperation, Mode, OFlags};
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};

use super::{Event, Failed, Given, Op};

/// The programs of the operation that run now.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// The interrupt or quit the terminal sent, 0 for none.
static INTERRUPTED: AtomicUsize = AtomicUsize::new(0);

/// The signal that ends the operation whatever its programs do, 0 for none.
static ENDED: AtomicUsize = AtomicUsize::new(0);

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
        program: Option<String>,
    },
}

/// Ends the operation with a code its area declares.
pub fn exit<T>(code: i32) -> Result<T> {
    Err(Fail::Exit(code))
}

/// A line of what an operation answers.
pub fn answer(line: std::fmt::Arguments) {
    pass(format!("{line}\n").as_bytes());
}

/// What an operation answers, as it is. Ends it where nobody reads any more.
pub fn pass(bytes: &[u8]) {
    if std::io::stdout().lock().write_all(bytes).is_err() {
        let _kept = clear();
        std::process::exit(141);
    }
}

/// `tell!("file\t{name}")`: a line of what an operation prints as text.
macro_rules! tell {
    ($($line:tt)*) => { $crate::ops::exec::answer(format_args!($($line)*)) };
}
pub(crate) use tell;

/// A line for the person, on a terminal that may be gone.
pub fn note(line: std::fmt::Arguments) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

macro_rules! say {
    ($($line:tt)*) => { $crate::ops::exec::note(format_args!($($line)*)) };
}
pub(crate) use say;

/// Turns what the system refused into the failure of the operation, named by `what`.
pub trait OrFail<T> {
    fn or_fail(self, what: impl std::fmt::Display) -> Result<T>;
}

impl<T, E: std::fmt::Display> OrFail<T> for std::result::Result<T, E> {
    #[track_caller]
    fn or_fail(self, what: impl std::fmt::Display) -> Result<T> {
        let at = Location::caller();
        self.map_err(|e| {
            say!("{what}: {e}");
            Fail::Failed {
                code: 1,
                at,
                command: what.to_string(),
                program: None,
            }
        })
    }
}

/// Refuses a word no page passes.
#[track_caller]
pub fn unknown<T>(word: &str) -> Result<T> {
    Err("not offered").or_fail(word)
}

/// The argument at `index`, which the page that starts the operation passes.
#[track_caller]
pub fn arg(args: &[String], index: usize) -> Result<&str> {
    args.get(index)
        .map(String::as_str)
        .ok_or(format!("argument {}", index + 1))
        .or_fail("missing")
}

/// Tells where a panic is as any other failure, before it ends the process.
fn tell_panics(events: &File) {
    let Ok(events) = events.try_clone() else {
        return;
    };
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(at) = info.location() {
            let failed = Event::Failed(Failed::new(PANICKED, at, "panicked", None));
            let _ = (&events).write_all(failed.line().as_bytes());
        }
        before(info);
    }));
}

/// How a shell names the end by the abort of a panic.
const PANICKED: i32 = 128 + libc::SIGABRT;

/// How the programs an operation starts are named.
enum Trace {
    Off,
    /// With verbose output, on the terminal.
    Terminal,
    /// On fd 3, for the page to show.
    Events,
}

/// The part of the folder of a review that holds what was reviewed.
pub const PINS: &str = "pins";

/// What an operation works with.
pub struct Cx {
    op: Op,
    pub given: Given,
    events: Option<File>,
    trace: Trace,
    /// Another run kept the lock this one asked for.
    taken: bool,
    /// The folder `aur::pin` lays out with what was reviewed, kept while the operation lives.
    pub(super) pinned: Option<Scratch>,
    /// Kept while the operation lives, and by no program it starts.
    _lock: Option<File>,
    /// The portal holds a logout off for as long.
    _stay: Option<Channel>,
}

impl Cx {
    /// What comes before every operation: a closed terminal stops none, sudo has the password
    /// before the first program asks, and a run holds its lock and shutdown and a logout off.
    pub fn enter(op: Op) -> Result<Cx> {
        // SAFETY: sets the disposition of one signal before any thread starts.
        // Ignored, not handled, so every program of the run inherits it: sudo passes pacman no
        // hangup.
        unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
        let given = Given::read().or_fail(Given::NAME)?;
        // First of all, before anything opened here could get one of these numbers and before a
        // program starts that would inherit the password.
        let events = owned(3).map(File::from);
        let password = given
            .password
            .then(|| owned(4).ok_or("no password").or_fail("fd 4"));
        take_signals();
        if let Some(events) = &events {
            tell_panics(events);
        }
        let mut cx = Cx {
            op,
            given,
            events,
            trace: Trace::Off,
            taken: false,
            pinned: None,
            _lock: None,
            _stay: None,
        };
        if let Some(password) = password {
            cx.elevate(password?)?;
            cx.event(&Event::Begun);
        }
        if !cx.given.holds.is_empty() {
            if let Some(path) = lock_path(op.area.name) {
                let file = File::options().append(true).create(true).open(path);
                let file = file.or_fail("lock")?;
                cx.taken = !take(&file, &op.area.lock).or_fail("lock")?;
                cx._lock = Some(file);
            }
            inhibit(&cx.given.holds);
            cx._stay = stay(&cx.given.holds);
        }
        Ok(cx)
    }

    /// Names each program started from here on: with verbose output on the terminal, else on
    /// fd 3 where a run shows them.
    pub fn trace(&mut self) {
        self.trace = match (self.given.shown, self.asks()) {
            (_, true) => Trace::Terminal,
            (true, _) => Trace::Events,
            _ => Trace::Off,
        };
    }

    /// A program with its arguments, started by `run`, `out`, `status` or `ok`.
    pub fn cmd<S: AsRef<OsStr>>(
        &self,
        program: &str,
        args: impl IntoIterator<Item = S>,
    ) -> Cmd<'_> {
        let mut inner = Command::new(program);
        inner.args(args).env_remove(Given::NAME);
        if self.given.password {
            // makepkg else runs pacman through `sudo -k`, which asks each time.
            inner.env("PACMAN_AUTH", "sudo");
        }
        if let Some(pins) = self.pins() {
            inner.env("SM_PINS", pins);
        }
        Cmd {
            cx: self,
            inner,
            program: program.to_string(),
            allowed: &[],
            quiet: false,
            heard: None,
            merged: false,
            terminal: false,
            last: false,
        }
    }

    /// A program as root.
    pub fn sudo<S: AsRef<OsStr>>(
        &self,
        program: &str,
        args: impl IntoIterator<Item = S>,
    ) -> Cmd<'_> {
        debug_assert!(
            self.op.operation.sudo,
            "{} calls sudo and does not declare it",
            self.op
        );
        let args = args.into_iter().map(|a| a.as_ref().to_os_string());
        let mut cmd = self.cmd("sudo", std::iter::once(program.into()).chain(args));
        cmd.program = program.to_string();
        cmd.last = program == "pacman";
        cmd
    }

    /// Every request leaving the machine but a clone, bound to https, redirects included.
    pub fn fetch<S: AsRef<OsStr>>(&self, args: impl IntoIterator<Item = S>) -> Cmd<'_> {
        const BOUND: [&str; 10] = [
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--tlsv1.2",
            "-fsSL",
            "--connect-timeout",
            "10",
            "--max-time",
            "60",
        ];
        let args = args.into_iter().map(|a| a.as_ref().to_os_string());
        self.cmd("curl", BOUND.into_iter().map(OsString::from).chain(args))
    }

    /// Installs packages of the repositories as root. One that is up to date stays.
    #[track_caller]
    pub fn install<'a>(&self, packages: impl IntoIterator<Item = &'a str>) -> Result {
        let needed = ["-S", "--needed", "--"].into_iter().chain(packages);
        self.sudo("pacman", needed).run()
    }

    /// Removes packages as root, with the dependencies nothing else needs and without saving
    /// the configuration. `flags` are pacman's own, before the names.
    #[track_caller]
    pub fn remove<'a>(
        &self,
        flags: &[&'a str],
        packages: impl IntoIterator<Item = &'a str>,
    ) -> Result {
        let args = ["-Rns"].into_iter().chain(flags.iter().copied());
        self.sudo("pacman", args.chain(["--"]).chain(packages))
            .run()
    }

    /// The packages `remove` takes: those named, then what goes along. As it only asks, pacman
    /// needs neither root nor its lock, and it refuses what it would refuse to remove.
    #[track_caller]
    pub fn removal<'a>(&self, packages: impl IntoIterator<Item = &'a str>) -> Result<Vec<String>> {
        let named: Vec<&str> = packages.into_iter().collect();
        let asked = ["-Rsp", "--print-format", "%n", "--"].iter().chain(&named);
        let (gone, ended) = self.cmd("pacman", asked).no_input().said();
        // It names what still needs a package where it lists those that go.
        ended.inspect_err(|_| say!("{gone}"))?;
        let mut gone: Vec<String> = gone.lines().map(Into::into).collect();
        gone.sort_by_cached_key(|name| (!named.contains(&name.as_str()), name.clone()));
        Ok(gone)
    }

    /// The folders pacman's configuration names for `key`, each without a slash at its end: it
    /// prints them as written.
    #[track_caller]
    pub fn configured(&self, key: &str) -> (Vec<String>, Result<i32>) {
        let (dirs, ended) = self.cmd("pacman-conf", [key]).said();
        let named = |dir: &str| {
            let dir = dir.trim_matches([' ', '\t']);
            dir.strip_suffix('/').unwrap_or(dir).to_string()
        };
        (dirs.split_terminator('\n').map(named).collect(), ended)
    }

    /// As `configured`, for a key that names one.
    #[track_caller]
    pub fn configured_one(&self, key: &str) -> Result<String> {
        let (dirs, ended) = self.configured(key);
        ended?;
        dirs.into_iter().next().ok_or("not configured").or_fail(key)
    }

    /// Whether tools prompt, as with verbose output.
    pub fn asks(&self) -> bool {
        self.given.shown && self.given.verbose
    }

    /// The flags that spare a tool's prompts, unless it may ask.
    pub fn unasked(&self, flags: &'static [&'static str]) -> &'static [&'static str] {
        if self.asks() { &[] } else { flags }
    }

    /// Whether another run kept the lock this one asked for.
    pub fn taken(&self) -> bool {
        self.taken
    }

    /// Where a build finds what was reviewed, a folder per package base. None where no review
    /// came with the operation.
    pub fn pins(&self) -> Option<String> {
        self.pinned.as_ref().map(|work| work.file(PINS))
    }

    /// The phase a run is in. The sentence for it is in the operation's steps.
    pub fn step(&self, key: &str) {
        self.event(&Event::Step(key.to_string()));
    }

    /// Names what a run found, for what may come after it.
    pub fn found(&self, name: &str) {
        self.event(&Event::Found(name.to_string()));
    }

    /// Whether the package lists are newer than the system, as after an update that broke off:
    /// pacman -S would then mix versions. A package it ignores stays as it is. pacman ends with
    /// 1 when nothing is pending, so only what it lists counts.
    pub fn behind(&self) -> bool {
        self.pending(&["-Qu"])
    }

    /// As `behind`, of one package: the next update replaces it.
    pub fn replaced(&self, package: &str) -> bool {
        self.pending(&["-Qu", "--", package])
    }

    fn pending(&self, asked: &[&str]) -> bool {
        let (pending, _) = self.cmd("pacman", asked).said();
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

    pub(super) fn event(&self, event: &Event) {
        if let Some(mut events) = self.events.as_ref() {
            let _ = events.write_all(event.line().as_bytes());
        }
    }

    /// Where the operation failed: code, file, line, command, for the page to show. A declared
    /// code says it by itself.
    pub fn failed(&self, fail: &Fail) {
        let Fail::Failed {
            code,
            at,
            command,
            program,
        } = fail
        else {
            return;
        };
        let failed = Failed::new(*code, at, command, program.clone());
        self.event(&Event::Failed(failed));
    }

    fn traced(&self, command: &str) {
        match self.trace {
            Trace::Off => {}
            Trace::Terminal => say!("\n\x1b[1;36m$\x1b[0m {command}"),
            Trace::Events => self.event(&Event::Program(command.to_string())),
        }
    }
}

/// A program about to start.
#[must_use = "starts nothing until it is run"]
pub struct Cmd<'a> {
    cx: &'a Cx,
    inner: Command,
    /// What it runs, below sudo as well.
    program: String,
    allowed: &'static [i32],
    quiet: bool,
    /// The file that takes what it says on stderr.
    heard: Option<File>,
    merged: bool,
    terminal: bool,
    /// An interrupt ends the operation after it, whatever its code. pacman takes one, leaves out
    /// what is to come and ends with 0.
    last: bool,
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

    /// On the terminal of the run, which the runtime shows from the line `terminal on` on fd 3
    /// until `terminal off`.
    pub fn on_terminal(mut self) -> Self {
        self.terminal = true;
        self
    }

    /// Ends the operation after it where an interrupt came meanwhile, whatever code it ends with.
    pub fn last(mut self) -> Self {
        self.last = true;
        self
    }

    /// With nothing to read on stdin.
    pub fn no_input(mut self) -> Self {
        self.inner.stdin(Stdio::null());
        self
    }

    /// In `folder`, for a program that works where it is started.
    pub fn within(mut self, folder: &str) -> Self {
        self.inner.current_dir(folder);
        self
    }

    /// With what it prints and says in `file`. A program it leaves running would hold a pipe
    /// open, and whoever reads that pipe would wait.
    pub fn logged(mut self, file: &File) -> std::io::Result<Self> {
        self.inner
            .stdout(file.try_clone()?)
            .stderr(file.try_clone()?);
        Ok(self)
    }

    /// With what it says on stderr in `file`, a program that is not there included.
    pub fn heard(mut self, file: &File) -> std::io::Result<Self> {
        self.inner.stderr(file.try_clone()?);
        self.heard = Some(file.try_clone()?);
        Ok(self)
    }

    /// With `fd` at `number` in the program, as `4>file` puts it in a shell.
    pub fn fd(mut self, number: RawFd, fd: OwnedFd) -> Self {
        // SAFETY: between fork and exec it only duplicates the fd, which is async-signal-safe,
        // and the command keeps the fd open until then.
        unsafe {
            self.inner
                .pre_exec(move || crate::process::attach(&[(fd.as_raw_fd(), number)]))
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

    /// As `run`, with `text` on its stdin.
    #[track_caller]
    pub fn fed(mut self, text: impl AsRef<[u8]>) -> Result {
        let at = Location::caller();
        let (code, ()) = self.start(|inner| {
            let mut child = inner.stdin(Stdio::piped()).spawn()?;
            // A program that ends before it read everything says so by its code.
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_ref());
            }
            child.wait().map(|status| (status, ()))
        });
        self.checked(code, at)
    }

    /// As `out`, with `text` on its stdin.
    #[track_caller]
    pub fn filtered(mut self, text: &str) -> Result<String> {
        let at = Location::caller();
        let (code, out) = self.start(|inner| {
            let mut child = inner.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
            let stdin = child.stdin.take();
            std::thread::scope(|beside| {
                // Written beside the reading, so neither pipe fills while the other end waits.
                beside.spawn(|| stdin.map(|mut stdin| stdin.write_all(text.as_bytes())));
                let out = child.wait_with_output()?;
                Ok((out.status, out.stdout))
            })
        });
        self.checked(code, at)?;
        let text = String::from_utf8_lossy(&out);
        Ok(text.trim_end_matches('\n').to_string())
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
        if self.terminal {
            self.cx.event(&Event::Terminal(true));
        }
        self.cx.traced(&shown(&self.inner));
        // Held for good by an end that has begun, so nothing starts behind it.
        drop(SCRATCH.lock());
        if RUNNING.fetch_add(1, Ordering::SeqCst) == 0 {
            // One that came between two programs.
            ended_by(INTERRUPTED.load(Ordering::SeqCst));
        }
        ended_by(ENDED.load(Ordering::SeqCst));
        let ended = wait(&mut self.inner);
        ended_by(ENDED.load(Ordering::SeqCst));
        let signal = match RUNNING.fetch_sub(1, Ordering::SeqCst) {
            1 => INTERRUPTED.swap(0, Ordering::SeqCst),
            _ => INTERRUPTED.load(Ordering::SeqCst),
        };
        let ended = match ended {
            Ok((status, value)) => {
                // A program that took the interrupt and went on to its end decides by its
                // code. One that died of it takes the operation with it.
                if self.last || status.signal() == Some(signal as i32) {
                    ended_by(signal);
                }
                if status.success() && self.inner.get_program() == "sudo" {
                    super::sudo::confirm();
                }
                (crate::process::code(status), value)
            }
            Err(e) => {
                let why = format!("{}: {e}", self.inner.get_program().to_string_lossy());
                match &mut self.heard {
                    Some(file) => drop(writeln!(file, "{why}")),
                    None if !self.quiet => say!("{why}"),
                    None => {}
                }
                (127, T::default())
            }
        };
        if self.terminal {
            self.cx.event(&Event::Terminal(false));
        }
        ended
    }

    fn checked(&self, code: i32, at: &'static Location<'static>) -> Result {
        if code == 0 || self.allowed.contains(&code) {
            return Ok(());
        }
        Err(Fail::Failed {
            code,
            at,
            command: shown(&self.inner),
            // Only DIFFPROG brings a path, which is the person's.
            program: Some(self.program.clone()).filter(|program| !program.contains('/')),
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
    if !word.chars().any(char::is_control) {
        return format!("'{}'", word.replace('\'', r"'\''"));
    }
    // A line break or a tab as it is would break the line of the trace.
    let mut shown = String::from("$'");
    for c in word.chars() {
        match c {
            '\x07' => shown += r"\a",
            '\x08' => shown += r"\b",
            '\x0b' => shown += r"\v",
            '\x0c' => shown += r"\f",
            '\x1b' => shown += r"\E",
            '\n' => shown += r"\n",
            '\r' => shown += r"\r",
            '\t' => shown += r"\t",
            '\\' | '\'' => shown.extend(['\\', c]),
            c if c.is_control() => {
                let mut bytes = [0; 4];
                for byte in c.encode_utf8(&mut bytes).bytes() {
                    shown += &format!(r"\{byte:03o}");
                }
            }
            c => shown.push(c),
        }
    }
    shown + "'"
}

/// Where a program lies, on the PATH unless named by a path, as in a shell.
pub fn which(program: &str) -> Option<PathBuf> {
    let runs = |file: &PathBuf| {
        std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return std::path::absolute(program).ok().filter(runs);
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|folder| folder.join(program))
        .find(runs)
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

/// The folder for temporary files.
pub fn temporary() -> PathBuf {
    let set = std::env::var_os("TMPDIR").filter(|dir| !dir.is_empty());
    set.map_or_else(|| "/tmp".into(), PathBuf::from)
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
        let within = temporary();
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

    /// Its own path.
    pub fn dir(&self) -> String {
        self.0.display().to_string()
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
    let taken = crate::process::ending(&status, &[SIGTERM, SIGHUP, SIGINT, SIGQUIT]);
    for &signal in &taken {
        let interrupts = [SIGINT, SIGQUIT].contains(&signal);
        let noted = if interrupts { &INTERRUPTED } else { &ENDED };
        // By the handler itself: the thread below may come after the program has ended.
        let _ = signal_hook::flag::register_usize(signal, noted, signal as usize);
    }
    let Ok(mut signals) = signal_hook::iterator::Signals::new(taken) else {
        return;
    };
    std::thread::spawn(move || {
        deafen();
        for signal in signals.forever() {
            if ![SIGINT, SIGQUIT].contains(&signal) {
                end_by(signal);
            }
            if RUNNING.load(Ordering::SeqCst) == 0 {
                // None where the program that got it has decided already.
                ended_by(INTERRUPTED.load(Ordering::SeqCst));
            }
        }
    });
}

/// Leaves every signal to the thread that waits for the programs: std blocks them there while it
/// starts one, and a handler in this thread could come too late with it.
pub(super) fn deafen() {
    // SAFETY: fills a set of its own and blocks it in this thread alone.
    unsafe {
        let mut all = std::mem::zeroed();
        libc::sigfillset(&mut all);
        libc::pthread_sigmask(libc::SIG_BLOCK, &all, std::ptr::null_mut());
    }
}

/// Ends the operation by the signal noted, if any.
fn ended_by(signal: usize) {
    if signal != 0 {
        end_by(signal as i32);
    }
}

/// Removes the scratch folders, and keeps others from being made while what it returns lives.
fn clear() -> MutexGuard<'static, Vec<PathBuf>> {
    let scratch = SCRATCH.lock().unwrap();
    for dir in scratch.iter() {
        let _ = std::fs::remove_dir_all(dir);
    }
    scratch
}

/// Ends the operation as the signal does, its scratch folders removed first.
fn end_by(signal: i32) -> ! {
    let _kept = clear();
    // A quit would leave a core dump, which may hold what the operation read.
    if signal != SIGQUIT {
        let _ = signal_hook::low_level::emulate_default_handler(signal);
    }
    std::process::exit(128 + signal);
}

/// The fd the program got at `number`, kept from every program started here. None where it got
/// none, as when a person calls an operation by hand.
fn owned(number: RawFd) -> Option<OwnedFd> {
    // SAFETY: nothing else in this process uses the numbers 3 and 4, which are read once, before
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

/// How a run takes the lock of its area.
pub enum Lock {
    /// With others, so runs never wait for each other.
    Shared,
    /// Alone, after waiting this long at most for a run that holds it.
    Exclusive(Duration),
}

/// Takes the lock on `file` as its area says. False where another run kept it.
fn take(file: &File, lock: &Lock) -> std::io::Result<bool> {
    match lock {
        Lock::Shared => Ok(rustix::fs::flock(file, FlockOperation::LockShared).map(|()| true)?),
        Lock::Exclusive(wait) => exclusive(file, *wait),
    }
}

/// Takes the lock on `file` alone, tried again in short steps until `wait` is over. False where
/// another kept it that long.
fn exclusive(file: &File, wait: Duration) -> std::io::Result<bool> {
    let until = Instant::now().checked_add(wait);
    loop {
        match rustix::fs::flock(file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(true),
            Err(rustix::io::Errno::WOULDBLOCK | rustix::io::Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
        if until.is_some_and(|until| Instant::now() >= until) {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The file at `path` with its lock taken alone, made where it is missing. None where another
/// kept the lock for `wait`.
pub fn held(path: &Path, wait: Duration) -> std::io::Result<Option<File>> {
    let flags = OFlags::RDONLY | OFlags::CREATE | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = File::from(rustix::fs::open(path, flags, Mode::from_raw_mode(0o666))?);
    Ok(exclusive(&file, wait)?.then_some(file))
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
            // polkit would ask on the terminal over SSH, and the person knows nothing of it.
            "--no-ask-password",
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
        // Out of reach of an interrupt at the terminal, which pacman may outlive.
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// Holds a logout off while the connection lives, as it would kill pacman in the middle of its
/// work. Nothing does where no portal answers, nor over SSH, where that logout ends no run.
fn stay(why: &str) -> Option<Channel> {
    if std::env::var_os("SSH_CONNECTION").is_some() {
        return None;
    }
    let bus = Channel::get_private(BusType::Session).ok()?;
    let portal = |interface, method| {
        let path = "/org/freedesktop/portal/desktop";
        Message::new_method_call("org.freedesktop.portal.Desktop", path, interface, method).ok()
    };
    // GNOME leaves out who holds it off where it finds no menu entry of that name.
    let named = portal("org.freedesktop.host.portal.Registry", "Register")?;
    const LOGOUT: u32 = 1;
    let options = PropMap::from([("reason".into(), Variant(Box::new(why.to_string()) as _))]);
    let hold = portal("org.freedesktop.portal.Inhibit", "Inhibit")?;
    for mut call in [
        named.append2("system-manager", PropMap::new()),
        hold.append3("", LOGOUT, options),
    ] {
        call.set_no_reply(true);
        bus.send(call).ok()?;
    }
    bus.flush();
    Some(bus)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_tells_its_place() {
        let (mut told, events) = std::io::pipe().unwrap();
        let before = std::panic::take_hook();
        tell_panics(&File::from(std::os::fd::OwnedFd::from(events)));
        let line = line!() + 1;
        let _ = std::panic::catch_unwind(|| panic!("private words"));
        // Drops the hook, and with it the end written to.
        std::panic::set_hook(before);
        let mut text = String::new();
        std::io::Read::read_to_string(&mut told, &mut text).unwrap();
        let place = format!(r#""file":"exec.rs","line":{line},"command":"panicked""#);
        assert!(text.contains(&place), "{text}");
        assert!(!text.contains("private"), "{text}");
    }

    #[test]
    fn a_failure_names_the_program_below_sudo_and_never_a_path() {
        let cx = Cx {
            op: super::super::repair::KEYRING,
            given: Given::default(),
            events: None,
            trace: Trace::Off,
            taken: false,
            pinned: None,
            _lock: None,
            _stay: None,
        };
        let named = |cmd: Cmd| match cmd.checked(1, Location::caller()) {
            Err(Fail::Failed { program, .. }) => program,
            _ => panic!("no failure"),
        };
        assert_eq!(named(cx.cmd("paru", ["foo"])).as_deref(), Some("paru"));
        assert_eq!(named(cx.sudo("pacman", ["-S"])).as_deref(), Some("pacman"));
        assert_eq!(named(cx.cmd("/home/someone/bin/merge", ["a"])), None);
    }

    #[test]
    fn a_command_is_shown_as_a_shell_reads_it() {
        let mut command = Command::new("sudo");
        command.args(["install", "-m", "644", "--", "a b", "it's", "", "$HOME"]);
        assert_eq!(
            shown(&command),
            r"sudo install -m 644 -- 'a b' 'it'\''s' '' '$HOME'"
        );
        let mut command = Command::new("curl");
        command.args(["--write-out", "\n%{http_code}", "\t", "it's\x01\u{85}\\"]);
        assert_eq!(
            shown(&command),
            r"curl --write-out $'\n%{http_code}' $'\t' $'it\'s\001\302\205\\'"
        );
    }
}
