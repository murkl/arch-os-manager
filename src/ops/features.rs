//! The optional packages: what each adds and needs, whether it works, and installing or removing
//! one.

use std::ffi::OsStr;
use std::path::Path;

use super::exec::{OrFail, Scratch, arch_update_dir, arg, read, tell, which};
use super::{Area, Cx, Hint, Operation, Result, aur, exit};

pub static AREA: Area = Area {
    errors: &[
        (10, "AUR unreachable"),
        (11, "System not up to date\nUpdate first.\n"),
    ],
    hints: &[Hint {
        patterns: &["The requested URL returned error: 404"],
        text: "Package no longer on the server",
        page: Some("upgrade"),
    }],
    ..Area::new(
        "features",
        &[
            Operation::new("probe", "Checking the optional packages", probe),
            Operation {
                sudo: true,
                ..Operation::new("install", "Installing", install)
            },
            Operation {
                sudo: true,
                ..Operation::new("remove", "Removing", remove)
            },
        ],
    )
};

/// What a package may need of the system.
pub struct Fact {
    pub name: &'static str,
    /// Why a package is not offered without it.
    pub why: &'static str,
    /// Tells whether it holds.
    holds: fn() -> bool,
}

pub static FACTS: &[Fact] = &[
    Fact {
        name: "desktop",
        why: "needs a desktop",
        holds: || sessions("wayland-sessions") || sessions("xsessions"),
    },
    Fact {
        name: "gnome",
        why: "needs GNOME",
        holds: || which("gnome-shell").is_some(),
    },
    // The window speaks Wayland only.
    Fact {
        name: "wayland",
        why: "needs a Wayland session",
        holds: || sessions("wayland-sessions"),
    },
];

/// Whether a session of the kind is installed.
fn sessions(kind: &str) -> bool {
    let entries = std::fs::read_dir(format!("/usr/share/{kind}"));
    let mut names = entries.into_iter().flatten().flatten();
    names.any(|entry| {
        let name = entry.file_name();
        let name = name.as_encoded_bytes();
        name.ends_with(b".desktop") && !name.starts_with(b".")
    })
}

/// How a probe finds its package.
enum Probed {
    Works,
    Missing,
    Broken,
}

/// A package the program works without.
pub struct Optional {
    pub name: &'static str,
    /// What the package adds, for the page that lists them.
    pub adds: &'static str,
    /// The fact it is offered on.
    pub fact: Option<&'static str>,
    /// A GNOME extension: `desktop` sets it up from extensions.gnome.org instead of a package.
    pub extension: bool,
    /// Tells whether it works.
    probe: fn(&Cx) -> Probed,
}

impl Optional {
    const fn new(name: &'static str, adds: &'static str, probe: fn(&Cx) -> Probed) -> Optional {
        Optional {
            name,
            adds,
            fact: None,
            extension: false,
            probe,
        }
    }
}

/// Each optional package under its group, groups and packages by name, as the page lists them.
pub static OPTIONAL: &[(&str, &[Optional])] = &[
    (
        "desktop",
        &[
            Optional {
                fact: Some("gnome"),
                extension: true,
                ..Optional::new(
                    "gnome-arch-update",
                    "Shows pending updates in the top bar.",
                    |_| found(arch_update_dir().is_some()),
                )
            },
            Optional {
                fact: Some("desktop"),
                ..Optional::new(
                    "libnotify",
                    "Shows desktop notifications about new updates.",
                    |cx| answers(cx, &["notify-send", "--version"]),
                )
            },
        ],
    ),
    (
        "diff",
        &[
            // Only looked up: kdiff3 answers --version in a dialog where stderr is no terminal,
            // as in its main.cpp of 1.12.
            Optional {
                fact: Some("desktop"),
                ..Optional::new(
                    "kdiff3",
                    "Merges configuration updates side by side.",
                    |_| installed("kdiff3"),
                )
            },
            // Only looked up, as starting it costs: meld 3.24 loads Python and GTK for
            // --version, over half a second.
            Optional {
                fact: Some("desktop"),
                ..Optional::new("meld", "Merges configuration updates side by side.", |_| {
                    installed("meld")
                })
            },
            Optional::new(
                "vim",
                "Merges configuration updates in the terminal.",
                |cx| answers(cx, &["vim", "--version"]),
            ),
        ],
    ),
    (
        "packages",
        &[
            Optional {
                fact: Some("desktop"),
                ..Optional::new("flatpak", "Updates and cleans up Flatpak apps.", |cx| {
                    answers(cx, &["flatpak", "--version"])
                })
            },
            Optional::new("fwupd", "Updates the firmware of the device.", |cx| {
                answers(cx, &["fwupdmgr", "--version"])
            }),
            Optional::new("paru", "Builds and updates packages from the AUR.", |cx| {
                answers(cx, &["paru", "--version"])
            }),
            Optional::new("reflector", "Ranks the mirrors by speed.", |cx| {
                answers(cx, &["reflector", "--help"])
            }),
            Optional::new("yay", "Builds and updates packages from the AUR.", |cx| {
                answers(cx, &["yay", "--version"])
            }),
        ],
    ),
];

fn found(there: bool) -> Probed {
    if there {
        Probed::Works
    } else {
        Probed::Missing
    }
}

/// A command on the PATH.
fn installed(program: &str) -> Probed {
    found(which(program).is_some())
}

/// A command that answers within ten seconds. One that is there and does not is broken whatever
/// it ends with, as the loader ends with 127 for a missing library.
fn answers(cx: &Cx, command: &[&str]) -> Probed {
    if which(command[0]).is_none() {
        return Probed::Missing;
    }
    let within = ["10"].iter().chain(command);
    let asked = cx.cmd("timeout", within).no_input().mute().quiet();
    if asked.ok() {
        Probed::Works
    } else {
        Probed::Broken
    }
}

/// What a probe is asked for.
enum Asked {
    Fact(&'static Fact),
    Package(&'static Optional),
}

impl Asked {
    /// A package by its name, a fact by its name after `@`.
    fn named(name: &str) -> Option<Asked> {
        let mut packages = OPTIONAL.iter().flat_map(|(_, packages)| packages.iter());
        match name.strip_prefix('@') {
            Some(fact) => FACTS.iter().find(|f| f.name == fact).map(Asked::Fact),
            None => packages.find(|p| p.name == name).map(Asked::Package),
        }
    }

    /// Its line, with the version where a package works. pacman names the package that provides
    /// it, as paru-bin for paru.
    fn told(&self, cx: &Cx) -> String {
        let package = match self {
            Asked::Fact(fact) => {
                let state = if (fact.holds)() { "ok" } else { "missing" };
                return format!("@{}\t{state}", fact.name);
            }
            Asked::Package(package) => package,
        };
        let name = package.name;
        match (package.probe)(cx) {
            Probed::Works => {
                let (version, known) = cx.cmd("pacman", ["-Q", "--", name]).quiet().said();
                let version = if known.is_ok() { &*version } else { "" };
                let version = version
                    .split_once(' ')
                    .map_or(version, |(_, version)| version);
                format!("{name}\tok\t{version}")
            }
            Probed::Missing => format!("{name}\tmissing"),
            Probed::Broken => format!("{name}\tbroken"),
        }
    }
}

/// Each argument is a package or `@name` for the fact of that name. All are asked at once, as
/// some take a while to answer, and told in the order given.
fn probe(cx: &mut Cx, args: &[String]) -> Result {
    let cx = &*cx;
    // A name that is neither ends here, as it would read as missing.
    let mut asked = Vec::new();
    for name in args {
        let known = Asked::named(name).ok_or("neither a package nor a fact");
        asked.push(known.or_fail(name)?);
    }
    let lines = std::thread::scope(|at_once| {
        let asked: Vec<_> = asked
            .iter()
            .map(|asked| at_once.spawn(|| asked.told(cx)))
            .collect();
        let told = asked.into_iter().map(|asked| asked.join());
        told.collect::<std::thread::Result<Vec<String>>>()
    });
    for line in lines.map_err(|_| "panicked").or_fail("probe")? {
        tell!("{line}");
    }
    Ok(())
}

/// The timer a package comes with, which is started with it and goes with it.
const TIMERS: [(&str, &str); 2] = [
    ("reflector", "reflector.timer"),
    // Without its timer, fwupd knows only the firmware of its last look.
    ("fwupd", "fwupd-refresh.timer"),
];

fn timer(package: &str) -> Option<&'static str> {
    let own = TIMERS.iter().find(|(name, _)| *name == package);
    own.map(|(_, timer)| *timer)
}

/// An optional package, set up as recommended.
fn install(cx: &mut Cx, args: &[String]) -> Result {
    let package = arg(args, 0)?;
    if cx.behind() {
        return exit(11);
    }
    match package {
        "paru" | "yay" => build(cx, package)?,
        _ => cx.sudo("pacman", ["-S", "--needed", "--", package]).run()?,
    }
    if package == "reflector" {
        rank_by_speed(cx)?;
    }
    match timer(package) {
        Some(timer) => cx.sudo("systemctl", ["enable", "--now", timer]).run(),
        None => Ok(()),
    }
}

/// An AUR helper is built here from source, as a -bin build breaks at the next libalpm soname,
/// and its build dependencies go again. Where a review came with it, the commit that was shown
/// is built, with the PKGBUILD as the person edited it.
fn build(cx: &Cx, helper: &str) -> Result {
    cx.sudo("pacman", ["-S", "--needed", "base-devel"]).run()?;
    let (commit, edited) = aur::shown(cx, helper);
    let own;
    let work = match &cx.pinned {
        Some(work) if !commit.is_empty() => work,
        _ => {
            own = Scratch::new()?;
            &own
        }
    };
    let Some(clone) = aur::clone(cx, work, helper, &commit) else {
        return exit(10);
    };
    if let Some(edited) = edited {
        let file = format!("{clone}/PKGBUILD");
        // Taken away first, so a link of that name is replaced, not written through.
        let _ = std::fs::remove_file(&file);
        std::fs::copy(edited, &file).or_fail(&file)?;
    }
    if !Path::new(&clone).is_dir() {
        return Err(clone).or_fail("no folder");
    }
    let build = ["--force", "--syncdeps", "--install", "--rmdeps"];
    let yes = cx.unasked(&["--noconfirm"]);
    cx.cmd("makepkg", build.iter().chain(yes))
        .within(&clone)
        .run()
}

/// reflector's own configuration, which its service reads.
const REFLECTOR: &str = "/etc/xdg/reflector/reflector.conf";

/// reflector's own configuration ranks by age, worldwide. As packaged, it gets lines appended,
/// which have the last word: by speed, within the country zone.tab names for the time zone
/// where Arch has a mirror there. One whose content pacman finds changed stays. pacman ends
/// with 1 on altered files of the package itself.
fn rank_by_speed(cx: &Cx) -> Result {
    let checked = cx.cmd("pacman", ["-Qkk", "reflector"]).merged();
    if altered(&checked.allow(&[1]).out()?) {
        tell!("kept\t{REFLECTOR}");
        return Ok(());
    }
    let zone = std::fs::read_link("/etc/localtime").unwrap_or_default();
    let zone = zone.to_string_lossy();
    let zone = zone
        .split_once("zoneinfo/")
        .map_or(&*zone, |(_, zone)| zone);
    let mut country = country(&read("/usr/share/zoneinfo/zone.tab")?, zone);
    if !country.is_empty() {
        let known = cx.cmd("reflector", ["--list-countries"]).quiet();
        let (countries, listed) = known.said();
        if listed.is_err() || !lists(&countries, &country) {
            country.clear();
        }
    }
    let mut lines = String::from("\n# System Manager\n--age 12\n--latest 10\n--sort rate\n");
    if !country.is_empty() {
        lines += &format!("--country {country}\n");
    }
    cx.sudo("tee", ["-a", REFLECTOR]).mute().fed(&lines)
}

/// Whether a report of pacman names the content of reflector's configuration as changed:
/// `backup file: reflector: /etc/xdg/reflector/reflector.conf (Size mismatch)`.
fn altered(report: &str) -> bool {
    let start = format!("backup file: reflector: {REFLECTOR} (");
    let sum = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit();
    report.split('\n').any(|line| {
        let about = line.strip_prefix(&start);
        let what = about.and_then(|about| about.strip_suffix(" mismatch)"));
        let content = |what: &str| {
            let checksum = what.strip_suffix(" checksum");
            what == "Size" || checksum.is_some_and(|kind| kind.chars().all(sum))
        };
        what.is_some_and(content)
    })
}

/// The words of a line between blanks.
fn words(line: &str) -> impl DoubleEndedIterator<Item = &str> {
    line.split([' ', '\t']).filter(|word| !word.is_empty())
}

/// The code of the country zone.tab names for a time zone, empty for none:
/// `DE  +5230+01322  Europe/Berlin`.
fn country(table: &str, zone: &str) -> String {
    let rows = table.split('\n').filter(|row| !row.starts_with('#'));
    let within = rows.filter(|row| words(row).nth(2).unwrap_or_default() == zone);
    let codes: Vec<&str> = within.filter_map(|row| words(row).next()).collect();
    codes.join("\n")
}

/// Whether reflector's list of countries has one by its code, the word before the last:
/// `Germany                    DE   123`.
fn lists(countries: &str, code: &str) -> bool {
    let mut codes = countries.split('\n').map(|row| words(row).nth_back(1));
    codes.any(|listed| listed == Some(code))
}

/// What a package started goes with it. An AUR helper may be its -bin or -git package, so the
/// owner of its command decides. Any other is the package pacman finds for the name, as
/// neovim-symlinks provides vim.
fn remove(cx: &mut Cx, args: &[String]) -> Result {
    let package = arg(args, 0)?;
    let found;
    let package = match (package, timer(package)) {
        ("paru" | "yay", _) => {
            let command = which(package).unwrap_or_default();
            let owner = [OsStr::new("-Qqo"), OsStr::new("--"), command.as_os_str()];
            found = cx.cmd("pacman", owner).out()?;
            &found
        }
        (_, Some(timer)) => {
            cx.sudo("systemctl", ["disable", "--now", timer]).run()?;
            package
        }
        _ => {
            found = cx.cmd("pacman", ["-Qq", "--", package]).out()?;
            &found
        }
    };
    cx.sudo("pacman", ["-Rns", "--", package]).run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_optional_packages_and_facts_are_those_of_the_yaml() {
        let (_, yaml) = crate::embedded::SCRIPTS
            .iter()
            .find(|(file, _)| *file == "features.yaml")
            .unwrap();
        let yaml = crate::script::parse_meta(yaml).unwrap();
        let facts: Vec<_> = FACTS.iter().map(|fact| (fact.name, fact.why)).collect();
        let wanted: Vec<_> = yaml.facts.iter().map(|(k, v)| (&**k, &**v)).collect();
        assert_eq!(facts, wanted);
        let groups: Vec<&str> = OPTIONAL.iter().map(|(group, _)| *group).collect();
        assert_eq!(groups, yaml.optional.keys().collect::<Vec<_>>());
        for (group, packages) in OPTIONAL {
            let own = |p: &Optional| (p.name, p.adds, p.fact, p.extension);
            let own: Vec<_> = packages.iter().map(own).collect();
            let wanted = yaml.optional[*group].iter();
            let wanted: Vec<_> = wanted
                .map(|(name, p)| (&**name, &*p.adds, p.fact.as_deref(), p.extension))
                .collect();
            assert_eq!(own, wanted, "{group}");
        }
    }

    #[test]
    fn a_configuration_stays_where_its_content_changed() {
        let report = |about: &str| format!("x\nbackup file: reflector: {REFLECTOR} ({about})\ny");
        for about in [
            "Size mismatch",
            "SHA256 checksum mismatch",
            "MD5 checksum mismatch",
        ] {
            assert!(altered(&report(about)), "{about}");
        }
        for about in [
            "Modification time mismatch",
            "Permissions mismatch",
            "sha256 checksum mismatch",
            "Size mismatch) (Size mismatch",
        ] {
            assert!(!altered(&report(about)), "{about}");
        }
        let other = "backup file: reflector: /etc/xdg/reflector/reflector_conf (Size mismatch)";
        assert!(!altered(other));
        let warned = format!("warning: backup file: reflector: {REFLECTOR} (Size mismatch)");
        assert!(!altered(&warned));
    }

    #[test]
    fn the_country_of_a_time_zone_counts_where_reflector_lists_it() {
        let table = "# code\tcoordinates\tTZ\nDE\t+5230+01322\tEurope/Berlin\tmost of Germany\n\
            DE\t+4742+00841\tEurope/Busingen\tBusingen\nAQ\t-7824+10654\tAntarctica/Vostok\n";
        assert_eq!(country(table, "Europe/Berlin"), "DE");
        assert_eq!(country(table, "Antarctica/Vostok"), "AQ");
        assert_eq!(country(table, "Europe"), "");
        assert_eq!(country(table, "TZ"), "");
        assert_eq!(country(table, ""), "");
        let countries = "Country      Code Count\n------- ---- -----\nGermany        DE   123\n\
            United States  US    90";
        assert!(lists(countries, "DE"));
        assert!(lists(countries, "US"));
        assert!(!lists(countries, "AQ"));
        assert!(!lists(countries, "123"));
        assert!(!lists(countries, "Germany"));
    }
}
