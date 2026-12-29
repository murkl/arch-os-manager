//! What reads or changes the system: a module per area, an operation a function and an entry in
//! its area. The program runs one as `system-manager op <area> <name>`, a process of its own, so
//! a time limit, an interrupt and a terminal reach it alone.

pub mod aur;
pub mod cleanup;
pub mod desktop;
mod exec;
pub mod features;
pub mod firmware;
mod leftovers;
pub mod link;
pub mod mirrors;
pub mod packages;
pub mod pacnew;
pub mod repair;
pub mod services;
mod sudo;
pub mod system;
pub mod upgrade;

pub use aur::makepkg;
pub use exec::{Cx, Fail, Lock, Result, exit, lock_path, temporary};
pub use link::{Event, Failed, Given};
pub use sudo::PROMPT;

use std::marker::PhantomData;
use std::process::ExitCode;

use exec::{OrFail, say};

/// `Reading` from a name per reading.
macro_rules! readings {
    ($($(#[$about:meta])* $reading:ident,)*) => {
        /// What several pages show of the system, for a run to name what it changes.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Reading {
            $($(#[$about])* $reading,)*
        }

        impl Reading {
            pub const ALL: &[Reading] = &[$(Reading::$reading,)*];
        }
    };
}

readings! {
    /// The optional packages and the facts of the system.
    Features,
    /// Kernel, a pending restart, the versions of pacman and the desktop.
    System,
    Updates,
    News,
    /// The installed packages, and those of them the AUR dropped.
    Installed,
    Services,
    /// The errors of this boot.
    Journal,
    Pacnew,
    /// The plan of the clean-up.
    Cleanup,
    /// The mirror list and its timer.
    Mirrors,
    Firmware,
}

pub struct Operation {
    pub name: &'static str,
    /// What it does, as a gerund.
    pub title: &'static str,
    /// Asked before the run: the question, then the irreversible effect.
    pub confirm: Option<&'static str>,
    /// Calls sudo, which asks for the password before the run begins.
    pub sudo: bool,
    /// Shows files only root may read, so its output stays out of the log.
    pub private: bool,
    /// Optional packages it cannot run without.
    pub needs: &'static [&'static str],
    /// The text shown for `Cx::step` with the key, and how long the step takes next to the others.
    pub steps: &'static [(&'static str, &'static str, u32)],
    /// What its run changes, which the interface reads anew after it, however it ended. Every
    /// reading unless it names fewer, so one left out costs time and shows nothing stale.
    pub changes: &'static [Reading],
    pub run: fn(&mut Cx, &[String]) -> Result,
}

impl Operation {
    pub const fn new(
        name: &'static str,
        title: &'static str,
        run: fn(&mut Cx, &[String]) -> Result,
    ) -> Operation {
        Operation {
            name,
            title,
            confirm: None,
            sudo: false,
            private: false,
            needs: &[],
            steps: &[],
            changes: Reading::ALL,
            run,
        }
    }
}

/// Output a failure is recognised by.
pub struct Hint {
    /// What a line of the output holds, any of them.
    pub patterns: &'static [&'static str],
    /// Headline, then the next step if any.
    pub text: &'static str,
    /// The page that fixes it, by the id the command line knows it by.
    pub page: Option<&'static str>,
}

/// What several areas end with.
const OUTDATED: &str = "System not up to date\nUpdate first.\n";
const BUILDING: &str = "Another package build running\nWait until it finishes.\n";
const UNREACHABLE: &str = "AUR unreachable";
const UNREVIEWED: &str = "AUR package not reviewed\nTry again.\n";
const GONE: Hint = Hint {
    patterns: &["The requested URL returned error: 404"],
    text: "Package no longer on the server",
    page: Some("upgrade"),
};

pub struct Area {
    pub name: &'static str,
    pub ops: &'static [Operation],
    /// How a run takes the lock of the area.
    pub lock: Lock,
    /// Exit codes from 10 on: headline, then the next step if any.
    pub errors: &'static [(i32, &'static str)],
    /// Those of them that are no failure, as the person chose so or nothing is there, for a bug
    /// report to leave out.
    pub expected: &'static [i32],
    /// The text of an exit code where the person said no to a program holding the terminal.
    pub declined: &'static [(i32, &'static str)],
    pub hints: &'static [Hint],
}

impl Area {
    pub const fn new(name: &'static str, ops: &'static [Operation]) -> Area {
        Area {
            name,
            ops,
            lock: Lock::Shared,
            errors: &[],
            expected: &[],
            declined: &[],
            hints: &[],
        }
    }

    /// The operation with the name. One the area does not declare fails the build.
    pub const fn op(&'static self, name: &str) -> Op {
        let mut at = 0;
        while at < self.ops.len() {
            if same(self.ops[at].name, name) {
                return Op {
                    area: self,
                    operation: &self.ops[at],
                };
            }
            at += 1;
        }
        panic!("the area declares no operation of this name")
    }

    /// As `op`, for an operation that reads and answers with a `T`.
    pub const fn query<T>(&'static self, name: &str) -> Query<T> {
        Query {
            op: self.op(name),
            answer: PhantomData,
        }
    }
}

/// `a == b`, which a constant cannot ask of two texts.
const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut at = 0;
    while at < a.len() && at < b.len() && a[at] == b[at] {
        at += 1;
    }
    at == a.len() && at == b.len()
}

/// An operation of an area: `upgrade run`, `packages install`.
#[derive(Clone, Copy)]
pub struct Op {
    pub area: &'static Area,
    pub operation: &'static Operation,
}

impl Op {
    pub fn title(self) -> &'static str {
        crate::i18n::t(self.operation.title)
    }
}

impl Op {
    /// What names it. A constant that holds one may lie at another address wherever it is used.
    fn named(&self) -> (&'static str, &'static str) {
        (self.area.name, self.operation.name)
    }
}

impl PartialEq for Op {
    fn eq(&self, other: &Op) -> bool {
        self.named() == other.named()
    }
}

impl Eq for Op {}

impl std::hash::Hash for Op {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.named().hash(state);
    }
}

impl std::fmt::Display for Op {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} {}", self.area.name, self.operation.name)
    }
}

impl std::fmt::Debug for Op {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Op({self})")
    }
}

/// An operation that reads, with the type of its answer: the operation tells a `T` through it
/// and `run::query` returns one, so neither names another type.
pub struct Query<T> {
    pub op: Op,
    answer: PhantomData<fn() -> T>,
}

impl<T> Clone for Query<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Query<T> {}

impl<T: serde::Serialize> Query<T> {
    /// Answers with `value`, as one line of JSON.
    #[track_caller]
    pub fn tell(self, value: &T) -> Result {
        let mut line = serde_json::to_vec(value).or_fail(self.op)?;
        line.push(b'\n');
        exec::pass(&line);
        Ok(())
    }
}

/// The text declared for a key: a step, an exit code.
pub fn text<K: PartialEq>(texts: &[(K, &'static str)], key: K) -> Option<&'static str> {
    texts.iter().find(|(k, _)| *k == key).map(|(_, text)| *text)
}

/// The text of a step, and where it lies among all of them, from 0 to 1.
pub fn step(
    steps: &'static [(&str, &'static str, u32)],
    key: &str,
) -> Option<(&'static str, (f64, f64))> {
    let at = steps.iter().position(|(k, ..)| *k == key)?;
    let until = |n: usize| f64::from(steps[..n].iter().map(|(.., long)| long).sum::<u32>());
    let all = until(steps.len());
    Some((steps[at].1, (until(at) / all, until(at + 1) / all)))
}

/// Causes recognised in the output of any run, and the page that fixes them.
pub static HINTS: &[Hint] = &[
    Hint {
        patterns: &["unable to lock database"],
        text: "Package database locked",
        page: Some("repair"),
    },
    Hint {
        patterns: &["(PGP signature)", "is unknown trust"],
        text: "Signature not verified\nRenew the keyring with Repair.\n",
        page: Some("repair"),
    },
    Hint {
        patterns: &["exists in filesystem"],
        text: "File conflict\nRemove or move the file.\n",
        page: None,
    },
    Hint {
        patterns: &["failed retrieving file"],
        text: "Download failed\nCheck the connection or rank the mirrors.\n",
        page: Some("mirrors"),
    },
    Hint {
        patterns: &["not enough free disk space", "No space left on device"],
        text: "Disk full",
        page: Some("cleanup"),
    },
    Hint {
        patterns: &["breaks dependency"],
        text: "Dependency would break",
        page: None,
    },
    Hint {
        patterns: &["invalid or corrupted database"],
        text: "Package database not verified",
        page: Some("mirrors"),
    },
    Hint {
        patterns: &["could not satisfy dependencies"],
        text: "Missing dependency",
        page: None,
    },
    Hint {
        patterns: &["Could not resolve host"],
        text: "No internet connection",
        page: None,
    },
    Hint {
        patterns: &[
            "is not in the sudoers file",
            "may not run sudo on",
            "is not allowed to run sudo on",
        ],
        text: "User not in sudoers\nAdd the user to wheel and allow wheel with visudo.\n",
        page: None,
    },
    Hint {
        // sudo tells a locked account from a wrong password only without its `pam_silent`.
        patterns: &["incorrect password attempt"],
        text: "Password refused\nToo many attempts lock the account for a while.\n",
        page: None,
    },
    Hint {
        patterns: &["timed out reading password"],
        text: "No password entered in time",
        page: None,
    },
    Hint {
        patterns: &["error while loading shared libraries: libalpm"],
        text: "AUR helper built for an older pacman\nRebuild it.\n",
        page: Some("features"),
    },
];

pub static AREAS: &[&Area] = &[
    &cleanup::AREA,
    &desktop::AREA,
    &features::AREA,
    &firmware::AREA,
    &mirrors::AREA,
    &packages::AREA,
    &pacnew::AREA,
    &repair::AREA,
    &services::AREA,
    &system::AREA,
    &upgrade::AREA,
];

/// Every operation of every area.
pub fn all() -> impl Iterator<Item = Op> {
    let of = |area: &'static Area| area.ops.iter().map(move |operation| Op { area, operation });
    AREAS.iter().copied().flat_map(of)
}

pub fn find(area: &str, name: &str) -> Option<Op> {
    all().find(|op| op.area.name == area && op.operation.name == name)
}

/// `system-manager op <area> <name> [--pin <base> <commit> <PKGBUILD>]… [argument]…`: 0, the
/// code of a declared error, or 1 after the line on fd 3 that says where it failed.
pub fn main(args: &[String]) -> ExitCode {
    let found = match args {
        [area, name, ..] => find(area, name),
        _ => None,
    };
    let Some(op) = found else {
        say!("no operation '{}'", args.join(" "));
        return ExitCode::from(2);
    };
    let (pins, args) = match aur::pins(&args[2..]) {
        Ok(pinned) => pinned,
        Err((code, why)) => {
            say!("{why}");
            return ExitCode::from(code);
        }
    };
    let result = Cx::enter(op).and_then(|mut cx| {
        // After the password, so a run left at its question has laid out nothing.
        let pinned = if pins.is_empty() {
            Ok(())
        } else {
            aur::pin(&mut cx, &pins)
        };
        let result = pinned.and_then(|()| {
            cx.trace();
            (op.operation.run)(&mut cx, args)
        });
        if let Err(fail) = &result {
            cx.failed(fail);
        }
        result
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Fail::Exit(code)) => ExitCode::from(code as u8),
        Err(Fail::Failed { .. }) => ExitCode::FAILURE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connector::read::{READS, SOURCED};

    #[test]
    fn an_operation_is_the_same_wherever_it_is_named() {
        for op in all() {
            let found = find(op.area.name, op.operation.name).unwrap();
            assert_eq!(found, op);
        }
        assert_eq!(upgrade::RUN, find("upgrade", "run").unwrap());
        assert_eq!(mirrors::RANK, find("mirrors", "rank").unwrap());
        assert_ne!(mirrors::RANK, mirrors::SAVE);
        assert_ne!(find("services", "list"), find("mirrors", "list"));
    }

    /// The code of an area up to its tests, without comments.
    fn source(area: &Area) -> String {
        let file = format!("{}/src/ops/{}.rs", env!("CARGO_MANIFEST_DIR"), area.name);
        let text = std::fs::read_to_string(file).unwrap();
        let code = text.split("\n#[cfg(test)]").next().unwrap();
        let lines = code
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"));
        lines.flat_map(|line| [line, "\n"]).collect()
    }

    /// What stands in the code between each `open` and the next `close`.
    fn between<'a>(code: &'a str, open: &str, close: char) -> Vec<&'a str> {
        let rest = code.split(open).skip(1);
        rest.map(|rest| rest.split(close).next().unwrap()).collect()
    }

    /// The names given, and round by round the functions that call one of them.
    fn calling<'a>(code: &'a str, names: &[&'a str]) -> Vec<&'a str> {
        let functions = || {
            // A table of functions counts as one that calls them.
            let starts = code
                .split("\nfn ")
                .flat_map(|part| part.split("\nconst "))
                .skip(1);
            starts.map(|text| {
                let text = text.strip_prefix("fn ").unwrap_or(text);
                let name = text.split(['(', '<', ':']).next().unwrap();
                (name, text.split("\n}\n").next().unwrap())
            })
        };
        let calls = |body: &str, name: &str| {
            let own = |c: char| c == '_' || c.is_alphanumeric();
            let other = |c: char| own(c) || c == '.' || c == '"';
            let mut named = body.match_indices(name);
            named.any(|(at, _)| {
                let apart =
                    name.starts_with('.') || name.ends_with('"') || !body[..at].ends_with(other);
                apart && !body[at + name.len()..].starts_with(own)
            })
        };
        let mut calling = names.to_vec();
        loop {
            let known = calling.len();
            for (name, body) in functions() {
                let body = &body[name.len()..];
                if !calling.contains(&name) && calling.iter().any(|called| calls(body, called)) {
                    calling.push(name);
                }
            }
            if calling.len() == known {
                return calling;
            }
        }
    }

    /// The function an operation is declared with.
    fn function<'a>(code: &'a str, operation: &Operation) -> &'a str {
        let entries = between(code, "Operation::new(", ')');
        let quoted = format!("\"{}\"", operation.name);
        let entry = entries
            .iter()
            .find(|entry| entry.trim().starts_with(&quoted));
        let function = entry.unwrap().trim_end_matches([',', ' ', '\n']);
        function.rsplit([',', ' ', '\n']).next().unwrap()
    }

    #[test]
    fn an_area_ends_with_the_codes_it_declares_and_names_the_steps_it_declares() {
        for area in AREAS {
            let code = source(area);
            let number = |word: &str| {
                let named = || between(&code, &format!("const {word}: i32 = "), ';')[0];
                word.parse()
                    .unwrap_or_else(|_| named().parse::<i32>().unwrap())
            };
            let mut used: Vec<i32> = between(&code, "exit(", ')')
                .into_iter()
                .map(number)
                .collect();
            used.sort();
            used.dedup();
            let declared = area
                .errors
                .iter()
                .chain(area.declined)
                .map(|(code, _)| *code);
            let mut declared: Vec<i32> = declared.collect();
            declared.sort();
            declared.dedup();
            assert_eq!(used, declared, "{}", area.name);
            // A process ends with one byte, and below 10 a code means the same everywhere.
            let fits = |code: &i32| (10..=255).contains(code);
            assert!(declared.iter().all(fits), "{} {declared:?}", area.name);

            let mut used = between(&code, ".step(\"", '"');
            used.sort();
            used.dedup();
            let steps = area.ops.iter().flat_map(|operation| operation.steps);
            let mut declared: Vec<&str> = steps.map(|(key, ..)| *key).collect();
            declared.sort();
            declared.dedup();
            assert_eq!(used, declared, "{}", area.name);
        }
    }

    #[test]
    fn an_operation_that_asks_for_the_password_calls_sudo() {
        for area in AREAS {
            let code = source(area);
            let code = code.replace("cmd(\n", "cmd(");
            let asking = [".sudo", "cmd(\"sudo\"", "cx.install", "cx.remove"];
            let asking = calling(&code, &asking);
            for operation in area.ops {
                let function = function(&code, operation);
                assert_eq!(
                    operation.sudo,
                    asking.contains(&function),
                    "{} {}",
                    area.name,
                    operation.name
                );
            }
        }
    }

    /// The connector tells the helper and Flatpak to `SOURCED` alone. The answer of another
    /// reading would silently lack them.
    #[test]
    fn a_reading_that_takes_the_helper_or_flatpak_is_given_them_by_the_connector() {
        for area in AREAS {
            let code = source(area);
            let taking = calling(&code, &[".given.aur", ".given.flatpak", "aur::sync"]);
            let reads = |op: &Op| READS.iter().any(|(read, _)| read == op);
            for op in all().filter(|op| op.area.name == area.name).filter(reads) {
                let takes = taking.contains(&function(&code, op.operation));
                assert_eq!(SOURCED.contains(&op), takes, "{op}");
            }
        }
    }

    #[test]
    fn needs_name_only_optional_packages() {
        for op in all() {
            for package in op.operation.needs {
                assert!(
                    crate::ops::features::package(package).is_some(),
                    "{op} needs {package}, which features does not declare"
                );
            }
        }
    }
}
