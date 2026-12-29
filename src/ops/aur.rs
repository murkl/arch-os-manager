//! What only work on the AUR needs: the files of a package as they are built, the review a build
//! is held to, the helper that builds, and makepkg as that helper runs it after a review.

use std::convert::Infallible;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};

use super::exec::{Cmd, OrFail, PINS, Scratch, say};
use super::{Cx, Result};

/// The name in the folder of a review under which an AUR helper runs this program.
const MAKEPKG: &str = "makepkg";

/// git within a time limit, bound to https, without this user's settings and without a question.
const GIT: [&str; 7] = [
    "--foreground",
    "60",
    "env",
    "GIT_ALLOW_PROTOCOL=https",
    UNSET,
    "GIT_TERMINAL_PROMPT=0",
    "git",
];

/// Leaves this user's git settings out.
const UNSET: &str = "GIT_CONFIG_GLOBAL=/dev/null";

/// The options by which git writes files as it stores them, `empty` the hash of an empty tree:
/// a review and the build after it show and build the same only through the same ones.
fn as_stored(empty: &str) -> [String; 3] {
    let attributes = format!("--attr-source={empty}");
    [
        attributes,
        "-c".into(),
        "core.attributesFile=/dev/null".into(),
    ]
}

/// The files of an AUR package as git stores them, at the commit given, else the last, in the
/// folder of `work` it returns, None where git did not get them. Neither its .gitattributes nor
/// this user's git config hides or changes one, as they would in cgit's archive or a plain
/// clone. The AUR serves a commit under the address of every package, so one given is taken
/// from the history of this one.
pub fn clone(cx: &Cx, work: &Scratch, base: &str, commit: &str) -> Option<String> {
    if !names(base) {
        return None;
    }
    let dir = work.dir();
    let empty = ["-C", &dir, "hash-object", "-t", "tree", "/dev/null"];
    let (empty, _) = cx.cmd("git", empty).said();
    let (source, folder) = (
        format!("https://aur.archlinux.org/{base}.git"),
        format!("{dir}/{base}"),
    );
    let as_stored = as_stored(&empty);
    let as_stored = as_stored.iter().map(String::as_str);
    let detached = ["-c", "advice.detachedHead=false"];
    let what: &[&str] = match commit {
        "" => &["--depth", "1", "--revision", "HEAD"],
        _ => &["--no-checkout"],
    };
    let git = GIT.into_iter().chain(as_stored.clone()).chain(detached);
    let git = git
        .chain(["clone", "--quiet"])
        .chain(what.iter().copied())
        .chain([&*source, &*folder]);
    let log = work.file(".clone");
    let ran = File::create(&log).and_then(|said| {
        let git = cx.cmd("timeout", git).no_input().logged(&said)?;
        Ok(git.ok())
    });
    match ran {
        Ok(true) if commit.is_empty() => return Some(folder),
        Ok(true) => {
            let git = [UNSET, "git", "-C", &folder].into_iter().chain(as_stored);
            let reset = ["reset", "--quiet", "--hard", commit];
            return cx.cmd("env", git.chain(reset)).ok().then_some(folder);
        }
        Ok(false) => {
            let said = std::fs::read(&log).unwrap_or_default();
            let _ = std::io::stderr().write_all(&said);
        }
        Err(e) => say!("{log}: {e}"),
    }
    None
}

/// What was reviewed of a package, by its base: the commit shown, and the file with the
/// PKGBUILD as the person edited it, else empty.
pub struct Pin<'a> {
    base: &'a str,
    commit: &'a str,
    pkgbuild: &'a str,
}

/// Whether a package or its base may have the name.
pub fn names(base: &str) -> bool {
    let known = |c: char| c.is_ascii_alphanumeric() || "@._+-".contains(c);
    !base.is_empty() && !base.starts_with(['.', '-']) && base.chars().all(known)
}

/// The pins of an operation and the arguments after them, else the code to end with and why.
type Pinned<'a> = std::result::Result<(Vec<Pin<'a>>, &'a [String]), (u8, &'static str)>;

/// What was reviewed comes first, each as `--pin <base> <commit> <PKGBUILD>`.
pub fn pins(mut args: &[String]) -> Pinned<'_> {
    let mut pins = Vec::new();
    while args.first().is_some_and(|arg| arg == "--pin") {
        let [_, base, commit, pkgbuild, rest @ ..] = args else {
            return Err((2, "--pin needs a base, a commit and a file"));
        };
        // The base names a folder, and git would read an option in place of the commit.
        if !names(base) || commit.len() != 40 || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err((2, "--pin needs a base, a commit and a file"));
        }
        pins.push(Pin {
            base,
            commit,
            pkgbuild,
        });
        args = rest;
    }
    Ok((pins, args))
}

/// Lays out what was reviewed for the builds of the operation: this program under the name of
/// makepkg, and a folder per package base with the commit and the PKGBUILD as edited.
pub fn pin(cx: &mut Cx, pins: &[Pin]) -> Result {
    let work = Scratch::new()?;
    let link = work.file(MAKEPKG);
    // This program as it runs, also after an update replaced its file.
    let program = format!("/proc/{}/exe", std::process::id());
    std::os::unix::fs::symlink(program, &link).or_fail(&link)?;
    let dir = cx.pinned.insert(work).file(PINS);
    std::fs::create_dir(&dir).or_fail(&dir)?;
    for (at, pin) in pins.iter().enumerate() {
        // The last pin of a base counts.
        if pins[at + 1..].iter().any(|later| later.base == pin.base) {
            continue;
        }
        let folder = format!("{dir}/{}", pin.base);
        std::fs::create_dir_all(&folder).or_fail(&folder)?;
        let commit = format!("{folder}/commit");
        std::fs::write(&commit, pin.commit).or_fail(&commit)?;
        if pin.pkgbuild.is_empty() {
            continue;
        }
        let edited = format!("{folder}/PKGBUILD");
        std::fs::copy(pin.pkgbuild, &edited).or_fail(pin.pkgbuild)?;
        let readable = std::fs::Permissions::from_mode(0o644);
        std::fs::set_permissions(&edited, readable).or_fail(&edited)?;
    }
    Ok(())
}

/// What was reviewed of a package as `pin` laid it out: the commit shown, else empty, and the
/// file with the PKGBUILD as the person edited it, if so.
pub fn shown(cx: &Cx, base: &str) -> (String, Option<PathBuf>) {
    let Some(pins) = cx.pins() else {
        return Default::default();
    };
    let folder = Path::new(&pins).join(base);
    let commit = std::fs::read_to_string(folder.join("commit")).unwrap_or_default();
    let edited = folder.join("PKGBUILD");
    (commit, edited.exists().then_some(edited))
}

/// Whether the settings want a review and none came with the operation. Then nothing of the AUR
/// is built. The helper refuses each package none came for.
pub fn barred(cx: &Cx) -> bool {
    !cx.given.unreviewed && cx.pinned.is_none()
}

/// Whether the helper came to a package nobody reviewed.
pub fn unreviewed(cx: &Cx) -> bool {
    cx.pins()
        .is_some_and(|pins| Path::new(&pins).join(".unreviewed").exists())
}

/// A program that builds what the AUR has.
pub struct Helper {
    pub name: &'static str,
    /// What spares its own review.
    spared: &'static [&'static str],
    /// What spares its menu of updates to leave out, unless it may ask.
    menu: &'static [&'static str],
    /// What makes it load anew.
    reload: &'static str,
    /// Where it builds, below the cache folder.
    pub builds: &'static str,
}

/// The helpers, the one taken first when none is chosen first.
pub const HELPERS: [Helper; 2] = [
    Helper {
        name: "paru",
        spared: &["--skipreview"],
        menu: &["--noupgrademenu"],
        reload: "--redownload=all",
        builds: "/paru/clone",
    },
    Helper {
        name: "yay",
        spared: &[
            "--answerclean",
            "None",
            "--answerdiff",
            "None",
            "--answeredit",
            "None",
        ],
        menu: &["--answerupgrade", "None"],
        reload: "--redownloadall",
        builds: "/yay",
    },
];

pub fn helper_names() -> [&'static str; HELPERS.len()] {
    HELPERS.map(|helper| helper.name)
}

/// The helper on AUR packages, without its own review, which the interface has shown before. It
/// builds through this program as makepkg and loads anew, as its copy of the same version may
/// be of another commit.
#[track_caller]
pub fn sync<'a, S: AsRef<OsStr>>(cx: &'a Cx, args: impl IntoIterator<Item = S>) -> Result<Cmd<'a>> {
    let known = HELPERS.iter().find(|helper| helper.name == cx.given.aur);
    let flags = |helper: &'static Helper| [helper.spared, cx.unasked(helper.menu)].concat();
    let spared = known.map(flags).unwrap_or_default();
    let mut options: Vec<OsString> = spared.iter().map(OsString::from).collect();
    if let Some(work) = &cx.pinned {
        let unknown = "builds no review";
        let reload = known.ok_or(unknown).or_fail(&cx.given.aur)?.reload;
        options.extend(["--makepkg".into(), work.file(MAKEPKG).into(), reload.into()]);
    }
    options.extend(args.into_iter().map(|arg| arg.as_ref().to_os_string()));
    // paru ends with 130, not by the signal.
    let helper = cx.cmd(&cx.given.aur, options).last();
    Ok(if cx.asks() {
        helper.on_terminal()
    } else {
        helper
    })
}

/// How makepkg ends before the real one takes over: the code to end with.
type Ended<T = ()> = std::result::Result<T, i32>;

/// makepkg as an AUR helper runs it after a review: the helper's copy first goes to the commit
/// that was shown, with the PKGBUILD the person edited. Any other package is refused, also one
/// the helper still has from an earlier build.
pub fn makepkg(args: &[OsString]) -> ExitCode {
    let Err(code) = reviewed(args);
    ExitCode::from(code as u8)
}

fn reviewed(args: &[OsString]) -> Ended<Infallible> {
    let Some(pins) = std::env::var_os("SM_PINS") else {
        say!("SM_PINS: not set");
        return Err(1);
    };
    let name = folder();
    let within = |name: &OsStr| PathBuf::from([&pins, name].join(OsStr::new("/")));
    let pin = within(&name);
    if !pin.exists() {
        mark(&within(OsStr::new(".unreviewed")))?;
        say!("{}: not reviewed", name.display());
        return Err(1);
    }
    if !pin.join("ready").exists() {
        check_out(&pin)?;
        let edited = pin.join("PKGBUILD");
        if edited.exists() {
            let text = std::fs::read(&edited).map_err(|e| failed(edited.display(), e))?;
            // Taken away first, so a link of that name is replaced, not written through.
            let _ = std::fs::remove_file("PKGBUILD");
            std::fs::write("PKGBUILD", text).map_err(|e| failed("PKGBUILD", e))?;
            // The helper installs what the AUR names. What only the edit needs comes here,
            // also where this version is built already.
            let sources = ["--force", "--syncdeps", "--verifysource", "--noconfirm"];
            let mut verify = Command::new("makepkg");
            passed(verify.args(sources).stdout(std::io::stderr()))?;
        }
        mark(&pin.join("ready"))?;
    }
    // A helper installs what it finds under these names unbuilt, whatever commit it is from.
    let lists = args.iter().any(|arg| arg == "--packagelist");
    if lists && !pin.join("listed").exists() {
        remove_listed(args)?;
        mark(&pin.join("listed"))?;
    }
    let refused = Command::new("makepkg").args(args).exec();
    say!("makepkg: {refused}");
    let missing = refused.kind() == std::io::ErrorKind::NotFound;
    Err(if missing { 127 } else { 126 })
}

/// Says why a file could not be written or read. Returns the code to end with.
fn failed(file: impl std::fmt::Display, why: std::io::Error) -> i32 {
    say!("{file}: {why}");
    1
}

/// The name of the folder the helper builds in: as PWD names it where that is this folder, as
/// a shell has it, else as the system names it.
fn folder() -> OsString {
    let here = |dir: &PathBuf| {
        let (Ok(dir), Ok(here)) = (std::fs::metadata(dir), std::fs::metadata(".")) else {
            return false;
        };
        (dir.dev(), dir.ino()) == (here.dev(), here.ino())
    };
    let set = std::env::var_os("PWD").map(PathBuf::from);
    let logical = set.filter(|dir| dir.is_absolute() && here(dir));
    let named = |dir: PathBuf| dir.file_name().map(OsStr::to_os_string);
    let physical = || std::env::current_dir().ok().and_then(named);
    logical
        .and_then(named)
        .or_else(physical)
        .unwrap_or_default()
}

/// Leaves a mark for the next run.
fn mark(file: &Path) -> Ended {
    if file.exists() {
        return Ok(());
    }
    File::create(file)
        .map(drop)
        .map_err(|e| failed(file.display(), e))
}

/// The code a program ended with, 127 where it did not start.
fn code(program: &str, ended: std::io::Result<ExitStatus>) -> i32 {
    match ended {
        Ok(status) => crate::process::code(status),
        Err(e) => {
            say!("{program}: {e}");
            127
        }
    }
}

/// Runs a program, which ends this one with its code where it fails.
fn passed(command: &mut Command) -> Ended {
    let program = command.get_program().to_string_lossy().into_owned();
    match code(&program, command.status()) {
        0 => Ok(()),
        code => Err(code),
    }
}

/// Puts the helper's copy at the commit of the pin, with the files as they were shown.
fn check_out(pin: &Path) -> Ended {
    // Without this user's git settings, as `clone` loads what is shown.
    let git = || {
        let mut git = Command::new("git");
        git.envs(UNSET.split_once('='));
        git
    };
    let commit = std::fs::read_to_string(pin.join("commit")).unwrap_or_default();
    let commit = commit.trim_end_matches('\n');
    passed(git().args(["reset", "--quiet", "--hard", commit]))?;
    // Again without the index, which takes the files for written, and as they were shown: with
    // the attributes of an empty tree, not of any .gitattributes.
    passed(git().args(["read-tree", "--empty"]))?;
    let mut empty = git();
    empty.args(["hash-object", "-t", "tree", "/dev/null"]);
    empty.stdin(Stdio::inherit()).stderr(Stdio::inherit());
    let empty = empty.output().map(|out| out.stdout).unwrap_or_default();
    let empty = String::from_utf8_lossy(&empty);
    let as_shown = as_stored(empty.trim_end_matches('\n'));
    passed(git().args(as_shown).args(["reset", "--quiet", "--hard"]))
}

/// Removes the archives makepkg names for these arguments, each on a line.
fn remove_listed(args: &[OsString]) -> Ended {
    let mut list = Command::new("makepkg");
    let list = list.args(args).stdin(Stdio::inherit());
    let listed = list.stderr(Stdio::inherit()).output();
    let names = listed.as_ref().map_or(&[][..], |out| &out.stdout);
    let names = names.strip_suffix(b"\n").unwrap_or(names);
    let mut kept = false;
    for name in names.split(|byte| *byte == b'\n') {
        let gone = |e: &std::io::Error| {
            use std::io::ErrorKind::{NotADirectory, NotFound};
            matches!(e.kind(), NotFound | NotADirectory)
        };
        let archive = Path::new(OsStr::from_bytes(name));
        if let Err(e) = std::fs::remove_file(archive)
            && !gone(&e)
        {
            say!("{}: {e}", archive.display());
            kept = true;
        }
    }
    match code("makepkg", listed.map(|out| out.status)) {
        _ if kept => Err(1),
        0 => Ok(()),
        code => Err(code),
    }
}
