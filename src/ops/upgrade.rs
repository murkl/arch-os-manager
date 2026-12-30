//! Updates of the repositories, the AUR and Flatpak: what is pending, the news, and the update.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::thread::ScopedJoinHandle;
use std::time::Duration;

use super::exec::{OrFail, Scratch, arg, held, lock_path, say, temporary};
use super::{Area, Cx, Lock, Op, Operation, Query, Result, UNREVIEWED, aur, exit};
use crate::data::news::{self, Item};
use crate::data::updates::{Pending, Source, Update};

/// The code of an update that left the AUR to its review, as asked.
pub const LEFT_OUT: i32 = 18;

pub static AREA: Area = Area {
    // One update at a time, waited for a moment, as a run may just end.
    lock: Lock::Exclusive(Duration::from_secs(3)),
    expected: &[LEFT_OUT],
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
        (16, UNREVIEWED),
        (17, "Another update running\nWait until it finishes.\n"),
        (
            LEFT_OUT,
            "AUR updates left out\nEverything else is up to date.\n",
        ),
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
                    ("repo", "Official packages", 17),
                    ("aur", "AUR packages", 2),
                    ("flatpak", "Flatpak apps", 1),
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
/// with 1 both when nothing is pending and when it failed, and only a failure says why.
fn aur_list(cx: &Cx) -> Result<Pending> {
    let work = Scratch::new()?;
    let errors = work.file("errors");
    let said = File::create(&errors).or_fail(&errors)?;
    let helper = cx
        .cmd(&cx.given.aur, ["-Qua"])
        .heard(&said)
        .or_fail(&errors)?;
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

/// What the repositories would bring, by checkupdates, which syncs a copy of the databases, so
/// nothing half-synced is left. The timer and the interface may run at once and share that
/// copy, so one waits for the other.
fn repo_list(cx: &Cx) -> Result<Vec<Update>> {
    let user = rustix::process::getuid().as_raw();
    let lock = temporary().join(format!("checkup-db-{user}.lock"));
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

/// What Flatpak would bring, the version last, as it is often missing and empty fields between
/// tabs collapse. An app without a name of its own gets the end of its id from Flatpak, as
/// Compat.i386 is i386, and an id pending in two branches carries its branch.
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

/// What an update would bring, in this order. The AUR or Flatpak, where it cannot be asked, is
/// named as failed, so the others still count.
fn list(cx: &mut Cx, _: &[String]) -> Result {
    let cx = &*cx;
    let told = |asked: Option<ScopedJoinHandle<Pending>>| match asked {
        Some(asked) => asked.join().map_err(|_| "panicked").or_fail("list"),
        None => Ok(Pending::default()),
    };
    std::thread::scope(|beside| {
        let from_aur = !cx.given.aur.is_empty();
        // One that cannot start to ask tells nothing.
        let aur = from_aur.then(|| beside.spawn(|| aur_list(cx).unwrap_or_default()));
        let flatpak = cx.given.flatpak.then(|| beside.spawn(|| flatpak_list(cx)));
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

/// Before the AUR packages of a review, or alone where it left none.
pub const REVIEWED: &str = "--reviewed";

/// Repositories first, then what is built on top of them: after `REVIEWED` the AUR packages
/// given and no other, else all the helper finds. A failing AUR helper leaves Flatpak still to
/// update, and what it left pending decides the end, as it also fails where nothing is left to
/// do.
fn run(cx: &mut Cx, args: &[String]) -> Result {
    if cx.taken() {
        return exit(17);
    }
    let (reviewed, names) = match args {
        [first, names @ ..] if first == REVIEWED => (true, names),
        names => (false, names),
    };
    // Named without a pin, a package is refused like any other that was not shown.
    if reviewed && !names.is_empty() && cx.pinned.is_none() {
        aur::pin(cx, &[])?;
    }
    let cx = &*cx;
    cx.step("repo");
    cx.sudo("pacman", ["-Syu"]).run()?;
    let helper = !cx.given.aur.is_empty();
    let wanted = helper && !(reviewed && names.is_empty());
    let building = wanted && cx.building()?;
    let barred = wanted && !building && aur::barred(cx);
    let built = if !wanted || building || barred {
        Ok(())
    } else if !names.is_empty() {
        cx.step("aur");
        let named = names.iter().map(|name| format!("aur/{name}"));
        let sync = ["-S", "--"].map(str::to_string).into_iter().chain(named);
        aur::sync(cx, sync)?.run()
    } else {
        cx.step("aur");
        aur::sync(cx, ["-Sua"])?.run()
    };
    if cx.given.flatpak {
        cx.step("flatpak");
        let yes = cx.unasked(&["--assumeyes", "--noninteractive"]);
        cx.cmd("flatpak", ["update"].iter().chain(yes)).run()?;
    }
    if building {
        return exit(15);
    }
    if barred || aur::unreviewed(cx) {
        return exit(16);
    }
    if let Err(fail) = &built {
        // Fails by itself where it no longer starts, as after a pacman update until it is
        // rebuilt.
        cx.cmd(&cx.given.aur, ["--version"]).mute().quiet().run()?;
        if left(cx)? {
            // Flatpak may have come after it.
            cx.step("aur");
            cx.failed(fail);
            return exit(11);
        }
        return Ok(());
    }
    // A review that could not ask the AUR showed nothing either, and the person may leave out
    // what it could not show.
    if helper && reviewed && names.is_empty() && left(cx)? {
        return exit(LEFT_OUT);
    }
    Ok(())
}

/// Whether the AUR still has something pending. Out of reach ends the run.
fn left(cx: &Cx) -> Result<bool> {
    let pending = aur_list(cx)?;
    if !pending.failed.is_empty() {
        return exit(13);
    }
    Ok(!pending.updates.is_empty())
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
