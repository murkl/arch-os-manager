//! The optional packages: what each adds and needs, whether it works, and installing or removing
//! one.

use std::collections::BTreeSet;
use std::ffi::OsStr;

use serde::{Deserialize, Serialize};

use super::desktop::arch_update_dir;
use super::exec::{OrFail, Scratch, arg, read, say, which};
use super::pacnew::diff_tool_names;
use super::{Area, Cx, GONE, OUTDATED, Op, Operation, Query, Result, aur, exit};

pub static AREA: Area = Area {
    errors: &[(10, "AUR unreachable"), (11, OUTDATED)],
    hints: &[GONE],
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

pub const PROBE: Query<Features> = AREA.query("probe");
pub const INSTALL: Op = AREA.op("install");
pub const REMOVE: Op = AREA.op("remove");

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
    /// The timer it comes with, which is started with it and goes with it.
    timer: Option<&'static str>,
    /// Sets it up after the installation.
    setup: Option<fn(&Cx) -> Result>,
    /// What its installation sets up, for the page that offers it.
    pub note: Option<&'static str>,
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
            timer: None,
            setup: None,
            note: None,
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
            Optional {
                // Without it, fwupd knows only the firmware of its last look.
                timer: Some("fwupd-refresh.timer"),
                ..Optional::new("fwupd", "Updates the firmware of the device.", |cx| {
                    answers(cx, &["fwupdmgr", "--version"])
                })
            },
            Optional::new("paru", "Builds and updates packages from the AUR.", |cx| {
                answers(cx, &["paru", "--version"])
            }),
            Optional {
                timer: Some("reflector.timer"),
                setup: Some(rank_by_speed),
                note: Some("Runs weekly. Country from the time zone."),
                ..Optional::new("reflector", "Ranks the mirrors by speed.", |cx| {
                    answers(cx, &["reflector", "--help"])
                })
            },
            Optional::new("yay", "Builds and updates packages from the AUR.", |cx| {
                answers(cx, &["yay", "--version"])
            }),
        ],
    ),
];

/// Every optional package as group, name and what is declared of it, by group and then by name.
pub fn packages() -> impl Iterator<Item = (&'static str, &'static str, &'static Optional)> {
    OPTIONAL.iter().flat_map(|(group, packages)| {
        let named = |package: &'static Optional| (*group, package.name, package);
        packages.iter().map(named)
    })
}

/// The group of an optional package and what is declared of it.
pub fn package(name: &str) -> Option<(&'static str, &'static Optional)> {
    packages()
        .find(|(_, n, _)| *n == name)
        .map(|(group, _, package)| (group, package))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Status {
    /// Working, with the installed version where pacman knows it.
    Ok(String),
    Missing,
    /// Installed, but it did not answer.
    Broken,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Features {
    pub list: Vec<(String, Status)>,
    /// The facts of the system that hold, such as a desktop.
    pub facts: BTreeSet<String>,
    /// The program DIFFTOOL names, a path as an absolute one, none where it is not there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub named_tool: Option<String>,
}

impl Features {
    /// Why something that needs a fact is not offered, untranslated, none while it holds.
    pub fn lacks(&self, fact: &str) -> Option<&'static str> {
        if self.facts.contains(fact) {
            return None;
        }
        let declared = FACTS.iter().find(|declared| declared.name == fact);
        declared.map(|declared| declared.why)
    }

    /// Why a package is not offered, untranslated, none when it is.
    pub fn unmet(&self, package: &str) -> Option<&'static str> {
        let fact = self::package(package)?.1.fact?;
        self.lacks(fact)
    }

    pub fn ok(&self, package: &str) -> bool {
        self.list
            .iter()
            .any(|(p, s)| p == package && matches!(s, Status::Ok(_)))
    }

    /// Whether a package is installed but did not answer.
    pub fn broken(&self, package: &str) -> bool {
        self.list
            .iter()
            .any(|(p, s)| p == package && *s == Status::Broken)
    }

    /// The helper operations get: the chosen one, none where it is not installed, without a
    /// choice the first that works, else the first installed. One that no longer starts, as
    /// after a pacman update until it is rebuilt, counts, so the AUR fails with its error
    /// instead of being left out.
    pub fn aur_helper(&self, chosen: Option<&str>) -> Option<&'static str> {
        let installed = |h: &&str| self.ok(h) || self.broken(h);
        let mut helpers = aur::helper_names().into_iter();
        match chosen {
            Some("none") => None,
            Some(h) => helpers.filter(installed).find(|x| *x == h),
            None => helpers
                .clone()
                .find(|x| self.ok(x))
                .or_else(|| helpers.find(installed)),
        }
    }

    /// The diff tool operations get: the one DIFFTOOL names, else the chosen one, else the first.
    /// A declared one only where it works.
    pub fn diff_tool(&self, chosen: Option<&str>) -> Option<&str> {
        let tools = diff_tool_names();
        let works = || tools.into_iter().filter(|t| self.ok(t));
        self.named_tool
            .as_deref()
            .filter(|t| !tools.contains(t) || self.ok(t))
            .or_else(|| works().find(|t| chosen == Some(*t)))
            .or_else(|| works().next())
    }

    /// Whether operations update Flatpak: as chosen where it is there.
    pub fn flatpak(&self, updates: bool) -> bool {
        updates && self.ok("flatpak")
    }
}

fn found(there: bool) -> Probed {
    if there {
        Probed::Works
    } else {
        Probed::Missing
    }
}

/// What DIFFTOOL names, where it is there. The merge may start in another folder.
fn named_tool(tool: String) -> Option<String> {
    let file = which(&tool)?;
    if tool.contains('/') {
        file.into_os_string().into_string().ok()
    } else {
        Some(tool)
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

    /// Whether a fact holds, and how a package does, with the version where it works. pacman
    /// names the package that provides it, as paru-bin for paru.
    fn status(&self, cx: &Cx) -> Status {
        let package = match self {
            Asked::Fact(fact) if (fact.holds)() => return Status::Ok(String::new()),
            Asked::Fact(_) => return Status::Missing,
            Asked::Package(package) => package,
        };
        match (package.probe)(cx) {
            Probed::Works => {
                let asked = ["-Q", "--", package.name];
                let (version, known) = cx.cmd("pacman", asked).quiet().said();
                let version = if known.is_ok() { &*version } else { "" };
                let version = version
                    .split_once(' ')
                    .map_or(version, |(_, version)| version);
                Status::Ok(version.to_string())
            }
            Probed::Missing => Status::Missing,
            Probed::Broken => Status::Broken,
        }
    }
}

/// Each argument is a package or `@name` for the fact of that name. All are asked at once, as
/// some take a while to answer, and the packages told in the order given.
fn probe(cx: &mut Cx, args: &[String]) -> Result {
    let cx = &*cx;
    // A name that is neither ends here, as it would read as missing.
    let mut asked = Vec::new();
    for name in args {
        let known = Asked::named(name).ok_or("neither a package nor a fact");
        asked.push(known.or_fail(name)?);
    }
    let found = std::thread::scope(|at_once| {
        let asked: Vec<_> = asked
            .iter()
            .map(|asked| at_once.spawn(|| asked.status(cx)))
            .collect();
        let found = asked.into_iter().map(|asked| asked.join());
        found.collect::<std::thread::Result<Vec<Status>>>()
    });
    let mut features = Features {
        named_tool: std::env::var("DIFFTOOL").ok().and_then(named_tool),
        ..Features::default()
    };
    for (asked, status) in asked
        .iter()
        .zip(found.map_err(|_| "panicked").or_fail("probe")?)
    {
        match asked {
            Asked::Package(package) => features.list.push((package.name.to_string(), status)),
            Asked::Fact(fact) if matches!(status, Status::Ok(_)) => {
                features.facts.insert(fact.name.to_string());
            }
            Asked::Fact(_) => {}
        }
    }
    PROBE.tell(&features)
}

/// An optional package, set up as recommended.
fn install(cx: &mut Cx, args: &[String]) -> Result {
    let package = arg(args, 0)?;
    if cx.behind() {
        return exit(11);
    }
    let known = self::package(package).map(|(_, known)| known);
    if aur::helper_names().contains(&package) {
        build(cx, package)?;
    } else {
        cx.sudo("pacman", ["-S", "--needed", "--", package]).run()?;
    }
    if let Some(setup) = known.and_then(|known| known.setup) {
        setup(cx)?;
    }
    match known.and_then(|known| known.timer) {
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
    let build = ["--force", "--syncdeps", "--install", "--rmdeps"];
    let yes = cx.unasked(&["--noconfirm"]);
    cx.cmd("makepkg", build.iter().chain(yes))
        .within(&clone)
        .run()
}

/// reflector's own configuration ranks by age, worldwide: as packaged, it gets lines appended
/// that rank by speed, within the country of the time zone where Arch has a mirror there.
/// pacman ends with 1 on altered files of the package itself, so only what it prints tells a
/// changed configuration.
const REFLECTOR: &str = "/etc/xdg/reflector/reflector.conf";

/// reflector's own configuration ranks by age, worldwide. As packaged, it gets lines appended,
/// which have the last word: by speed, within the country zone.tab names for the time zone
/// where Arch has a mirror there. One whose content pacman finds changed stays. pacman ends
/// with 1 on altered files of the package itself.
fn rank_by_speed(cx: &Cx) -> Result {
    let checked = cx.cmd("pacman", ["-Qkk", "reflector"]).merged();
    if altered(&checked.allow(&[1]).out()?) {
        say!("{REFLECTOR}: changed before, kept as it is");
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

/// What a package started goes with it. The owner of the command decides for an AUR helper,
/// which may be its -bin or -git package, and pacman for any other name, as neovim-symlinks
/// provides vim.
fn remove(cx: &mut Cx, args: &[String]) -> Result {
    let package = arg(args, 0)?;
    let found;
    let timer = self::package(package).and_then(|(_, known)| known.timer);
    let package = match timer {
        _ if aur::helper_names().contains(&package) => {
            let command = which(package).unwrap_or_default();
            let owner = [OsStr::new("-Qqo"), OsStr::new("--"), command.as_os_str()];
            found = cx.cmd("pacman", owner).out()?;
            &found
        }
        Some(timer) => {
            cx.sudo("systemctl", ["disable", "--now", timer]).run()?;
            package
        }
        None => {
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
    fn a_chosen_diff_tool_that_does_not_work_gives_way_to_the_first_that_does() {
        let of = |list: &[(&str, Status)]| Features {
            list: list
                .iter()
                .map(|(n, s)| (n.to_string(), s.clone()))
                .collect(),
            ..Features::default()
        };
        let ok = Status::Ok(String::new());
        let broken = ("meld", Status::Broken);
        let all = of(&[broken.clone(), ("kdiff3", ok.clone()), ("vim", ok)]);
        assert_eq!(all.diff_tool(Some("vim")), Some("vim"));
        assert_eq!(all.diff_tool(None), Some("kdiff3"));
        assert_eq!(all.diff_tool(Some("meld")), Some("kdiff3"));
        assert_eq!(of(&[broken]).diff_tool(Some("meld")), None);
        // DIFFTOOL goes before the settings.
        let named = Features {
            named_tool: Some("dplex".into()),
            ..all
        };
        assert_eq!(named.diff_tool(Some("vim")), Some("dplex"));
        let declared = Features {
            named_tool: Some("vim".into()),
            ..named
        };
        assert_eq!(declared.diff_tool(Some("kdiff3")), Some("vim"));
        let broken = Features {
            named_tool: Some("meld".into()),
            ..declared
        };
        assert_eq!(broken.diff_tool(Some("vim")), Some("vim"));
    }

    #[test]
    fn the_pkgbuild_offers_exactly_the_probed_packages() {
        let pkgbuild = include_str!("../../aur/PKGBUILD");
        let block = pkgbuild
            .split("optdepends=(")
            .nth(1)
            .and_then(|b| b.split(')').next())
            .unwrap();
        let mut offered: Vec<&str> = block
            .lines()
            .filter_map(|l| {
                l.trim()
                    .strip_prefix('\'')
                    .and_then(|l| l.split(':').next())
            })
            .collect();
        offered.sort();
        let mut probed: Vec<&str> = packages()
            .filter(|(_, _, package)| !package.extension)
            .map(|(_, name, _)| name)
            .collect();
        probed.sort();
        assert_eq!(offered, probed);
        assert!(pkgbuild.contains(&format!("url='{}'", env!("CARGO_PKG_REPOSITORY"))));
    }

    #[test]
    fn a_tool_the_settings_offer_is_an_optional_package() {
        let tools = diff_tool_names();
        for name in aur::helper_names().into_iter().chain(tools) {
            assert!(package(name).is_some(), "{name}");
        }
        let group = |of: &str| packages().filter(|(group, ..)| *group == of).count();
        assert_eq!(group("diff"), tools.len());
    }

    #[test]
    fn every_fact_a_package_is_offered_on_is_declared() {
        let packages = OPTIONAL.iter().flat_map(|(_, packages)| packages.iter());
        for package in packages {
            if let Some(fact) = package.fact {
                assert!(
                    FACTS.iter().any(|declared| declared.name == fact),
                    "{} is offered on {fact}, which features does not declare",
                    package.name
                );
            }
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
