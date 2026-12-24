//! Updates of the repositories, the AUR and Flatpak: what is pending, the news, and the update.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::thread::ScopedJoinHandle;
use std::time::Duration;

use super::exec::{OrFail, Scratch, arg, held, lock_path, say};
use super::{Area, Cx, Lock, Op, Operation, Query, Result, aur, exit};
use crate::data::news::{self, Item};
use crate::data::updates::{Pending, Source, Update};

pub static AREA: Area = Area {
    // One update at a time, waited for a moment, as a run may just end.
    lock: Lock::Exclusive(Duration::from_secs(3)),
    errors: &[
        (10, "Update check failed\nMirrors unreachable.\n"),
        (11, "AUR update failed\nEverything else is up to date.\n"),
        (12, "Update check timed out\nAn update is still running.\n"),
        (13, "AUR unreachable\nEverything else is up to date.\n"),
        (14, "News not loaded\nShowing the cache.\n"),
        (
            15,
            "Another package build running\nEverything else is up to date.\n",
        ),
        (16, "AUR package not reviewed\nTry again.\n"),
        (17, "Another update running\nWait until it finishes.\n"),
        (18, "AUR updates left out\nEverything else is up to date.\n"),
    ],
    declined: &[(11, "AUR update canceled\nEverything else is up to date.\n")],
    ..Area::new(
        "upgrade",
        &[
            Operation::new("list", "Checking for updates", list),
            Operation::new("aur", "Asking the AUR", aur_pending),
            Operation::new("news", "Loading the Arch Linux news", news),
            Operation::new("idle", "Waiting for the running update", idle),
            Operation {
                sudo: true,
                steps: &[
                    ("repo", "Official packages"),
                    ("aur", "AUR packages"),
                    ("flatpak", "Flatpak apps"),
                ],
                ..Operation::new("run", "Updating the system", run)
            },
        ],
    )
};

pub const LIST: Query<Pending> = AREA.query("list");
pub const AUR: Query<Pending> = AREA.query("aur");
pub const NEWS: Query<Vec<Item>> = AREA.query("news");
pub const IDLE: Op = AREA.op("idle");
pub const RUN: Op = AREA.op("run");

/// The first words of a line, each between `blanks`, then what is left of it without the blanks
/// around it, whatever lies within.
fn words<'a, const N: usize>(line: &'a str, blanks: &[char]) -> ([&'a str; N], &'a str) {
    let mut rest = line.trim_matches(blanks);
    let words = std::array::from_fn(|_| {
        let (word, after) = rest.split_once(blanks).unwrap_or((rest, ""));
        rest = after.trim_start_matches(blanks);
        word
    });
    (words, rest)
}

/// An update of a package, which has neither a title nor a branch.
fn update(source: Source, name: &str, old: &str, new: &str) -> Update {
    Update {
        source,
        name: name.into(),
        old: old.into(),
        new: new.into(),
        title: String::new(),
        branch: String::new(),
    }
}

/// What the AUR would bring, or the AUR as failed where it cannot be asked. The helper ends
/// with 1 both when nothing is pending and when it failed, and only a failure says why. A
/// package pacman ignores stays as it is.
fn aur_list(cx: &Cx) -> Result<Pending> {
    let work = Scratch::new()?;
    let errors = work.file("errors");
    let said = File::create(&errors).or_fail(&errors)?;
    let helper = cx.cmd(cx.aur(), ["-Qua"]).heard(&said).or_fail(&errors)?;
    let (pending, _) = helper.said();
    let said = std::fs::read(&errors).unwrap_or_default();
    let mut list = Pending::default();
    if !said.is_empty() && pending.is_empty() {
        let _ = std::io::stderr().write_all(&said);
        list.failed.push(Source::Aur);
    }
    for line in pending.split('\n') {
        let ([name, old, _, new], rest) = words(line, &[' ', '\t']);
        if !name.is_empty() && !rest.contains("[ignored]") {
            list.updates.push(update(Source::Aur, name, old, new));
        }
    }
    Ok(list)
}

/// What the repositories would bring. checkupdates syncs a copy of the databases, so nothing
/// half-synced is left, and ends with 2 when nothing is pending. Two at once, as the timer and
/// the interface may run, share that copy, so one waits for the other. Mirrors out of reach
/// fail the whole check.
fn repo_list(cx: &Cx) -> Result<Vec<Update>> {
    let set = std::env::var_os("TMPDIR").filter(|dir| !dir.is_empty());
    let user = rustix::process::getuid().as_raw();
    let lock = PathBuf::from(set.unwrap_or("/tmp".into())).join(format!("checkup-db-{user}.lock"));
    let _held = match held(&lock, Duration::from_secs(100)) {
        Ok(Some(held)) => held,
        Ok(None) => return exit(10),
        Err(e) => {
            say!("{}: {e}", lock.display());
            return exit(10);
        }
    };
    let (pending, ended) = cx.cmd("checkupdates", [""; 0]).allow(&[2]).said();
    let listed = |line| {
        let ([name, old, _], new) = words(line, &[' ', '\t']);
        update(Source::Repo, name, old, new)
    };
    match ended {
        Ok(0) => Ok(pending.split('\n').map(listed).collect()),
        Ok(_) => Ok(Vec::new()),
        Err(_) => exit(10),
    }
}

/// What Flatpak would bring. A version is often missing or unchanged, a commit and a name
/// never, and empty fields between tabs collapse, so the version comes last. An app without a
/// name of its own gets the end of its id from Flatpak, as Compat.i386 is i386. An id pending
/// in two branches, as a runtime may be, carries its branch.
fn flatpak_list(cx: &Cx) -> Pending {
    let asked = |columns: &[&str]| cx.cmd("flatpak", columns).out().ok();
    let installed = [
        "list",
        "--columns=application,arch,branch,active,name,version",
    ];
    let updates = [
        "remote-ls",
        "--updates",
        "--columns=application,arch,branch,commit,version",
    ];
    let both = asked(&installed).and_then(|installed| Some((installed, asked(&updates)?)));
    let mut list = Pending::default();
    let Some((installed, apps)) = both else {
        list.failed.push(Source::Flatpak);
        return list;
    };
    let mut known = HashMap::new();
    for line in installed.split('\n') {
        let ([app, arch, branch, commit, title], version) = words(line, &['\t']);
        known.insert([app, arch, branch], (version, commit, title));
    }
    let app_of = |line| words::<1>(line, &['\t']).0[0];
    let pending_in = |app| apps.split('\n').filter(|line| app_of(line) == app).count();
    for line in apps.split('\n') {
        let ([app, arch, branch, commit], version) = words(line, &['\t']);
        if app.is_empty() {
            continue;
        }
        let (old, was, title) = known.get(&[app, arch, branch]).copied().unwrap_or_default();
        let (old, new) = if old.is_empty() || version.is_empty() || old == version {
            (was, commit)
        } else {
            (old, version)
        };
        let branched = format!("{app}//{branch}");
        let name = if pending_in(app) > 1 { &*branched } else { app };
        list.updates.push(Update {
            title: title.into(),
            branch: branch.into(),
            ..update(Source::Flatpak, name, old, new)
        });
    }
    list
}

/// What an update would bring. The AUR or Flatpak, where it cannot be asked, is named as
/// failed, so the others still count. Both are asked beside the repositories and told after
/// them, in this order.
fn list(cx: &mut Cx, _: &[String]) -> Result {
    let cx = &*cx;
    let told = |asked: Option<ScopedJoinHandle<Pending>>| match asked {
        Some(asked) => asked.join().map_err(|_| "panicked").or_fail("list"),
        None => Ok(Pending::default()),
    };
    std::thread::scope(|beside| {
        let from_aur = !cx.aur().is_empty();
        // One that cannot start to ask tells nothing.
        let aur = from_aur.then(|| beside.spawn(|| aur_list(cx).unwrap_or_default()));
        let flatpak = cx.flatpak().then(|| beside.spawn(|| flatpak_list(cx)));
        let repo = repo_list(cx);
        let (aur, flatpak) = (told(aur)?, told(flatpak)?);
        let mut pending = Pending {
            updates: repo?,
            failed: Vec::new(),
        };
        for found in [aur, flatpak] {
            pending.updates.extend(found.updates);
            pending.failed.extend(found.failed);
        }
        LIST.tell(&pending)
    })
}

/// What the AUR would bring, asked anew right before an update.
fn aur_pending(cx: &mut Cx, _: &[String]) -> Result {
    AUR.tell(&aur_list(cx)?)
}

/// The items of the feed. An answer that is no feed, as a captive portal gives, fails.
fn news(cx: &mut Cx, _: &[String]) -> Result {
    let (feed, fetched) = cx.fetch(["https://archlinux.org/feeds/news/"]).said();
    if fetched.is_err() {
        return exit(14);
    }
    NEWS.tell(&news::parse(&feed).or_fail("news feed")?)
}

/// Waits the seconds given at most while an upgrade of this user runs, as the update indicator
/// checks a few seconds after pacman, while Flatpak may still update.
fn idle(_: &mut Cx, args: &[String]) -> Result {
    let Some(lock) = lock_path(AREA.name) else {
        return Ok(());
    };
    let seconds = arg(args, 0)?;
    let wait = seconds.parse().ok();
    let wait = wait.and_then(|seconds| Duration::try_from_secs_f64(seconds).ok());
    let wait = wait.ok_or("no time to wait").or_fail(seconds)?;
    match held(&lock, wait).or_fail(lock.display())? {
        Some(_) => Ok(()),
        None => exit(12),
    }
}

/// What a run ends with where another package is built, which a helper may end with too.
const BUILDING: i32 = 15;

/// Repositories first, then what is built on top of them: after --reviewed the AUR packages
/// given and no other, else all the helper finds, none while another package is built. A
/// failing AUR helper leaves Flatpak still to update. It also fails where nothing is left to do
/// and the AUR is out of reach, so what it left decides the end.
fn run(cx: &mut Cx, args: &[String]) -> Result {
    if cx.taken() {
        return exit(17);
    }
    let (reviewed, names) = match args {
        [first, names @ ..] if first == "--reviewed" => (true, names),
        names => (false, names),
    };
    // Named without a pin, a package is refused like any other that was not shown.
    if reviewed && !names.is_empty() && cx.pinned.is_none() {
        aur::pin(cx, &[])?;
    }
    let cx = &*cx;
    cx.step("repo");
    cx.sudo("pacman", ["-Syu"]).run()?;
    let helper = !cx.aur().is_empty();
    let built = if !helper {
        0
    } else if cx.building()? {
        BUILDING
    } else if !names.is_empty() {
        cx.step("aur");
        let named = names.iter().map(|name| format!("aur/{name}"));
        let sync = ["-S", "--"].map(str::to_string).into_iter().chain(named);
        aur::sync(cx, sync)?.status()
    } else if !reviewed {
        cx.step("aur");
        aur::sync(cx, ["-Sua"])?.status()
    } else {
        0
    };
    if cx.flatpak() {
        cx.step("flatpak");
        let yes = cx.unasked(&["--assumeyes", "--noninteractive"]);
        cx.cmd("flatpak", ["update"].iter().chain(yes)).run()?;
    }
    if built == BUILDING {
        return exit(15);
    }
    if aur::unreviewed(cx) {
        return exit(16);
    }
    if built != 0 {
        // A helper that no longer starts, as after a pacman update until it is rebuilt, ends
        // with its own status, so its error names the cause.
        if !cx.cmd(cx.aur(), ["--version"]).mute().quiet().ok() {
            return exit(built);
        }
        return left(cx, 11);
    }
    if helper && reviewed && names.is_empty() {
        // A review that could not ask the AUR showed nothing either, and the person may leave
        // out what it could not show.
        return left(cx, 18);
    }
    Ok(())
}

/// Ends a run by what the AUR still has pending: nothing is no error, out of reach is its own,
/// anything else the one given.
fn left(cx: &Cx, code: i32) -> Result {
    let pending = aur_list(cx)?;
    if !pending.failed.is_empty() {
        exit(13)
    } else if pending.updates.is_empty() {
        Ok(())
    } else {
        exit(code)
    }
}

#[cfg(test)]
mod tests {
    use super::words;

    #[test]
    fn a_line_is_split_at_blanks_and_keeps_what_is_left_as_it_is() {
        let spaced = &[' ', '\t'];
        assert_eq!(words(" a  1 ->\t2 ", spaced), (["a", "1", "->"], "2"));
        assert_eq!(
            words("a 1 -> 2  [ignored] ", spaced),
            (["a", "1"], "-> 2  [ignored]")
        );
        assert_eq!(words("a", spaced), (["a", "", ""], ""));
        assert_eq!(words("", spaced), ([""], ""));
        let tabbed = &['\t'];
        assert_eq!(words("a b\t\tc\td\te", tabbed), (["a b", "c"], "d\te"));
        assert_eq!(words("\ta\t", tabbed), (["a", ""], ""));
    }
}
