//! The mirror list pacman downloads from.

use std::os::unix::fs::MetadataExt;

use super::exec::{OrFail, arg};
use super::{Area, Cx, Op, Operation, Query, Reading, Result, exit};
use crate::data::mirrors::{Mirrors, host};

pub static AREA: Area = Area {
    errors: &[
        (10, "Mirrors not ranked\nNo internet connection.\n"),
        (11, "reflector failed\njournalctl -u reflector\n"),
        (
            12,
            "Mirror list without a server\nThe list stays as it was.\n",
        ),
        (
            13,
            "Mirror list with other settings\nOnly Server and CacheServer are allowed.\n",
        ),
    ],
    ..Area::new(
        "mirrors",
        &[
            Operation::new("list", "Reading the mirror list", list),
            Operation {
                sudo: true,
                needs: &["reflector"],
                // The updates are those of the mirrors, and reflector is a unit that may fail.
                changes: &[
                    Reading::Mirrors,
                    Reading::Updates,
                    Reading::Services,
                    Reading::Journal,
                ],
                ..Operation::new("rank", "Ranking the mirrors", rank)
            },
            Operation::new("read", "Reading the mirror list", read),
            Operation {
                sudo: true,
                changes: &[Reading::Mirrors, Reading::Updates, Reading::Journal],
                ..Operation::new("save", "Saving the mirror list", save)
            },
        ],
    )
};

pub const LIST: Query<Mirrors> = AREA.query("list");
pub const RANK: Op = AREA.op("rank");
pub const READ: Op = AREA.op("read");
pub const SAVE: Op = AREA.op("save");

const MIRRORLIST: &str = "/etc/pacman.d/mirrorlist";

/// The address a line of the list names: `Server = https://…`.
fn server(line: &str) -> Option<&str> {
    let space = |c: char| c.is_ascii_whitespace() || c == '\x0b';
    let rest = line.trim_start_matches(space).strip_prefix("Server")?;
    Some(
        rest.trim_start_matches(space)
            .strip_prefix('=')?
            .trim_start_matches(space),
    )
}

/// Whether a mirror list may hold the line: a server, a comment or nothing. What goes past 4095
/// bytes pacman reads as a line of its own, whatever it says.
fn lists(line: &str) -> bool {
    if line.len() >= 4095 {
        return false;
    }
    let line = line.trim_start();
    let server = |line| server(line).is_some();
    line.is_empty()
        || line.starts_with('#')
        || server(line)
        || line.strip_prefix("Cache").is_some_and(server)
}

fn list(cx: &mut Cx, _: &[String]) -> Result {
    let changed = std::fs::metadata(MIRRORLIST).or_fail(MIRRORLIST)?.mtime();
    let enabled = ["is-enabled", "--quiet", "reflector.timer"];
    let timer = cx.cmd("systemctl", enabled).mute().quiet().ok();
    let text = std::fs::read(MIRRORLIST).or_fail(MIRRORLIST)?;
    let text = String::from_utf8_lossy(&text);
    let servers = text.lines().filter_map(server).map(host).collect();
    LIST.tell(&Mirrors {
        changed,
        timer,
        servers,
    })
}

/// reflector.service reads /etc/xdg/reflector/reflector.conf, as installing reflector here
/// writes it or as the person keeps it. A start that a condition skips, such as being offline,
/// succeeds, so the list tells whether it ran.
fn rank(cx: &mut Cx, _: &[String]) -> Result {
    let written = || {
        std::fs::metadata(MIRRORLIST)
            .ok()
            .map(|m| (m.mtime(), m.mtime_nsec()))
    };
    let before = written();
    let started = cx.sudo("systemctl", ["start", "reflector.service"]).ok();
    ranked(started, written() != before)
}

/// How a ranking ends, by whether the service ran and whether it wrote the list.
fn ranked(started: bool, changed: bool) -> Result {
    if !started {
        return exit(11);
    }
    if !changed {
        return exit(10);
    }
    Ok(())
}

fn read(_: &mut Cx, _: &[String]) -> Result {
    let mut list = std::fs::File::open(MIRRORLIST).or_fail(MIRRORLIST)?;
    std::io::copy(&mut list, &mut std::io::stdout().lock()).or_fail(MIRRORLIST)?;
    Ok(())
}

/// Puts the new list in place with one rename from beside the old one. A list without a server
/// would stop every update, so it is not written. Root gets what was checked, as the file could
/// change after that.
fn save(cx: &mut Cx, args: &[String]) -> Result {
    let new = std::fs::read(arg(args, 0)?).unwrap_or_default();
    let text = String::from_utf8_lossy(&new);
    if !text.lines().any(|line| server(line).is_some()) {
        return exit(12);
    }
    // Any other line is a setting of pacman, such as a program it runs as root.
    if !text.lines().all(lists) {
        return exit(13);
    }
    let beside = format!("{MIRRORLIST}.new");
    let install = ["-m", "644", "-T", "--", "/dev/stdin", &beside];
    cx.sudo("install", install).fed(&new)?;
    cx.sudo("mv", ["-f", "--", &beside, MIRRORLIST]).run()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_server_is_a_line_that_sets_one() {
        assert_eq!(
            super::server("Server = https://a/$repo"),
            Some("https://a/$repo")
        );
        assert_eq!(super::server("\t Server=https://b"), Some("https://b"));
        assert_eq!(super::server("#Server = https://c"), None);
        assert_eq!(super::server("Servers = https://d"), None);
    }

    #[test]
    fn a_ranking_succeeds_only_where_the_service_ran_and_the_list_changed() {
        use crate::ops::Fail;
        assert!(super::ranked(true, true).is_ok());
        assert!(matches!(super::ranked(true, false), Err(Fail::Exit(10))));
        assert!(matches!(super::ranked(false, false), Err(Fail::Exit(11))));
        assert!(matches!(super::ranked(false, true), Err(Fail::Exit(11))));
    }
}
