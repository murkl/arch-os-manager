//! How the interface runs an operation of `ops`: as this program again, a process of its own,
//! with what the settings mean for it. A run shows it on a terminal, a query reads what it
//! prints.

mod interactive;
mod lines;
mod progress;
mod prompt;
mod query;
mod session;
pub mod sudo;

pub use interactive::Run;
pub use progress::{Phase, Progress, share};
pub use prompt::Prompt;
pub use query::{query, query_bytes, query_bytes_up_to, query_bytes_within, query_each};
pub use session::{Event, QUEUE, running, wait};

use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};

use crate::i18n::t;
use crate::ops::features::Features;
use crate::ops::{self, Failed, Given, Op};

/// Which optional packages work and which facts of the system hold.
pub fn features() -> Result<Features, Failure> {
    query(ops::features::PROBE, &[])
}

/// Whether the optional packages an operation needs are all there.
pub fn available(op: Op, features: &Features) -> bool {
    missing(op, features).is_none()
}

/// The first optional package an operation needs that is not there.
pub fn missing(op: Op, features: &Features) -> Option<&'static str> {
    let mut needs = op.operation.needs.iter();
    needs.find(|package| !features.ok(package)).copied()
}

/// What the settings mean for an operation, and the optional packages once they are known. The one
/// place that says so: the start, the probe and every change of the settings call it.
pub fn configure(settings: &crate::settings::Settings, features: Option<&Features>) {
    let mut given = GIVEN.lock().unwrap();
    given.verbose = settings.terminal();
    given.unreviewed = !settings.aur_review.unwrap_or(true);
    if let Some(features) = features {
        sources(&mut given, settings, features);
        let tool = features.diff_tool(settings.diff_tool.as_deref());
        given.diff = tool.unwrap_or_default().to_string();
    }
}

/// The AUR helper and Flatpak as the settings choose them, where they are there.
fn sources(given: &mut Given, settings: &crate::settings::Settings, features: &Features) {
    let helper = features.aur_helper(settings.aur_helper.as_deref());
    given.aur = helper.unwrap_or_default().to_string();
    given.flatpak = features.flatpak(settings.flatpak.unwrap_or(true));
}

/// As `configure` for operations that take the AUR helper and Flatpak at most, with a probe of
/// these alone. Its answer stays here, as every other package is unknown in it, not missing.
pub fn configure_sources(settings: &crate::settings::Settings) -> Result<(), Failure> {
    configure(settings, None);
    let names: Vec<&str> = ops::features::sources().collect();
    let probed = query(ops::features::PROBE, &names)?;
    sources(&mut GIVEN.lock().unwrap(), settings, &probed);
    Ok(())
}

/// What every operation is given.
static GIVEN: LazyLock<Mutex<Given>> = LazyLock::new(Default::default);

/// The AUR helper operations get.
pub fn aur() -> Option<String> {
    let helper = GIVEN.lock().unwrap().aur.clone();
    (!helper.is_empty()).then_some(helper)
}

/// Verbose output: the runtime answers no prompt.
pub fn terminal() -> bool {
    GIVEN.lock().unwrap().verbose
}

static DIR: OnceLock<Result<PathBuf, String>> = OnceLock::new();

/// Where the texts go: this user's runtime folder as the session names it, else the one for
/// temporary files. An empty name is none, or the texts would land in the working directory.
fn runtime(named: Option<std::ffi::OsString>) -> PathBuf {
    named
        .filter(|dir| !dir.is_empty())
        .map_or_else(ops::temporary, PathBuf::from)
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
fn command(op: Op, args: &[String], given: &Given) -> Result<Command, String> {
    // A unit test is no program that runs operations: those are tested in tests/integration/.
    if cfg!(test) {
        return Err(format!("{op} runs in the built program only"));
    }
    let mut cmd = Command::new("/proc/self/exe");
    std::os::unix::process::CommandExt::arg0(&mut cmd, "system-manager");
    cmd.args(["op", op.area.name, op.operation.name]).args(args);
    // Every tool answers in the words the operations read. A shell script one starts, such as
    // makepkg, would read BASH_ENV and ENV.
    cmd.env("LC_ALL", "C.UTF-8")
        .env(Given::NAME, given.text())
        .env("SUDO_PROMPT", ops::PROMPT)
        .env_remove("BASH_ENV")
        .env_remove("ENV");
    Ok(cmd)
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
    pub cause: Cause,
    /// The last lines of its output.
    pub tail: Vec<String>,
}

/// How it ended, as a bug report may say it.
#[derive(Debug, Clone, PartialEq)]
pub enum Cause {
    /// Where the operation says it failed.
    At(Box<Failed>),
    /// Why there is neither a place nor an exit code.
    Why(&'static str),
}

impl Failure {
    pub fn new(op: Op, detail: impl Into<String>) -> Failure {
        Failure {
            op,
            code: None,
            known: None,
            page: None,
            detail: detail.into(),
            cause: Cause::Why("no answer"),
            tail: Vec::new(),
        }
    }

    /// With what a bug report says in place of `detail`.
    pub fn why(self, why: &'static str) -> Failure {
        Failure {
            cause: Cause::Why(why),
            ..self
        }
    }

    /// What the interface itself refuses, in the words of the hint that knows `detail`.
    pub fn refused(op: Op, detail: impl Into<String>) -> Failure {
        let detail = detail.into();
        crate::error!("{op}: {detail}");
        let seen = Failure::classify(op, None, None, vec![detail.clone()]).why("refused");
        seen.keep(None);
        Failure {
            detail,
            tail: Vec::new(),
            ..seen
        }
    }

    /// From an exit code, where the operation says it failed first, and the output.
    pub fn classify(
        op: Op,
        code: Option<i32>,
        failed: Option<&Failed>,
        tail: Vec<String>,
    ) -> Failure {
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
        let detail = match (failed, code) {
            (Some(failed), _) => failed.to_string(),
            (_, Some(c)) => format!("{op}: exit {c}"),
            (_, None) => format!("{op}: stopped by a signal"),
        };
        Failure {
            op,
            code,
            known,
            page,
            detail,
            cause: match failed {
                Some(failed) => Cause::At(Box::new(failed.clone())),
                None => Cause::Why("stopped by a signal"),
            },
            tail,
        }
    }

    /// Logs the end of a run, and keeps it for a bug report.
    pub fn log(&self, step: Option<&'static str>) {
        crate::error!("{}: {}\n{}", self.op, self.headline(), self.detail);
        self.keep(step);
    }

    /// Keeps it for a bug report, with the key of the step a run had reached.
    pub fn keep(&self, step: Option<&'static str>) {
        if let Some(shared) = self.shared(step) {
            crate::log::failure(&shared);
        }
    }

    /// What it is without the words of anyone else, none for an end that is no failure.
    fn shared(&self, step: Option<&'static str>) -> Option<String> {
        let area = self.op.area;
        let declined = area.declined.iter().any(|(_, no)| self.known == Some(*no));
        if declined || self.code.is_some_and(|code| area.expected.contains(&code)) {
            return None;
        }
        let mut told: Vec<String> = step
            .map(|step| format!("step {step}"))
            .into_iter()
            .collect();
        match (&self.cause, self.code) {
            (Cause::At(at), _) => {
                told.push(format!("{}:{}", at.file, at.line));
                told.extend(at.program.clone());
                told.push(format!("exit {}", at.code));
            }
            (Cause::Why(_), Some(code)) => told.push(format!("exit {code}")),
            (Cause::Why(why), None) => told.push(why.to_string()),
        }
        let known = self.known.and_then(|text| text.lines().next());
        told.extend(known.map(str::to_string));
        Some(format!("{}: {}", self.op, told.join(", ")))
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
    fn the_texts_go_to_an_absolute_folder_whatever_is_set() {
        for named in [None, Some("".into())] {
            assert!(runtime(named).is_absolute());
        }
        assert_eq!(
            runtime(Some("/run/user/1".into())),
            Path::new("/run/user/1")
        );
    }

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
            Some(&Failed {
                code: 3,
                file: "packages.rs".into(),
                line: 15,
                command: "pacman -Q".into(),
                program: Some("pacman".into()),
            }),
            vec![],
        );
        assert_eq!(failed.known, None);
        assert_eq!(failed.detail, "packages.rs:15: pacman -Q (exit 3)");
        let shared = "packages installed: packages.rs:15, pacman, exit 3";
        assert_eq!(failed.shared(None).as_deref(), Some(shared));
        let shared = "upgrade run: step aur, exit 1, Package database not verified";
        assert_eq!(specific.shared(Some("aur")).as_deref(), Some(shared));
    }

    #[test]
    fn a_report_names_no_end_that_is_no_failure() {
        let ended = |op, code| Failure::classify(op, Some(code), None, Vec::new());
        let update = ops::upgrade::RUN;
        assert!(ended(update, 11).shared(None).is_some());
        let declined = Failure {
            known: ops::text(update.area.declined, 11),
            ..ended(update, 11)
        };
        assert_eq!(declined.shared(None), None);
        assert_eq!(ended(update, ops::upgrade::LEFT_OUT).shared(None), None);
        let missing = ended(ops::packages::INFO.op, ops::packages::NOT_FOUND);
        assert_eq!(missing.shared(None), None);
        let late = Failure::new(update, "private words").why("timeout");
        assert_eq!(late.shared(None).as_deref(), Some("upgrade run: timeout"));
    }
}
