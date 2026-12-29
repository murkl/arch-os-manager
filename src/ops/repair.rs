//! Repairs of the package management: a stale lock, the keyring, and files a package lost.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use super::exec::{OrFail, say, tell};
use super::{Area, Cx, GONE, OUTDATED, Op, Operation, Reading, Result, exit};

pub static AREA: Area = Area {
    errors: &[
        (10, "Package manager running\nWait until it finishes.\n"),
        (
            11,
            "Unexpected keyring location\nGPGDir in pacman.conf does not end in gnupg.\n",
        ),
        (12, "Files not checked"),
        (13, OUTDATED),
        (
            14,
            "Packages not in the repositories\nReinstall them by hand.\n",
        ),
    ],
    hints: &[GONE],
    ..Area::new(
        "repair",
        &[
            Operation {
                sudo: true,
                steps: &[
                    ("lock", "Removing the stale lock", 0),
                    ("broken", "Reinstalling the broken package", 1),
                    ("keyring", "Updating the keyring", 1),
                    ("upgrade", "Updating the system", 8),
                ],
                ..Operation::new("run", "Repairing the package management", run)
            },
            Operation {
                sudo: true,
                confirm: Some("Recreate the keyring?\nKeys imported by hand are lost.\n"),
                // The check for updates verifies the lists of a repository that signs them.
                changes: &[Reading::Updates, Reading::Journal],
                ..Operation::new("keyring", "Recreating the keyring", keyring)
            },
            Operation {
                sudo: true,
                steps: &[("check", "Checking the files", 1)],
                changes: &[Reading::Journal],
                ..Operation::new("files", "Checking the files of every package", files)
            },
            Operation {
                sudo: true,
                confirm: Some("Reinstall the packages?\nChanges to their files are lost.\n"),
                ..Operation::new("reinstall", "Reinstalling the altered packages", reinstall)
            },
        ],
    )
};

pub const RUN: Op = AREA.op("run");
pub const KEYRING: Op = AREA.op("keyring");
pub const FILES: Op = AREA.op("files");
pub const REINSTALL: Op = AREA.op("reinstall");

fn run(cx: &mut Cx, _: &[String]) -> Result {
    // libalpm holds its lock open while it works, whichever front end runs it, so only a lock
    // nobody holds is a leftover. find ends with 1 when a process went away during the walk,
    // and what it printed still holds. A process names what it holds by its resolved path, so
    // the lock is looked for under that one.
    let db = format!("{}/", cx.configured_one("DBPath")?);
    let lock = std::fs::canonicalize(&db).or_fail(&db)?.join("db.lck");
    let lock = lock.canonicalize().unwrap_or(lock);
    if lock.exists() {
        let lock = lock.to_string_lossy();
        let held = ["-maxdepth", "1", "-lname", &lock, "-print", "-quit"];
        let processes = open_files();
        let args = processes.iter().map(String::as_str).chain(held);
        let (holder, looked) = cx.sudo("find", args).quiet().allow(&[1]).said();
        if !holder.is_empty() {
            return exit(10);
        }
        looked?;
        cx.step("lock");
        cx.sudo("rm", ["-f", "--", &lock]).run()?;
    }

    // What a stopped update left. Some of it may come from elsewhere, as from the AUR.
    let left = super::system::unfinished(cx).unwrap_or_default();
    let repo = match left.packages.is_empty() {
        true => String::new(),
        false => cx.cmd("pacman", ["-Qqn"]).out()?,
    };
    let native = |name: &&String| repo.lines().any(|known| known == *name);
    let (packages, foreign): (Vec<&String>, Vec<&String>) = left.packages.iter().partition(native);
    if !left.broken.is_empty() {
        cx.step("broken");
        // pacman refuses a package without them.
        let files = ["desc", "files"];
        let files = files.map(|file| left.broken.values().map(move |folder| folder.join(file)));
        cx.sudo("touch", files.into_iter().flatten()).run()?;
        // Its files are there but belong to nobody. In the version of the stopped update, as
        // the package lists are still those.
        let broken = left.broken.keys().filter(native).map(String::as_str);
        let broken: Vec<&str> = broken.collect();
        if !broken.is_empty() {
            let again = ["-S", "--overwrite", "*", "--"].into_iter();
            cx.sudo("pacman", again.chain(broken)).run()?;
        }
    }

    // The keyring first, so the packages of the upgrade are checked against its keys.
    cx.step("keyring");
    cx.sudo("pacman", ["-Sy", "--needed", "archlinux-keyring"])
        .run()?;
    cx.step("upgrade");
    let packages = packages.into_iter().map(String::as_str);
    cx.sudo("pacman", ["-Su"].into_iter().chain(packages))
        .run()?;
    if foreign.is_empty() {
        return Ok(());
    }
    for name in foreign {
        tell!("{name}");
    }
    exit(14)
}

/// Where each process there is names the files it holds open.
fn open_files() -> Vec<String> {
    let entries = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    let mut found: Vec<String> = entries
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with(|c: char| c.is_ascii_digit()))
        .map(|process| format!("/proc/{process}/fd"))
        .collect();
    found.sort();
    found
}

/// The keyring anew from the keyring packages, built beside the old one, which stays until the
/// new one is complete. The daemons gpg started for it end before it moves, else one answers
/// for it from the old place.
fn keyring(cx: &mut Cx, _: &[String]) -> Result {
    let gpg = cx.configured_one("GPGDir")?;
    if !gpg.ends_with("/gnupg") {
        return exit(11);
    }
    let (new, old) = (format!("{gpg}.new"), format!("{gpg}.old"));
    cx.sudo("rm", ["-rf", "--", &new, &old]).run()?;
    cx.sudo("pacman-key", ["--gpgdir", &new, "--init"]).run()?;
    cx.sudo("pacman-key", ["--gpgdir", &new, "--populate"])
        .run()?;
    cx.sudo("gpgconf", ["--homedir", &new, "--kill", "all"])
        .run()?;
    if Path::new(&gpg).exists() {
        cx.sudo("mv", ["--", &gpg, &old]).run()?;
    }
    cx.sudo("mv", ["--", &new, &gpg]).run()?;
    cx.sudo("rm", ["-rf", "--", &old]).run()
}

/// Finds each package whose files lost content, type or existence as pacman -Qkk checks them,
/// but not edited backup files, nor owner, mode or time, which a filesystem such as the vfat of
/// /boot keeps its own way. A native package is found for a reinstall, an AUR package only
/// named.
fn files(cx: &mut Cx, _: &[String]) -> Result {
    cx.step("check");
    let (report, _) = cx.sudo("pacman", ["-Qkk"]).merged().said();
    if !report.split('\n').any(counts) {
        say!("{report}");
        return exit(12);
    }
    for warning in report.split('\n').filter(|l| l.starts_with("warning:")) {
        tell!("{warning}");
    }
    let altered: BTreeSet<&str> = report.split('\n').filter_map(altered).collect();
    if altered.is_empty() {
        return Ok(());
    }
    let repo = cx.cmd("pacman", ["-Qqn"]).out()?;
    let repo: HashSet<&str> = repo.split('\n').collect();
    let (native, foreign): (Vec<&str>, Vec<&str>) =
        altered.into_iter().partition(|name| repo.contains(name));
    let foreign = foreign.join(" ");
    if !foreign.is_empty() {
        tell!("foreign, not reinstalled: {foreign}");
    }
    for name in native {
        cx.found(name);
    }
    Ok(())
}

/// Whether a line counts the files of a package, by which pacman got to checking them:
/// `pacman: 482 total files, 0 altered files`.
fn counts(line: &str) -> bool {
    line.match_indices(": ").any(|(at, colon)| {
        let digit = |c: char| c.is_ascii_digit();
        let rest = line[at + colon.len()..].trim_start_matches(digit);
        let Some(rest) = rest.strip_prefix(" total file") else {
            return false;
        };
        rest.strip_prefix('s').unwrap_or(rest).starts_with(", ")
    })
}

/// The package a warning names for content, type or existence:
/// `warning: pacman: /usr/bin/pacman (Size mismatch)`.
fn altered(line: &str) -> Option<&str> {
    let (name, about) = line.strip_prefix("warning: ")?.split_once(':')?;
    let about = about.strip_prefix(' ')?;
    if about.ends_with(" (No such file or directory)") {
        return Some(name);
    }
    let (_, what) = about.strip_suffix(" mismatch)")?.rsplit_once(" (")?;
    let sum = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit();
    let content = ["File type", "Size", "Symlink path"].contains(&what)
        || what
            .strip_suffix(" checksum")
            .is_some_and(|kind| kind.chars().all(sum));
    content.then_some(name)
}

/// The packages given, in the version installed, which the package lists hold only while they
/// are not newer than the system.
fn reinstall(cx: &mut Cx, args: &[String]) -> Result {
    if cx.behind() {
        return exit(13);
    }
    let packages = args.iter().map(String::as_str);
    cx.sudo("pacman", ["-S", "--"].into_iter().chain(packages))
        .run()
}

#[cfg(test)]
mod tests {
    use super::{altered, counts};

    #[test]
    fn a_report_counts_files_where_pacman_checked_them() {
        assert!(counts("pacman: 482 total files, 0 altered files"));
        assert!(counts("one: 1 total file, 1 altered file"));
        assert!(!counts("error: could not open the database"));
        assert!(!counts("pacman: 482 total files"));
    }

    #[test]
    fn a_warning_names_a_package_for_content_type_or_existence() {
        let warned = |about: &str| {
            let line = format!("warning: bash: /usr/bin/bash ({about})");
            altered(&line).map(str::to_string)
        };
        for about in [
            "Size mismatch",
            "File type mismatch",
            "Symlink path mismatch",
            "SHA256 checksum mismatch",
            "MD5 checksum mismatch",
            "No such file or directory",
        ] {
            assert_eq!(warned(about).as_deref(), Some("bash"), "{about}");
        }
        for about in [
            "Modification time mismatch",
            "Permissions mismatch",
            "UID mismatch",
            "GID mismatch",
            "Permission denied",
        ] {
            assert_eq!(warned(about), None, "{about}");
        }
        assert_eq!(
            altered("backup file: bash: /etc/bash.bashrc (Size mismatch)"),
            None
        );
        assert_eq!(altered("warning: a (b): c (Size mismatch)"), Some("a (b)"));
    }
}
