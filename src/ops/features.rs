//! The optional packages: what each adds and needs, whether it works, and installing or removing
//! one.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;

use serde::{Deserialize, Serialize};

use super::desktop::arch_update_dir;
use super::exec::{OrFail, Scratch, arg, read, say, unknown, which};
use super::pacnew::diff_tool_names;
use super::{
    Area, Cx, GONE, OUTDATED, Op, Operation, Query, Result, UNREACHABLE, UNREVIEWED, aur, exit,
};

pub static AREA: Area = Area {
    errors: &[(10, UNREACHABLE), (11, OUTDATED), (12, UNREVIEWED)],
    hints: &[GONE],
    ..Area::new(
        "features",
        &[
            Operation::new("probe", "Checking the optional packages", probe),
            Operation::new("removal", "Resolving the dependencies", removal),
            Operation {
                sudo: true,
                ..Operation::new("install", "Installing", install)
            },
            Operation {
                sudo: true,
                confirm: Some("Remove the packages?\nRemoves with pacman -Rns.\n"),
                ..Operation::new("remove", "Removing", remove)
            },
        ],
    )
};

pub const PROBE: Query<Features> = AREA.query("probe");
/// Every package a removal of the one named takes.
pub const REMOVAL: Query<Vec<String>> = AREA.query("removal");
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
    /// The fact it is offered on.
    pub fact: Option<&'static str>,
    /// A GNOME extension: `desktop` sets it up from extensions.gnome.org instead of a package.
    pub extension: bool,
    /// The timer it comes with, which is started with it and goes with it.
    timer: Option<&'static str>,
    /// Sets it up after the installation.
    setup: Option<fn(&Cx) -> Result>,
    /// What to know before its installation, for the page that offers it.
    pub note: Option<&'static str>,
    /// Tells whether it works.
    probe: fn(&Cx) -> Probed,
}

impl Optional {
    const fn new(name: &'static str, probe: fn(&Cx) -> Probed) -> Optional {
        Optional {
            name,
            fact: None,
            extension: false,
            timer: None,
            setup: None,
            note: None,
            probe,
        }
    }
}

/// What the program can do once one of the packages works.
pub struct Feature {
    pub name: &'static str,
    /// What it adds, for the page that lists it.
    pub adds: &'static str,
    pub packages: &'static [Optional],
}

const WINDOW: Option<&str> = Some("Opens a window.");
const MAKEPKG: Option<&str> = Some("Built with makepkg. Installs git and base-devel.");

/// The features in groups, all in the order the page lists them.
pub static OPTIONAL: &[&[Feature]] = &[
    &[
        Feature {
            name: "AUR",
            adds: "Builds and updates packages from the AUR.",
            packages: &[
                Optional {
                    note: MAKEPKG,
                    ..Optional::new("paru", |cx| answers(cx, &["paru", "--version"]))
                },
                Optional {
                    note: MAKEPKG,
                    ..Optional::new("yay", |cx| answers(cx, &["yay", "--version"]))
                },
            ],
        },
        Feature {
            name: "Flatpak",
            adds: "Updates and cleans up Flatpak apps.",
            packages: &[Optional {
                fact: Some("desktop"),
                ..Optional::new(FLATPAK, |cx| answers(cx, &[FLATPAK, "--version"]))
            }],
        },
        Feature {
            name: "Firmware",
            adds: "Updates the firmware of the device.",
            packages: &[Optional {
                // Without it, fwupd knows only the firmware of its last look.
                timer: Some("fwupd-refresh.timer"),
                ..Optional::new("fwupd", |cx| answers(cx, &["fwupdmgr", "--version"]))
            }],
        },
        Feature {
            name: "Mirrors",
            adds: "Ranks the mirrors by speed.",
            // Only looked up, as starting it costs: reflector 2023 loads Python for --help,
            // up to half a second.
            packages: &[Optional {
                timer: Some("reflector.timer"),
                setup: Some(rank_by_speed),
                note: Some("Runs weekly. Country from the time zone."),
                ..Optional::new("reflector", |_| installed("reflector"))
            }],
        },
        Feature {
            name: "Config updates",
            adds: "Merges configuration updates.",
            packages: &[
                // Only looked up, as starting it costs: meld 3.24 loads Python and GTK for
                // --version, over half a second.
                Optional {
                    fact: Some("desktop"),
                    note: WINDOW,
                    ..Optional::new("meld", |_| installed("meld"))
                },
                // Only looked up: kdiff3 answers --version in a dialog where stderr is no
                // terminal, as in its main.cpp of 1.12.
                Optional {
                    fact: Some("desktop"),
                    note: WINDOW,
                    ..Optional::new("kdiff3", |_| installed("kdiff3"))
                },
                Optional {
                    note: Some("Runs in the terminal."),
                    ..Optional::new("vim", |cx| answers(cx, &["vim", "--version"]))
                },
            ],
        },
    ],
    &[
        Feature {
            name: "Notifications",
            adds: "Shows desktop notifications about new updates, questions and failed runs.",
            packages: &[Optional {
                fact: Some("desktop"),
                ..Optional::new("libnotify", |cx| answers(cx, &["notify-send", "--version"]))
            }],
        },
        Feature {
            name: "GNOME extension",
            adds: "Arch Linux Updates Indicator shows updates in the top bar.",
            packages: &[Optional {
                fact: Some("gnome"),
                extension: true,
                note: Some(
                    "Installed from extensions.gnome.org. GNOME Shell asks for confirmation.",
                ),
                ..Optional::new("gnome-arch-update", |_| found(arch_update_dir().is_some()))
            }],
        },
    ],
];

pub fn features() -> impl Iterator<Item = &'static Feature> {
    OPTIONAL.iter().copied().flatten()
}

pub fn packages() -> impl Iterator<Item = &'static Optional> {
    features().flat_map(|feature| feature.packages)
}

/// What is declared of an optional package.
pub fn package(name: &str) -> Option<&'static Optional> {
    packages().find(|package| package.name == name)
}

/// The feature an optional package belongs to.
pub fn feature(package: &str) -> Option<&'static Feature> {
    features().find(|feature| feature.packages.iter().any(|p| p.name == package))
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
    /// The program DIFFPROG names by its absolute path, with its arguments, none where it is not
    /// there.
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
    pub fn unmet(&self, package: &Optional) -> Option<&'static str> {
        self.lacks(package.fact?)
    }

    pub fn status(&self, package: &str) -> &Status {
        let known = self.list.iter().find(|(p, _)| p == package);
        known.map_or(&Status::Missing, |(_, status)| status)
    }

    pub fn ok(&self, package: &str) -> bool {
        matches!(self.status(package), Status::Ok(_))
    }

    /// Whether a package is installed but did not answer.
    pub fn broken(&self, package: &str) -> bool {
        *self.status(package) == Status::Broken
    }

    /// The packages of a feature that work, one of which is enough for it.
    pub fn working(&self, feature: &Feature) -> Vec<&'static str> {
        let names = feature.packages.iter().map(|package| package.name);
        names.filter(|name| self.ok(name)).collect()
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

    /// The diff tool operations get: the one DIFFPROG names, else the chosen one, else the first
    /// that works.
    pub fn diff_tool(&self, chosen: Option<&str>) -> Option<&str> {
        let works = || diff_tool_names().into_iter().filter(|t| self.ok(t));
        self.named_tool
            .as_deref()
            .or_else(|| works().find(|t| chosen == Some(*t)))
            .or_else(|| works().next())
    }

    /// Whether operations update Flatpak: as chosen where it is there.
    pub fn flatpak(&self, updates: bool) -> bool {
        updates && self.ok(FLATPAK)
    }
}

const FLATPAK: &str = "flatpak";

/// The packages `aur_helper` and `flatpak` read, all a probe asks where only updates count.
pub fn sources() -> impl Iterator<Item = &'static str> {
    aur::helper_names().into_iter().chain([FLATPAK])
}

fn found(there: bool) -> Probed {
    if there {
        Probed::Works
    } else {
        Probed::Missing
    }
}

/// What DIFFPROG names, where it is there. The merge may start in another folder.
fn named_tool(tool: String) -> Option<String> {
    let program = tool.split_whitespace().next()?;
    let file = which(program)?.into_os_string().into_string().ok()?;
    Some(tool.trim_start().replacen(program, &file, 1))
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

/// The version of each package asked for that pacman knows, from what `pacman -Q` prints and
/// says. It prints a line each in the order asked, named by the package that provides it, as
/// `paru-bin 2.0.1-1` for paru, and says `error: package 'yay' was not found` for the others.
fn versions<'a>(asked: &[&'a str], told: &'a str) -> HashMap<&'a str, &'a str> {
    let unknown = |line: &'a str| {
        let name = line.strip_prefix("error: package '")?;
        name.strip_suffix("' was not found")
    };
    let unknown: Vec<&str> = told.split('\n').filter_map(unknown).collect();
    let known = asked.iter().filter(|name| !unknown.contains(name));
    let known: Vec<&str> = known.copied().collect();
    // Whatever else it says holds more than two words.
    let version = |line: &'a str| {
        let (_, version) = line.split_once(' ')?;
        (!version.contains(' ')).then_some(version)
    };
    let versions: Vec<&str> = told.split('\n').filter_map(version).collect();
    // With a line more or less, a package would get the version of another.
    if known.len() != versions.len() {
        return HashMap::new();
    }
    known.into_iter().zip(versions).collect()
}

/// The facts that hold, and the optional packages named, without a name every one. All are
/// asked at once, as some take a while to answer.
fn probe(cx: &mut Cx, names: &[String]) -> Result {
    if let Some(name) = names.iter().find(|name| package(name).is_none()) {
        return unknown(name);
    }
    let named = |name: &str| names.is_empty() || names.iter().any(|named| named == name);
    let cx = &*cx;
    let probed = std::thread::scope(|at_once| {
        let asked: Vec<_> = packages()
            .filter(|package| named(package.name))
            .map(|package| (package.name, at_once.spawn(|| (package.probe)(cx))))
            .collect();
        let told = asked
            .into_iter()
            .map(|(name, asked)| Ok((name, asked.join()?)));
        told.collect::<std::thread::Result<Vec<_>>>()
    });
    let probed = probed.map_err(|_| "panicked").or_fail("probe")?;
    let works = |(_, probed): &&(&str, Probed)| matches!(probed, Probed::Works);
    let works: Vec<&str> = probed.iter().filter(works).map(|(name, _)| *name).collect();
    // One call for all, as pacman takes a moment to start. Without a name it lists every package.
    let told = match works.is_empty() {
        true => String::new(),
        false => {
            let asked = ["-Q", "--"].iter().chain(&works);
            cx.cmd("pacman", asked).merged().said().0
        }
    };
    let versions = versions(&works, &told);
    let status = |(name, probed): (&str, Probed)| {
        let status = match probed {
            Probed::Works => Status::Ok(versions.get(name).copied().unwrap_or_default().into()),
            Probed::Missing => Status::Missing,
            Probed::Broken => Status::Broken,
        };
        (name.to_string(), status)
    };
    let holding = FACTS.iter().filter(|fact| (fact.holds)());
    PROBE.tell(&Features {
        list: probed.into_iter().map(status).collect(),
        facts: holding.map(|fact| fact.name.to_string()).collect(),
        named_tool: std::env::var("DIFFPROG").ok().and_then(named_tool),
    })
}

/// An optional package, set up as recommended.
fn install(cx: &mut Cx, args: &[String]) -> Result {
    let package = arg(args, 0)?;
    if cx.behind() {
        return exit(11);
    }
    let known = self::package(package);
    if aur::helper_names().contains(&package) {
        // makepkg runs here itself and takes any package.
        if !cx.given.unreviewed && aur::shown(cx, package).0.is_empty() {
            return exit(12);
        }
        build(cx, package)?;
    } else {
        cx.install([package])?;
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

/// The package installed for the name: the owner of the command for an AUR helper, which may be
/// its -bin or -git package, and what pacman finds for any other, as neovim-symlinks provides vim.
fn provider(cx: &Cx, package: &str) -> Result<String> {
    if aur::helper_names().contains(&package) {
        let command = which(package).unwrap_or_default();
        let owner = [OsStr::new("-Qqo"), OsStr::new("--"), command.as_os_str()];
        return cx.cmd("pacman", owner).out();
    }
    cx.cmd("pacman", ["-Qq", "--", package]).out()
}

fn removal(cx: &mut Cx, args: &[String]) -> Result {
    let package = provider(cx, arg(args, 0)?)?;
    REMOVAL.tell(&cx.removal([&*package])?)
}

/// What a package started goes with it.
fn remove(cx: &mut Cx, args: &[String]) -> Result {
    let package = arg(args, 0)?;
    let package = match self::package(package).and_then(|known| known.timer) {
        Some(timer) => {
            cx.sudo("systemctl", ["disable", "--now", timer]).run()?;
            package.to_string()
        }
        None => provider(cx, package)?,
    };
    cx.remove(&[], [&*package])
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
        // DIFFPROG goes before the settings.
        let named = Features {
            named_tool: Some("dplex".into()),
            ..all
        };
        assert_eq!(named.diff_tool(Some("vim")), Some("dplex"));
    }

    #[test]
    fn a_version_goes_to_the_package_asked_for_whatever_provides_it() {
        // pacman 7.1 with both streams on one pipe.
        let asked = ["kdiff3", "meld", "vim", "flatpak", "reflector", "yay"];
        let told = "error: package 'meld' was not found\n\
            error: package 'reflector' was not found\n\
            kdiff3 1-1\n\
            gvim 2-1\n\
            flatpak 1:3-1\n\
            yay-bin 4-1";
        let known = [
            ("kdiff3", "1-1"),
            ("vim", "2-1"),
            ("flatpak", "1:3-1"),
            ("yay", "4-1"),
        ];
        let known = HashMap::from(known);
        assert_eq!(versions(&asked, told), known);
        let warned = format!("warning: database file for 'core' does not exist\n{told}");
        assert_eq!(versions(&asked, &warned), known);
        let cut = told.rsplit_once('\n').unwrap().0;
        for unclear in [cut, &format!("error: unknown\n{told}"), ""] {
            assert_eq!(versions(&asked, unclear), HashMap::new(), "{unclear}");
        }
        assert_eq!(versions(&[], ""), HashMap::new());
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
            .filter(|package| !package.extension)
            .map(|package| package.name)
            .collect();
        probed.sort();
        assert_eq!(offered, probed);
        assert!(pkgbuild.contains(&format!("url='{}'", env!("CARGO_PKG_REPOSITORY"))));
    }

    #[test]
    fn the_tools_the_settings_offer_are_the_packages_of_their_feature() {
        for tools in [&aur::helper_names()[..], &diff_tool_names()] {
            let feature = feature(tools[0]).unwrap();
            let names: Vec<&str> = feature.packages.iter().map(|p| p.name).collect();
            assert_eq!(names, tools);
        }
    }

    #[test]
    fn every_fact_a_package_is_offered_on_is_declared() {
        for package in packages() {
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
