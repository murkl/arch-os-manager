//! The scripts in `scripts/`, the only code that touches the system. A script is `<name>.sh`, one
//! `op_<name>` per operation, and `<name>.yaml` declaring them, `lib` holds what they share and
//! `data/` the files a script reads or puts in place.

mod lines;
mod progress;
mod prompt;
mod query;
mod run;
mod session;
pub mod sudo;

pub use progress::{Phase, Progress};
pub use prompt::Prompt;
pub use query::{query, query_bytes, query_lines, query_within};
pub use run::Run;
pub use session::{Event, running, wait};

use serde::Deserialize;
use std::collections::BTreeMap;
use std::os::fd::{BorrowedFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::i18n::t;

/// An operation of a script: `upgrade run`, `packages install`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Op {
    pub script: &'static str,
    pub name: &'static str,
}

impl std::fmt::Display for Op {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} {}", self.script, self.name)
    }
}

/// The operations by name, generated from the scripts' yaml by build.rs, also those only a
/// script or a test names.
#[allow(dead_code)]
pub mod op {
    use super::Op;
    include!(concat!(env!("OUT_DIR"), "/ops.rs"));
}

/// A script's yaml: the operations, and what the whole script shares.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Meta {
    #[serde(default)]
    pub ops: BTreeMap<String, OpMeta>,
    /// Exit codes from 10 on: headline, then the next step if any.
    #[serde(default)]
    pub errors: BTreeMap<i32, String>,
    /// The text of an exit code where the person said no to a program holding the terminal.
    #[serde(default)]
    pub declined: BTreeMap<i32, String>,
    /// Output a failure is recognised by. lib.yaml's apply to every script.
    #[serde(default)]
    pub hints: Vec<Hint>,
    /// features only: the optional packages by group, then by name. `probe_<name>` in the
    /// script tells whether one works. Read only by the test that holds the tables of
    /// `ops::features` to it.
    #[serde(default)]
    #[cfg_attr(not(test), expect(dead_code))]
    pub optional: BTreeMap<String, BTreeMap<String, Optional>>,
    /// features only: what a package may need of the system, with why it is not offered
    /// without. `fact_<name>` in the script tells whether it is there. Read only by that test.
    #[serde(default)]
    #[cfg_attr(not(test), expect(dead_code))]
    pub facts: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpMeta {
    pub title: String,
    /// Asked before the run: the question, then the irreversible effect.
    #[serde(default)]
    pub confirm: Option<String>,
    /// Calls sudo, so the password is asked before the run.
    #[serde(default)]
    pub sudo: bool,
    /// Optional packages it cannot run without.
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub steps: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hint {
    /// What a line of the output holds, any of them.
    #[serde(rename = "match")]
    pub patterns: Vec<String>,
    /// Headline, then the next step if any.
    pub text: String,
    /// The page that fixes it, by the id the command line knows it by.
    #[serde(default)]
    pub page: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(not(test), expect(dead_code))]
pub struct Optional {
    /// What the package adds, for the page that lists them.
    pub adds: String,
    /// The fact it is offered on.
    #[serde(default)]
    pub fact: Option<String>,
    /// A GNOME extension: the desktop script sets it up from extensions.gnome.org, no package.
    #[serde(default)]
    pub extension: bool,
}

impl Meta {
    /// What an area in Rust declares, which goes before its yaml.
    fn of(area: &crate::ops::Area) -> Meta {
        let texts = |own: &[(i32, &str)]| own.iter().map(|(k, v)| (*k, v.to_string())).collect();
        let op = |op: &crate::ops::Operation| OpMeta {
            title: op.title.to_string(),
            confirm: op.confirm.map(str::to_string),
            sudo: op.sudo,
            needs: op.needs.iter().map(|n| n.to_string()).collect(),
            steps: op
                .steps
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        };
        let hint = |hint: &crate::ops::Hint| Hint {
            patterns: hint.patterns.iter().map(|p| p.to_string()).collect(),
            text: hint.text.to_string(),
            page: hint.page.map(str::to_string),
        };
        Meta {
            ops: area
                .ops
                .iter()
                .map(|o| (o.name.to_string(), op(o)))
                .collect(),
            errors: texts(area.errors),
            declined: texts(area.declined),
            hints: area.hints.iter().map(hint).collect(),
            ..Meta::default()
        }
    }
}

pub fn parse_meta(src: &[u8]) -> Result<Meta, String> {
    let src = std::str::from_utf8(src).map_err(|e| e.to_string())?;
    serde_saphyr::from_str(src).map_err(|e| e.to_string())
}

/// The yaml of a script, by its name.
pub fn meta(script: &str) -> &'static Meta {
    static METAS: OnceLock<BTreeMap<&str, Meta>> = OnceLock::new();
    METAS
        .get_or_init(|| {
            crate::embedded::SCRIPTS
                .iter()
                .filter_map(|(path, bytes)| {
                    let script = path.strip_suffix(".yaml").filter(|s| !s.contains('/'))?;
                    let meta = parse_meta(bytes).unwrap_or_else(|e| panic!("scripts/{path}: {e}"));
                    Some((script, meta))
                })
                .chain(
                    crate::ops::AREAS
                        .iter()
                        .map(|area| (area.name, Meta::of(area))),
                )
                .collect()
        })
        .get(script)
        .unwrap_or_else(|| panic!("scripts/{script} has no yaml"))
}

impl Op {
    pub fn meta(self) -> &'static OpMeta {
        meta(self.script)
            .ops
            .get(self.name)
            .unwrap_or_else(|| panic!("{self} is not in its yaml"))
    }

    pub fn title(self) -> &'static str {
        t(&self.meta().title)
    }
}

/// Whether the optional packages an operation needs are all there.
pub fn available(op: Op, features: &crate::data::features::Features) -> bool {
    missing(op, features).is_none()
}

/// The first optional package an operation needs that is not there.
pub fn missing(op: Op, features: &crate::data::features::Features) -> Option<&'static str> {
    op.meta()
        .needs
        .iter()
        .find(|p| !features.ok(p))
        .map(String::as_str)
}

/// What the settings mean for a script, and the optional packages once they are known. The one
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

/// The AUR helper scripts get as `$SM_AUR`, empty for none.
pub fn set_aur(helper: Option<&str>) {
    *AUR.lock().unwrap() = helper.unwrap_or_default().to_string();
}

pub fn aur() -> Option<String> {
    let helper = AUR.lock().unwrap().clone();
    (!helper.is_empty()).then_some(helper)
}

static DIFF: Mutex<&str> = Mutex::new("");

/// The diff tool scripts get as `$SM_DIFF`, empty for none.
pub fn set_diff(tool: Option<&'static str>) {
    *DIFF.lock().unwrap() = tool.unwrap_or_default();
}

static FLATPAK: Mutex<&str> = Mutex::new("off");

/// Whether scripts update Flatpak, as `$SM_FLATPAK`: on or off.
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

/// Where the scripts go: this user's runtime folder as the session names it, else the one for
/// temporary files. An empty name is none, or the scripts would land in the working directory.
fn runtime(named: Option<std::ffi::OsString>) -> PathBuf {
    named
        .filter(|dir| !dir.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from)
}

/// The embedded scripts written out once per process, readable by this user only.
fn dir() -> Result<&'static Path, String> {
    DIR.get_or_init(|| {
        let dir = runtime(std::env::var_os("XDG_RUNTIME_DIR"))
            .join(format!("system-manager-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        for (name, bytes) in crate::embedded::SCRIPTS {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            std::fs::write(&path, bytes).map_err(|e| format!("{name}: {e}"))?;
        }
        Ok(dir)
    })
    .as_ref()
    .map(PathBuf::as_path)
    .map_err(Clone::clone)
}

/// A text for a script, as the path of a file beside the scripts. As an argument it would stand
/// in the log, and more than 128 KiB would start nothing.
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

/// Removes the scripts. Those written out right now are waited for, and none follow.
pub fn cleanup() {
    if let Ok(dir) = DIR.get_or_init(|| Err("ended".into())) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

fn command(op: Op, args: &[String]) -> Result<Command, String> {
    let mut cmd = match crate::ops::find(op.script, op.name) {
        // A unit test is no program that runs operations: those are tested in tests/ops.rs.
        Some(_) if cfg!(test) => return Err(format!("{op} runs in the built program only")),
        // This program as it runs, also after an update replaced its file.
        Some(_) => {
            let mut cmd = Command::new("/proc/self/exe");
            std::os::unix::process::CommandExt::arg0(&mut cmd, "system-manager");
            cmd.args(["op", op.script]);
            cmd
        }
        None => {
            let mut cmd = Command::new("bash");
            cmd.arg("--noprofile")
                .arg("--norc")
                .arg(dir()?.join(format!("{}.sh", op.script)));
            cmd
        }
    };
    cmd.arg(op.name).args(args);
    cmd.env("LC_ALL", "C.UTF-8")
        .env("SM_AUR", AUR.lock().unwrap().as_str())
        .env("SM_DIFF", *DIFF.lock().unwrap())
        .env("SM_FLATPAK", *FLATPAK.lock().unwrap())
        .env("SUDO_PROMPT", sudo::PROMPT)
        .env_remove("BASH_ENV")
        .env_remove("ENV");
    Ok(cmd)
}

/// Puts each fd at its number in the child: 3 where lib.sh writes its events, 4 and 5 where it
/// reads the password. Each goes above them all first, so none is overwritten before it moved.
/// Runs between fork and exec, so at most three and nothing allocated.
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

/// The line `n` of a script as written, for a failure in a pipeline, where bash names only
/// the last command.
fn source_line(file: &str, n: usize) -> Option<String> {
    let (_, body) = crate::embedded::SCRIPTS.iter().find(|(f, _)| *f == file)?;
    std::str::from_utf8(body)
        .ok()?
        .lines()
        .nth(n.checked_sub(1)?)
        .map(|l| l.trim().to_string())
}

/// Why an operation did not succeed, in the words of its yaml where it has them.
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

    /// From an exit code, the first `fail` line lib.sh wrote, and the output.
    pub fn classify(op: Op, code: Option<i32>, fail: Option<&str>, tail: Vec<String>) -> Failure {
        let own = meta(op.script);
        // The last line that names a cause. The longest pattern it holds is the most specific.
        let hint = || {
            tail.iter().rev().find_map(|line| {
                own.hints
                    .iter()
                    .chain(&meta("lib").hints)
                    .flat_map(|h| h.patterns.iter().map(move |p| (p, h)))
                    .filter(|(pattern, _)| line.contains(pattern.as_str()))
                    .max_by_key(|(pattern, _)| pattern.len())
                    .map(|(_, h)| h)
            })
        };
        let (known, page) = match code.and_then(|c| own.errors.get(&c)) {
            Some(text) => (Some(text.as_str()), None),
            None => match hint() {
                Some(h) => (Some(h.text.as_str()), h.page.as_deref()),
                None => (None, None),
            },
        };
        let detail = match (fail.map(|f| f.split('\t').collect::<Vec<_>>()), code) {
            (Some(f), _) if f.len() >= 5 => {
                let line = f[3]
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| source_line(f[2], n))
                    .unwrap_or(f[4].to_string());
                format!("{}:{}: {} (exit {})", f[2], f[3], line, f[1])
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

    /// The names of the files beside the scripts with an ending, sorted.
    fn named(ending: &str) -> Vec<String> {
        let mut v: Vec<String> = crate::embedded::SCRIPTS
            .iter()
            .filter(|(f, _)| !f.contains('/'))
            .filter_map(|(f, _)| f.strip_suffix(ending))
            .map(str::to_string)
            .collect();
        v.sort();
        v
    }

    /// The scripts with operations, lib left out.
    fn scripts() -> Vec<String> {
        named(".sh").into_iter().filter(|s| s != "lib").collect()
    }

    fn body(script: &str) -> String {
        let file = format!("{script}.sh");
        let (_, body) = crate::embedded::SCRIPTS
            .iter()
            .find(|(f, _)| *f == file)
            .unwrap();
        String::from_utf8(body.to_vec()).unwrap()
    }

    /// The names after a prefix of the functions of a script, as the yaml spells them.
    fn defined(script: &str, prefix: &str) -> Vec<String> {
        let mut v: Vec<String> = functions(script)
            .into_keys()
            .filter_map(|f| f.strip_prefix(prefix).map(|n| n.replace('_', "-")))
            .collect();
        v.sort();
        v
    }

    /// Each function of a script, by name, with its lines, comments left out.
    fn functions(script: &str) -> BTreeMap<String, Vec<String>> {
        let mut found = BTreeMap::new();
        let mut current: Option<(String, Vec<String>)> = None;
        for line in body(script).lines() {
            if let Some(name) = line.strip_suffix("() {") {
                current = Some((name.to_string(), Vec::new()));
            } else if line == "}" {
                if let Some((name, lines)) = current.take() {
                    found.insert(name, lines);
                }
            } else if let Some((_, lines)) = current.as_mut()
                && !line.trim_start().starts_with('#')
            {
                lines.push(line.to_string());
            }
        }
        found
    }

    #[test]
    fn every_script_has_its_yaml_and_any_other_file_is_data_named_after_its_script() {
        assert_eq!(named(".sh"), named(".yaml"));
        for (f, _) in crate::embedded::SCRIPTS {
            let fits = match f.split_once('/') {
                None => f.ends_with(".sh") || f.ends_with(".yaml"),
                Some(("data", file)) => named(".sh")
                    .iter()
                    .any(|s| file.starts_with(&format!("{s}-"))),
                Some(_) => false,
            };
            assert!(fits, "scripts/{f} belongs to no script");
        }
    }

    #[test]
    fn every_operation_is_a_function_and_every_function_named_op_an_operation() {
        for s in scripts() {
            let declared: Vec<String> = meta(&s).ops.keys().cloned().collect();
            assert_eq!(defined(&s, "op_"), declared, "{s}");
        }
    }

    #[test]
    fn sudo_is_declared_exactly_where_the_operation_calls_it() {
        for o in op::ALL {
            let lines = &functions(o.script)[&format!("op_{}", o.name.replace('-', "_"))];
            let calls = lines.iter().any(|l| l.contains("sudo "));
            assert_eq!(
                o.meta().sudo,
                calls,
                "{o}: sudo is {} but {}",
                o.meta().sudo,
                if calls { "is called" } else { "is not" }
            );
        }
        // A helper that elevates would hide it from the line above.
        for s in scripts() {
            for (name, lines) in functions(&s) {
                if !name.starts_with("op_") {
                    assert!(
                        !lines.iter().any(|l| l.contains("sudo ")),
                        "{s}: {name} calls sudo outside an operation"
                    );
                }
            }
        }
    }

    #[test]
    fn declared_errors_are_exactly_the_codes_exited_with() {
        for s in scripts() {
            let mut used: Vec<i32> = body(&s)
                .lines()
                .filter(|l| !l.trim_start().starts_with('#'))
                .flat_map(|l| {
                    l.match_indices("exit ")
                        .map(|(i, _)| l[i + 5..].to_string())
                        .collect::<Vec<_>>()
                })
                .filter_map(|rest| {
                    rest.split(|c: char| !c.is_ascii_digit())
                        .next()
                        .and_then(|d| d.parse().ok())
                })
                .filter(|c| *c >= 10)
                .collect();
            used.sort();
            used.dedup();
            let declared: Vec<i32> = meta(&s).errors.keys().copied().collect();
            assert_eq!(used, declared, "{s}");
            for code in meta(&s).declined.keys() {
                assert!(used.contains(code), "{s}: declined {code} has no exit line");
            }
        }
    }

    #[test]
    fn needs_name_only_optional_packages_and_hints_only_pages() {
        for o in op::ALL {
            for p in &o.meta().needs {
                assert!(
                    crate::data::features::package(p).is_some(),
                    "{o} needs {p}, which features does not declare"
                );
            }
        }
        for s in named(".yaml") {
            for h in &meta(&s).hints {
                if let Some(page) = &h.page {
                    assert!(
                        crate::ui::Target::from_id(page).is_some(),
                        "{s}: hint {:?} names {page}, no page",
                        h.patterns
                    );
                }
            }
        }
    }

    #[test]
    fn every_package_and_fact_is_told_by_a_function_and_every_such_function_declared() {
        let mut packages: Vec<&str> = crate::data::features::packages()
            .map(|(_, name, _)| name)
            .collect();
        packages.sort();
        assert_eq!(defined("features", "probe_"), packages);
        let declared = crate::ops::features::FACTS.iter();
        let facts: Vec<&str> = declared.map(|fact| fact.name).collect();
        assert_eq!(defined("features", "fact_"), facts);
        for (_, p, package) in crate::data::features::packages() {
            if let Some(fact) = &package.fact {
                assert!(
                    facts.contains(fact),
                    "{p} is offered on {fact}, which features does not declare"
                );
            }
        }
        for s in named(".yaml").iter().filter(|s| *s != "features") {
            assert!(
                meta(s).optional.is_empty() && meta(s).facts.is_empty(),
                "{s} declares what only features reads"
            );
        }
    }

    #[test]
    fn classify_prefers_the_declared_error_then_hints_then_the_trap() {
        let declared = Failure::classify(op::UPGRADE_LIST, Some(10), None, vec![]);
        assert!(declared.known.is_some());
        let hinted = Failure::classify(
            op::UPGRADE_RUN,
            Some(1),
            None,
            vec!["error: failed to init transaction (unable to lock database)".into()],
        );
        assert!(hinted.known.unwrap().contains("locked"));
        assert_eq!(hinted.page, Some("repair"));
        let specific = Failure::classify(
            op::UPGRADE_RUN,
            Some(1),
            None,
            vec!["error: failed to synchronize all databases (invalid or corrupted database (PGP signature))".into()],
        );
        assert_eq!(specific.page, Some("mirrors"));
        let trapped = Failure::classify(
            op::PACKAGES_INSTALLED,
            Some(1),
            Some("fail\t3\tpackages.sh\t15\tsed 's/^/pkg/'"),
            vec![],
        );
        assert_eq!(trapped.known, None);
        assert_eq!(
            trapped.detail,
            "packages.sh:15: pacman -Q | sed 's/^/pkg\\t/; s/ /\\t/' (exit 3)"
        );
    }

    /// What a downgrade calls sudo with, out of reach of the system.
    fn downgraded(file: &str) -> String {
        let script = r#"sudo() { echo "$*"; }; pacman-conf() { printf '%s\n' /old /cache/pkg/; }; . "$0" downgrade "$1" 3>&2"#;
        let packages = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/packages.sh");
        let mut cmd = Command::new("/usr/bin/bash");
        cmd.args(["-c", script, packages, file]);
        cmd.env_clear().env("PATH", "/nowhere");
        String::from_utf8(cmd.output().unwrap().stdout).unwrap()
    }

    #[test]
    fn a_downgrade_takes_only_files_of_the_cache_and_the_archive() {
        for file in [
            "/cache/pkg/foo-1:1-1-any.pkg.tar.zst",
            "https://archive.archlinux.org/packages/f/foo/foo-1-1-any.pkg.tar.zst",
        ] {
            assert_eq!(downgraded(file), format!("pacman -U -- {file}\n"));
        }
        for file in [
            "/tmp/foo-1-1-any.pkg.tar.zst",
            "foo-1-1-any.pkg.tar.zst",
            "/cache/pkg/new/foo-1-1-any.pkg.tar.zst",
            "/cache/pkg/../foo-1-1-any.pkg.tar.zst",
            "/tmp/new\n/cache/pkg/foo-1-1-any.pkg.tar.zst",
            "http://archive.archlinux.org/packages/f/foo/foo-1-1-any.pkg.tar.zst",
            "https://archive.archlinux.org.example.org/packages/f/foo/foo-1-1-any.pkg.tar.zst",
        ] {
            assert_eq!(downgraded(file), "", "{file}");
        }
    }

    /// How an operation ends and what it prints, out of reach of the system: `stand_in` takes the
    /// place of programs.
    fn outcome(script: &str, args: &str, stand_in: &str, runtime: &Path) -> (Option<i32>, String) {
        let args = format!("{args} 3>&2 4</dev/null 5</dev/null");
        let out = stood_in(script, &args, stand_in, runtime).output().unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap())
    }

    /// An operation out of reach of the system, `args` as the shell reads them.
    pub(super) fn stood_in(script: &str, args: &str, stand_in: &str, runtime: &Path) -> Command {
        let stand_ins = r#"
            systemd-inhibit() { false; }
            for tool in awk cat cmp date find flock git grep install mkdir mktemp rm sort tail tr; do
                eval "$tool() { /usr/bin/$tool \"\$@\"; }"
            done"#;
        let file = format!("{}/scripts/{script}.sh", env!("CARGO_MANIFEST_DIR"));
        let run = format!("{stand_ins}\n{stand_in}\nexport -f $(compgen -A function)");
        let mut cmd = Command::new("/usr/bin/bash");
        cmd.arg("-c")
            .arg(format!(r#"{run}; exec "$BASH" "$0" {args}"#))
            .arg(file)
            .env_clear()
            .env("PATH", "/nowhere")
            .env("XDG_RUNTIME_DIR", runtime)
            .envs([("SM_RUN", "Test"), ("SM_AUR", ""), ("SM_FLATPAK", "off")]);
        cmd
    }

    #[test]
    fn a_second_update_ends_before_pacman() {
        let runtime = std::env::temp_dir().join(format!("sm-updates-{}", std::process::id()));
        std::fs::create_dir_all(&runtime).unwrap();
        let update = || {
            outcome(
                "upgrade",
                "run --reviewed",
                r#"sudo() { echo "$*"; }"#,
                &runtime,
            )
        };
        let lock = std::fs::File::create(runtime.join("system-manager-upgrade.lock")).unwrap();
        rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockShared).unwrap();
        assert_eq!(update(), (Some(17), String::new()));
        drop(lock);
        assert_eq!(update(), (Some(0), "pacman -Syu\n".into()));
        std::fs::remove_dir_all(&runtime).unwrap();
    }

    #[test]
    fn an_update_without_the_aur_tells_what_it_left_out() {
        let update = |pending: &str| {
            let stand_in = format!(
                r#"export SM_AUR=paru
                sudo() {{ echo "$*"; }}
                pgrep() {{ false; }}
                paru() {{ if [ "$1" = -Qua ]; then {pending}; else echo "built $*"; fi; }}"#
            );
            outcome(
                "upgrade",
                "run --reviewed",
                &stand_in,
                Path::new("/nowhere"),
            )
        };
        for (pending, code) in [
            ("false", 0),
            ("echo offline >&2; false", 13),
            ("echo foo 1-1 '->' 2-1", 18),
        ] {
            assert_eq!(
                update(pending),
                (Some(code), "pacman -Syu\n".into()),
                "{pending}"
            );
        }
    }

    #[test]
    fn an_update_builds_no_package_named_without_its_review() {
        use std::os::unix::fs::PermissionsExt;
        let runtime = std::env::temp_dir().join(format!("sm-unseen-{}", std::process::id()));
        let makepkg = runtime.join("bin/makepkg");
        std::fs::create_dir_all(runtime.join("bin")).unwrap();
        std::fs::write(&makepkg, "#!/usr/bin/bash\necho \"built ${PWD##*/}\"\n").unwrap();
        std::fs::set_permissions(&makepkg, std::fs::Permissions::from_mode(0o755)).unwrap();
        // The helper builds each package in a folder of its name, with the makepkg it is given.
        let stand_in = r#"export SM_AUR=paru PATH="$XDG_RUNTIME_DIR/bin" TMPDIR="$XDG_RUNTIME_DIR"
            sudo() { echo "$*"; }
            pgrep() { false; }
            touch() { /usr/bin/touch "$@"; }
            git() { :; }
            paru() {
                local makepkg=makepkg package
                while [ $# -gt 0 ] && [ "$1" != -- ]; do
                    if [ "$1" = --makepkg ]; then makepkg="$BASH $2"; fi
                    shift
                done
                for package in "${@:2}"; do
                    mkdir -p "$XDG_RUNTIME_DIR/${package#aur/}"
                    (cd "$XDG_RUNTIME_DIR/${package#aur/}" && $makepkg) || return
                done
            }"#;
        let update = |args: &str| outcome("upgrade", args, stand_in, &runtime);
        let updates = [
            update("run --reviewed foo"),
            update("run --pin foo c0ffee '' --reviewed foo"),
            update("run --pin foo c0ffee '' --reviewed foo bar"),
        ];
        let left = std::fs::read_dir(&runtime).unwrap().flatten();
        let left: Vec<_> = left.map(|entry| entry.file_name()).collect();
        std::fs::remove_dir_all(&runtime).unwrap();
        assert!(
            !left
                .iter()
                .any(|name| name.as_encoded_bytes().starts_with(b"tmp.")),
            "{left:?}"
        );
        let ended = |code, built: &str| (Some(code), format!("pacman -Syu\n{built}"));
        let built = "built foo\n";
        assert_eq!(updates, [ended(16, ""), ended(0, built), ended(16, built)]);
    }

    #[test]
    fn a_locked_account_is_told_only_after_a_refused_password() {
        let check = |given: &str, attempts: &str| {
            let stand_in = format!(
                "{given}
                sudo() {{ false; }}
                id() {{ echo user; }}
                sed() {{ case \"$*\" in *unlock_time*) echo 600 ;; *) echo 2 ;; esac; }}
                at() {{ echo \"$(date --date=\"$1 min\" '+%F %T') TTY /dev/pts/0 $2\"; }}
                faillock() {{ echo When Type Source Valid; {attempts}; }}"
            );
            outcome("system", "validate", &stand_in, Path::new("/nowhere")).0
        };
        let password = "export SM_PASSWORD=on";
        let two = "at -2 V; at -9 V";
        assert_eq!(check(password, two), Some(1));
        // One that no longer counts, fewer than lock it, a lock that ran out, and without
        // pam_faillock.
        assert_eq!(check(password, "at -2 V; at -9 I"), Some(10));
        assert_eq!(check(password, "at -2 V"), Some(10));
        assert_eq!(check(password, "at -11 V; at -20 V"), Some(10));
        assert_eq!(check(password, "false"), Some(10));
        assert_eq!(check("", two), Some(10));
    }

    /// A folder with the AUR package `foo`, whose commits `commands` make with `commit`, of every
    /// file or the one named, and the stand-in by which an operation clones it, called where git
    /// fails and with git settings that change files.
    fn aur_package(test: &str, commands: &str) -> (PathBuf, String) {
        let dir = std::env::temp_dir().join(format!("sm-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = format!(
            r#"set -e
            commit() {{ git add -- "${{1:-.}}"; git -c user.name=a -c user.email=a commit --quiet -m a; }}
            git init --quiet broken
            echo '[' >broken/.git/config
            mkdir git
            echo '* text eol=crlf' >git/attributes
            git init --quiet foo.git
            cd foo.git
            {commands}"#
        );
        let mut cmd = Command::new("/usr/bin/bash");
        cmd.args(["-c", &script]).current_dir(&dir);
        cmd.env("GIT_CONFIG_GLOBAL", "/dev/null");
        assert!(cmd.status().unwrap().success());
        let own = "[core]\nautocrlf = true\n\
            [url \"ssh://nowhere/\"]\ninsteadOf = https://aur.archlinux.org/foo";
        std::fs::write(dir.join("gitconfig"), own).unwrap();
        let stand_in = format!(
            r#"cd {0}/broken
            export XDG_CONFIG_HOME={0} GIT_CONFIG_GLOBAL={0}/gitconfig GIT_CONFIG_COUNT=1
            export GIT_CONFIG_KEY_0=url.file://{0}/.insteadOf GIT_CONFIG_VALUE_0=https://aur.archlinux.org/
            timeout() {{
                [ "$4" = GIT_ALLOW_PROTOCOL=https ] || return
                PATH=/usr/bin /usr/bin/env GIT_ALLOW_PROTOCOL=file "${{@:5}}"
            }}"#,
            dir.display()
        );
        (dir, stand_in)
    }

    /// The commit `rev` of the package in `dir`.
    fn commit_of(dir: &Path, rev: &str) -> String {
        let mut cmd = Command::new("git");
        cmd.args(["rev-parse", rev])
            .current_dir(dir.join("foo.git"));
        let out = String::from_utf8(cmd.output().unwrap().stdout).unwrap();
        out.trim().to_string()
    }

    #[test]
    fn a_review_shows_every_file_as_it_is_built() {
        let (dir, stand_in) = aur_package(
            "review",
            r#"echo '# $Format:evil$ ¥' >PKGBUILD
            echo hidden >foo.install
            echo dash >-
            echo break >$'logo.png\nx.install'
            ln -s foo.install link.install
            { yes | head -n 100000; printf '\0'; } >late.sh
            : >empty
            echo 'install = .SRCINFO' >.SRCINFO
            commit
            echo '* export-ignore export-subst working-tree-encoding=SHIFT_JIS' >.gitattributes
            commit .gitattributes
            ln -s foo.git ../clone.git"#,
        );
        let commit = commit_of(&dir, "HEAD");
        let shown = ["foo", "clone"].map(|name| {
            let args = format!("pkgbuild {name}");
            outcome("packages", &args, &stand_in, Path::new("/nowhere"))
        });
        std::fs::remove_dir_all(&dir).unwrap();
        let files = [
            "PKGBUILD\n\t# $Format:evil$ ¥",
            "-\n\tdash",
            ".SRCINFO\n\tinstall = .SRCINFO",
            ".gitattributes\n\t* export-ignore export-subst working-tree-encoding=SHIFT_JIS",
            "empty",
            "foo.install\n\thidden",
            "late.sh\nbinary",
            "link.install\nbinary",
            "logo.png?x.install\n\tbreak",
        ];
        let files: String = files.iter().map(|f| format!("file\t{f}\n")).collect();
        let whole = (Some(0), format!("commit\t{commit}\n{files}"));
        assert_eq!(shown, [whole.clone(), whole]);
    }

    /// `timeout` ends git, but not the program git leaves the request to.
    #[test]
    fn a_clone_without_an_answer_ends_at_its_limit() {
        let stand_in = r#"export SM_TERMINAL=off
            sudo() { :; }
            pacman() { false; }
            timeout() { /usr/bin/sleep 9 & echo no answer >&2; return 124; }"#;
        for (script, args) in [("packages", "pkgbuild foo"), ("features", "install paru")] {
            let started = std::time::Instant::now();
            let (code, _) = outcome(script, args, stand_in, Path::new("/nowhere"));
            assert_eq!(code, Some(10), "{script}");
            assert!(started.elapsed().as_secs() < 5, "{script}");
        }
    }

    #[test]
    fn an_account_database_is_never_replaced() {
        let take = |file: &str| {
            let stand_in = format!(
                "sudo() {{ echo \"$*\"; }}
                pacdiff() {{ echo {file}.pacnew; }}"
            );
            let args = format!("take {file}.pacnew");
            outcome("pacnew", &args, &stand_in, Path::new("/nowhere"))
        };
        let merged = include_str!("../../scripts/data/pacnew-merge-only");
        assert!(merged.lines().any(|file| file == "/etc/sudoers"));
        for file in merged.lines() {
            assert_eq!(take(file), (Some(14), String::new()), "{file}");
        }
        let moved = "mv -f -- /etc/pacman.conf.pacnew /etc/pacman.conf\n";
        assert_eq!(take("/etc/pacman.conf"), (Some(0), moved.to_string()));
    }

    #[test]
    fn a_helper_is_built_from_the_commit_shown() {
        let (dir, stand_in) = aur_package(
            "helper",
            r#"echo '# $Format:evil$' >PKGBUILD
            echo 'PKGBUILD export-subst' >.gitattributes
            commit
            echo unseen >PKGBUILD
            commit
            ln -s foo.git ../paru.git"#,
        );
        let stand_in = format!(
            r#"{stand_in}
            sudo() {{ echo "$*"; }}
            pacman() {{ false; }}
            makepkg() {{ cat PKGBUILD; }}"#
        );
        let commit = commit_of(&dir, "HEAD~");
        let install = |args: &str| outcome("features", args, &stand_in, Path::new("/nowhere"));
        let pinned = install(&format!("install --pin paru {commit} '' paru"));
        let mine = dir.join("mine");
        std::fs::write(&mine, "mine").unwrap();
        let mine = mine.display();
        let edited = install(&format!("install --pin paru {commit} {mine} paru"));
        let latest = install("install paru");
        std::fs::remove_dir_all(&dir).unwrap();
        let built = |text: &str| (Some(0), format!("pacman -S --needed base-devel\n{text}"));
        assert_eq!(pinned, built("# $Format:evil$\n"));
        assert_eq!(edited, built("mine"));
        assert_eq!(latest, built("unseen\n"));
    }

    #[test]
    fn a_build_goes_on_with_the_password_given() {
        let stand_in = r#"export SM_PASSWORD=on
            sudo() { :; }
            pacman() { false; }
            timeout() { /usr/bin/mkdir "${!#}"; }
            makepkg() { [[ $* == *--force* ]] && echo "$PACMAN_AUTH"; }"#;
        let built = outcome("features", "install paru", stand_in, Path::new("/nowhere"));
        assert_eq!(built, (Some(0), "sudo\n".into()));
    }

    /// The helper's copy has them as `.gitattributes` and this user's git settings say, and may be
    /// of a commit before. makepkg refuses what it has built already, unless told to.
    #[test]
    fn a_build_takes_the_files_as_shown() {
        let (dir, _) = aur_package(
            "build",
            r#"echo 'true ¥; evil' >PKGBUILD
            echo old >foo.install
            commit
            echo 'PKGBUILD working-tree-encoding=SHIFT_JIS' >.gitattributes
            commit .gitattributes
            git clone --quiet . ../foo
            # git looks into a file again that is as new as its index.
            touch -d '1 hour ago' ../foo/PKGBUILD
            git -C ../foo update-index --refresh
            git rm --quiet foo.install
            commit .gitattributes
            git -C ../foo fetch --quiet
            printf '%s\n' '#!/bin/bash -e' \
                'if [ $# -eq 0 ]; then cat PKGBUILD; ls; else [[ $* == *--force* ]]; fi' \
                '[ "${GIT_CONFIG_GLOBAL##*/}" = gitconfig ]' >../makepkg
            chmod +x ../makepkg
            mkdir -p ../pins/foo"#,
        );
        let copy = std::fs::read_to_string(dir.join("foo/PKGBUILD")).unwrap();
        assert_eq!(copy, "true \\; evil\n");
        let pin = dir.join("pins/foo");
        std::fs::write(pin.join("commit"), commit_of(&dir, "HEAD")).unwrap();
        let build = || {
            let mut cmd = Command::new("/usr/bin/bash");
            cmd.arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/scripts/data/lib-makepkg.sh"
            ))
            .current_dir(dir.join("foo"))
            .env("PATH", format!("{}:/usr/bin", dir.display()))
            .env("SM_PINS", dir.join("pins"))
            .env("XDG_CONFIG_HOME", &dir)
            .env("GIT_CONFIG_GLOBAL", dir.join("gitconfig"));
            let out = cmd.output().unwrap();
            assert!(out.status.success());
            String::from_utf8(out.stdout).unwrap()
        };
        let shown = build();
        std::fs::write(pin.join("PKGBUILD"), "mine\n").unwrap();
        std::fs::remove_file(pin.join("ready")).unwrap();
        let edited = build();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(shown, "true ¥; evil\nPKGBUILD\n");
        assert_eq!(edited, "mine\nPKGBUILD\n");
    }

    /// A helper installs the archive of a dependency unbuilt where one of this version lies there.
    #[test]
    fn a_build_leaves_no_archive_from_before() {
        let dir = std::env::temp_dir().join(format!("sm-archive-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("pins/foo/ready")).unwrap();
        std::fs::create_dir_all(dir.join("foo")).unwrap();
        let script = r#"PATH=$PWD/..:/usr/bin
            printf '%s\n' '#!/bin/bash' 'echo "$PWD/a b.pkg.tar"' >../makepkg
            chmod +x ../makepkg
            for _ in before after; do
                echo >'a b.pkg.tar'
                "$BASH" "$0" --packagelist --ignorearch
                ls
            done"#;
        let mut cmd = Command::new("/usr/bin/bash");
        cmd.args(["-c", script])
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/scripts/data/lib-makepkg.sh"
            ))
            .current_dir(dir.join("foo"))
            .env("SM_PINS", dir.join("pins"));
        let out = String::from_utf8(cmd.output().unwrap().stdout).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let archive = format!("{}/foo/a b.pkg.tar\n", dir.display());
        assert_eq!(out, format!("{archive}{archive}a b.pkg.tar\n"));
    }
}
