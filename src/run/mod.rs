//! How the interface runs an operation of `ops`: as this program again, a process of its own,
//! with what the settings mean for it. A run shows it on a terminal and holds the password, a
//! query reads what it prints.

mod interactive;
mod lines;
mod progress;
mod prompt;
mod query;
mod session;
pub mod sudo;

pub use interactive::Run;
pub use progress::{Phase, Progress};
pub use prompt::Prompt;
pub use query::{query, query_bytes, query_bytes_within, query_each};
pub use session::{Event, running, wait};

use std::os::fd::{BorrowedFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::i18n::t;
use crate::ops::{self, Op};

/// Whether the optional packages an operation needs are all there.
pub fn available(op: Op, features: &crate::data::features::Features) -> bool {
    missing(op, features).is_none()
}

/// The first optional package an operation needs that is not there.
pub fn missing(op: Op, features: &crate::data::features::Features) -> Option<&'static str> {
    let mut needs = op.operation.needs.iter();
    needs.find(|package| !features.ok(package)).copied()
}

/// What the settings mean for an operation, and the optional packages once they are known. The one
/// place that says so: the start, the probe and every switch in Settings call it.
pub fn configure(
    settings: &crate::settings::Settings,
    features: Option<&crate::data::features::Features>,
) {
    set_terminal(settings.terminal());
    if let Some(features) = features {
        set_aur(features.aur_helper(settings.aur_helper.as_deref()));
        set_diff(features.diff_tool(settings.diff_tool.as_deref()));
        set_flatpak(features.flatpak(settings.flatpak.unwrap_or(true)));
    }
}

static AUR: Mutex<String> = Mutex::new(String::new());

/// The AUR helper operations get as `$SM_AUR`, empty for none.
pub fn set_aur(helper: Option<&str>) {
    *AUR.lock().unwrap() = helper.unwrap_or_default().to_string();
}

pub fn aur() -> Option<String> {
    let helper = AUR.lock().unwrap().clone();
    (!helper.is_empty()).then_some(helper)
}

static DIFF: Mutex<&str> = Mutex::new("");

/// The diff tool operations get as `$SM_DIFF`, empty for none.
pub fn set_diff(tool: Option<&'static str>) {
    *DIFF.lock().unwrap() = tool.unwrap_or_default();
}

static FLATPAK: Mutex<&str> = Mutex::new("off");

/// Whether operations update Flatpak, as `$SM_FLATPAK`: on or off.
pub fn set_flatpak(on: bool) {
    *FLATPAK.lock().unwrap() = if on { "on" } else { "off" };
}

static TERMINAL: AtomicBool = AtomicBool::new(false);

/// Verbose output: the runtime answers no prompt, and a run gets `SM_TERMINAL=on`.
pub fn set_terminal(on: bool) {
    TERMINAL.store(on, Ordering::Relaxed);
}

pub fn terminal() -> bool {
    TERMINAL.load(Ordering::Relaxed)
}

static DIR: OnceLock<Result<PathBuf, String>> = OnceLock::new();

/// Where the texts go: this user's runtime folder as the session names it, else the one for
/// temporary files. An empty name is none, or the texts would land in the working directory.
fn runtime(named: Option<std::ffi::OsString>) -> PathBuf {
    named
        .filter(|dir| !dir.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from)
}

/// The folder of this process for texts, made once and readable by this user only.
fn dir() -> Result<&'static Path, String> {
    DIR.get_or_init(|| {
        let dir = runtime(std::env::var_os("XDG_RUNTIME_DIR"))
            .join(format!("system-manager-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(dir)
    })
    .as_ref()
    .map(PathBuf::as_path)
    .map_err(Clone::clone)
}

/// A text for an operation, as the path of a file of this process. As an argument it would
/// stand in the log, and more than 128 KiB would start nothing.
pub fn handed(op: Op, text: &str) -> Result<String, Failure> {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let write = || {
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = dir()?.join(format!("text-{count}"));
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path.display().to_string())
    };
    write().map_err(|e: String| Failure::new(op, e))
}

/// Removes the texts. One written right now is waited for, and none follow.
pub fn cleanup() {
    if let Ok(dir) = DIR.get_or_init(|| Err("ended".into())) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The operation as this program runs it, also after an update replaced its file.
fn command(op: Op, args: &[String]) -> Result<Command, String> {
    // A unit test is no program that runs operations: those are tested in tests/ops.rs.
    if cfg!(test) {
        return Err(format!("{op} runs in the built program only"));
    }
    let mut cmd = Command::new("/proc/self/exe");
    std::os::unix::process::CommandExt::arg0(&mut cmd, "system-manager");
    cmd.args(["op", op.area.name, op.operation.name]).args(args);
    // Every tool answers in the words the operations read. A shell script one starts, such as
    // makepkg, would read BASH_ENV and ENV.
    cmd.env("LC_ALL", "C.UTF-8")
        .env("SM_AUR", AUR.lock().unwrap().as_str())
        .env("SM_DIFF", *DIFF.lock().unwrap())
        .env("SM_FLATPAK", *FLATPAK.lock().unwrap())
        .env("SUDO_PROMPT", sudo::PROMPT)
        .env_remove("BASH_ENV")
        .env_remove("ENV");
    Ok(cmd)
}

/// Puts each fd at its number in the child: 3 where an operation writes its events, 4 and 5
/// where it reads the password. Each goes above them all first, so none is overwritten before
/// it moved. Runs between fork and exec, so at most three and nothing allocated.
pub(crate) fn attach(fds: &[(RawFd, RawFd)]) -> std::io::Result<()> {
    let mut moved = [(-1, -1); 3];
    // SAFETY: the fds stay open in the parent until spawn returns, and the numbers are ours to
    // replace in the child.
    unsafe {
        for (slot, &(fd, at)) in moved.iter_mut().zip(fds) {
            let high = rustix::io::fcntl_dupfd_cloexec(BorrowedFd::borrow_raw(fd), 10)?;
            *slot = (high.into_raw_fd(), at);
        }
        for &(high, at) in moved.iter().take(fds.len()) {
            let mut target = std::mem::ManuallyDrop::new(OwnedFd::from_raw_fd(at));
            rustix::io::dup2(BorrowedFd::borrow_raw(high), &mut target)?;
        }
    }
    Ok(())
}

fn pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    Ok(rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?)
}

/// Why an operation did not succeed, in the words its area declares where it has them.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub op: Op,
    pub code: Option<i32>,
    /// Headline and next step of a declared error or a recognised hint, untranslated.
    pub known: Option<&'static str>,
    /// The page a recognised hint names as the fix.
    pub page: Option<&'static str>,
    /// Where it failed: file, line, command, exit code, or why it never ran.
    pub detail: String,
    /// The last lines of its output.
    pub tail: Vec<String>,
}

impl Failure {
    pub fn new(op: Op, detail: impl Into<String>) -> Failure {
        Failure {
            op,
            code: None,
            known: None,
            page: None,
            detail: detail.into(),
            tail: Vec::new(),
        }
    }

    /// What the interface itself refuses, in the words of the hint that knows `detail`.
    pub fn refused(op: Op, detail: impl Into<String>) -> Failure {
        let detail = detail.into();
        crate::error!("{op}: {detail}");
        let seen = Failure::classify(op, None, None, vec![detail.clone()]);
        Failure {
            detail,
            tail: Vec::new(),
            ..seen
        }
    }

    /// From an exit code, the first `fail` line the operation wrote, and the output.
    pub fn classify(op: Op, code: Option<i32>, fail: Option<&str>, tail: Vec<String>) -> Failure {
        let own = op.area;
        // The last line that names a cause. The longest pattern it holds is the most specific.
        let hint = || {
            tail.iter().rev().find_map(|line| {
                own.hints
                    .iter()
                    .chain(ops::HINTS)
                    .flat_map(|h| h.patterns.iter().map(move |p| (p, h)))
                    .filter(|(pattern, _)| line.contains(**pattern))
                    .max_by_key(|(pattern, _)| pattern.len())
                    .map(|(_, h)| h)
            })
        };
        let (known, page) = match code.and_then(|c| ops::text(own.errors, c)) {
            Some(text) => (Some(text), None),
            None => match hint() {
                Some(h) => (Some(h.text), h.page),
                None => (None, None),
            },
        };
        let detail = match (fail.map(|f| f.split('\t').collect::<Vec<_>>()), code) {
            (Some(f), _) if f.len() >= 5 => {
                format!("{}:{}: {} (exit {})", f[2], f[3], f[4], f[1])
            }
            (_, Some(c)) => format!("{op}: exit {c}"),
            (_, None) => format!("{op}: stopped by a signal"),
        };
        Failure {
            op,
            code,
            known,
            page,
            detail,
            tail,
        }
    }

    pub fn headline(&self) -> String {
        match self.known {
            Some(text) => t(text).lines().next().unwrap_or_default().to_string(),
            None => crate::i18n::tf("{title} failed", &[("title", &self.op.title())]),
        }
    }

    pub fn explanation(&self) -> String {
        self.known
            .map(|k| t(k).lines().skip(1).collect::<Vec<_>>().join(" "))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops;

    #[test]
    fn classify_prefers_the_declared_error_then_hints_then_the_fail_line() {
        let declared = Failure::classify(ops::upgrade::LIST.op, Some(10), None, vec![]);
        assert!(declared.known.is_some());
        let hinted = Failure::classify(
            ops::upgrade::RUN,
            Some(1),
            None,
            vec!["error: failed to init transaction (unable to lock database)".into()],
        );
        assert!(hinted.known.unwrap().contains("locked"));
        assert_eq!(hinted.page, Some("repair"));
        let specific = Failure::classify(
            ops::upgrade::RUN,
            Some(1),
            None,
            vec!["error: failed to synchronize all databases (invalid or corrupted database (PGP signature))".into()],
        );
        assert_eq!(specific.page, Some("mirrors"));
        let failed = Failure::classify(
            ops::packages::INSTALLED.op,
            Some(1),
            Some("fail\t3\tpackages.rs\t15\tpacman -Q"),
            vec![],
        );
        assert_eq!(failed.known, None);
        assert_eq!(failed.detail, "packages.rs:15: pacman -Q (exit 3)");
    }
}
