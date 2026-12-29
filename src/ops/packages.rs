//! Packages of the repositories and the AUR: what is installed, what there is, and what changes.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::Path;

use super::exec::{OrFail, Scratch, arg, pass, tell, unknown};
use super::{
    Area, BUILDING, Cx, GONE, Hint, OUTDATED, Op, Operation, Query, Reading, Result, UNREACHABLE,
    UNREVIEWED, aur, exit,
};
use crate::data::aur::Package;
use crate::data::packages::{Found, Installed, Version, Versions, field, parse_info, parse_search};

/// Where `install` and `change` take a package from, and what else `change` does with one.
pub const REPO: &str = "repo";
pub const AUR: &str = "aur";
pub const OUT: &str = "remove";

/// Why a package is installed, as `reason` sets it.
pub const EXPLICIT: &str = "explicit";
pub const DEPENDENCY: &str = "dependency";

/// What `info` reads: a package of a repository or the installed one.
pub const SYNC: &str = "sync";
pub const LOCAL: &str = "local";

/// The code of a package that is not there.
pub const NOT_FOUND: i32 = 11;

pub static AREA: Area = Area {
    expected: &[NOT_FOUND],
    errors: &[
        (10, UNREACHABLE),
        (NOT_FOUND, "Package not found\nRefresh the package list.\n"),
        (13, OUTDATED),
        (14, BUILDING),
        (15, UNREVIEWED),
    ],
    hints: &[
        Hint {
            patterns: &["is not a UTF-8 text file"],
            text: "Script not readable\nReport it to the maintainer in the AUR.\n",
            page: None,
        },
        Hint {
            patterns: &["Not in the AUR:"],
            text: "Package not found\nRefresh the package list.\n",
            page: None,
        },
        GONE,
    ],
    ..Area::new(
        "packages",
        &[
            Operation::new("installed", "Listing the installed packages", installed),
            Operation::new("search", "Searching the repositories", search),
            Operation::new("aur-search", "Asking the AUR", aur_search),
            Operation::new("aur-info", "Asking the AUR", aur_info),
            Operation::new("info", "Reading the package details", info),
            Operation::new("versions", "Listing the package versions", versions),
            Operation::new("unmet", "Resolving the dependencies", unmet),
            Operation::new("pkgbuild", "Loading the PKGBUILD", pkgbuild),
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
            Operation {
                sudo: true,
                confirm: Some("Install and remove the packages?\nRemoves with pacman -Rns.\n"),
                ..Operation::new("change", "Installing and removing", change)
            },
            Operation {
                sudo: true,
                ..Operation::new("downgrade", "Installing the older version", downgrade)
            },
            Operation {
                sudo: true,
                changes: &[Reading::Installed, Reading::Cleanup],
                ..Operation::new("reason", "Changing the install reason", reason)
            },
        ],
    )
};

pub const INSTALLED: Query<Vec<Installed>> = AREA.query("installed");
pub const SEARCH: Query<Vec<Found>> = AREA.query("search");
pub const AUR_SEARCH: Query<Vec<Package>> = AREA.query("aur-search");
pub const AUR_INFO: Query<Vec<Package>> = AREA.query("aur-info");
/// Each field of the details with its value.
pub const INFO: Query<Vec<(String, String)>> = AREA.query("info");
pub const VERSIONS: Query<Versions> = AREA.query("versions");
pub const UNMET: Query<Vec<String>> = AREA.query("unmet");
/// Every package a removal of those named takes.
pub const REMOVAL: Query<Vec<String>> = AREA.query("removal");
pub const PKGBUILD: Op = AREA.op("pkgbuild");
pub const INSTALL: Op = AREA.op("install");
pub const REMOVE: Op = AREA.op("remove");
pub const CHANGE: Op = AREA.op("change");
pub const DOWNGRADE: Op = AREA.op("downgrade");
pub const REASON: Op = AREA.op("reason");

/// The AUR's own interface, without a helper. https://wiki.archlinux.org/title/Aurweb_RPC_interface
const RPC: &str = "https://aur.archlinux.org/rpc/";

/// Three lists joined: every package with its version, the explicit ones and the foreign ones.
/// pacman ends with 1 when a list is empty. The foreign ones take longest and are asked beside
/// the others.
fn installed(cx: &mut Cx, _: &[String]) -> Result {
    let cx = &*cx;
    std::thread::scope(|beside| {
        let foreign = beside.spawn(|| cx.cmd("pacman", ["-Qqm"]).allow(&[1]).out());
        let all = cx.cmd("pacman", ["-Q"]).out()?;
        let explicit = cx.cmd("pacman", ["-Qqe"]).allow(&[1]).out()?;
        let foreign = foreign.join().map_err(|_| "panicked").or_fail("pacman")??;
        INSTALLED.tell(&Installed::list(&all, &explicit, &foreign))
    })
}

/// A regular expression, escaped by the caller. pacman ends with 1 when nothing matches.
fn search(cx: &mut Cx, args: &[String]) -> Result {
    let found = ["-Ss", "--", arg(args, 0)?];
    SEARCH.tell(&parse_search(&cx.cmd("pacman", found).allow(&[1]).out()?))
}

/// Asks the AUR with the fields given and returns its answer.
fn ask(cx: &Cx, fields: impl IntoIterator<Item = String>) -> Result<String> {
    let fields = fields
        .into_iter()
        .flat_map(|field| ["--data-urlencode".into(), field]);
    let asked = ["-G".to_string()]
        .into_iter()
        .chain(fields)
        .chain([RPC.into()]);
    match cx.fetch(asked).said() {
        (answer, Ok(_)) => Ok(answer),
        _ => exit(10),
    }
}

/// The packages the answers of the AUR hold, one answer a line. An answer that is an error, or
/// none, fails.
fn packages(answers: &str) -> Result<Vec<Package>> {
    crate::data::aur::parse(answers).or_fail("AUR")
}

fn aur_search(cx: &mut Cx, args: &[String]) -> Result {
    let words = format!("arg={}", arg(args, 0)?);
    let fields = ["v=5", "type=search", "by=name-desc", &words];
    AUR_SEARCH.tell(&packages(&ask(cx, fields.map(str::to_string))?)?)
}

/// A hundred names per request keep the address below the server's length limit.
fn aur_info(cx: &mut Cx, args: &[String]) -> Result {
    let mut answers = String::new();
    for names in args.chunks(100) {
        let names = names.iter().map(|name| format!("arg[]={name}"));
        let fields = ["v=5", "type=info"].map(str::to_string);
        answers += &ask(cx, fields.into_iter().chain(names))?;
        answers.push('\n');
    }
    AUR_INFO.tell(&packages(&answers)?)
}

/// `SYNC` and repo/name, or `LOCAL` and the name of the installed package. For a name pacman
/// -Q also answers with a package that provides it, which is another by its `Name`.
fn info(cx: &mut Cx, args: &[String]) -> Result {
    let about = |details: Result<String>| Some(parse_info(&details.ok()?));
    let found = match arg(args, 0)? {
        SYNC => about(cx.cmd("pacman", ["-Si", "--", arg(args, 1)?]).out()),
        LOCAL => {
            let name = arg(args, 1)?;
            let installed = about(cx.cmd("pacman", ["-Qi", "--", name]).quiet().out());
            installed.filter(|fields| field(fields, "Name") == Some(name))
        }
        other => return unknown(other),
    };
    match found {
        Some(fields) => INFO.tell(&fields),
        None => exit(NOT_FOUND),
    }
}

/// Whether a file or address is named as a package file: its compression ends it, so a
/// signature and a download that broke off are none.
fn packed(name: &str) -> bool {
    let ending = name.rsplit_once(".pkg.tar.");
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    ending.is_some_and(|(_, ending)| ending.bytes().all(plain))
}

/// The package files of `name` in a cache, by name.
fn cached(dir: &str, name: &str) -> Vec<String> {
    let start = format!("{dir}/{name}-");
    let (folder, start) = start.rsplit_once('/').unwrap_or_default();
    let own = |file: &String| file.strip_prefix(start).is_some_and(packed);
    let entries = std::fs::read_dir(format!("{folder}/"));
    let names = entries.into_iter().flatten().flatten();
    let names = names.filter_map(|entry| entry.file_name().into_string().ok());
    let mut files: Vec<String> = names.filter(own).collect();
    files.sort();
    let path = |file| format!("{folder}/{file}");
    files.into_iter().map(path).collect()
}

/// A file name of the archive as it is in the cache: the archive escapes `:` and `+` in its
/// addresses, as `%3A` and `%2B`.
fn unescaped(name: &str) -> String {
    let (mut bytes, mut rest) = (Vec::new(), name.as_bytes());
    while let [first, after @ ..] = rest {
        let digits = after.iter().take(2).take_while(|b| b.is_ascii_hexdigit());
        let digits = digits.count();
        let escaped = std::str::from_utf8(&after[..digits]).ok();
        match escaped.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
            Some(byte) if *first == b'%' => {
                bytes.push(byte);
                rest = &after[digits..];
            }
            _ => {
                bytes.push(*first);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The version a package file or address is named after. None where it is of another package,
/// whose name starts the same and has a dash too many.
fn version(name: &str, location: &str) -> Option<String> {
    let file = unescaped(location.rsplit('/').next().unwrap_or_default());
    let named = file.rfind(".pkg.tar.").map_or(&*file, |at| &file[..at]);
    let named = named.rfind('-').map_or(named, |at| &named[..at]);
    let own = named.strip_prefix(name).and_then(|v| v.strip_prefix('-'));
    let version = own.unwrap_or(named);
    (version.matches('-').count() == 1).then(|| version.to_string())
}

/// The package a file or address is named after, before its version, release and architecture.
fn package(location: &str) -> String {
    let file = unescaped(location.rsplit('/').next().unwrap_or_default());
    file.rsplitn(4, '-').nth(3).unwrap_or_default().into()
}

/// The addresses a page of the archive links to that name a package file, as written there.
fn linked(page: &str) -> impl Iterator<Item = &str> {
    let links = page
        .split('\n')
        .flat_map(|line| line.split("href=\"").skip(1));
    let addresses = links.filter_map(|link| link.split_once('"'));
    addresses.map(|(address, _)| address).filter(|a| packed(a))
}

/// Every version of a package at hand, newest first, with where it lies. Without the Arch Linux
/// Archive, which keeps every build of the official repositories, the cache still counts.
fn versions(cx: &mut Cx, args: &[String]) -> Result {
    let name = arg(args, 0)?;
    // The name becomes part of a path and of an address.
    if !aur::names(name) {
        return unknown(name);
    }
    // The first place of each version.
    let mut found = BTreeMap::new();
    let mut note = |cached: bool, location: String| {
        if let Some(version) = version(name, &location) {
            found.entry(version.clone()).or_insert(Version {
                version,
                location,
                cached,
            });
        }
    };
    for dir in cx.configured("CacheDir").0 {
        for file in cached(&dir, name) {
            note(true, file);
        }
    }

    // Not found means the package was never in an official repository. Any other status of
    // the server leaves the archive out of reach.
    let initial: String = name.chars().take(1).collect();
    let url = format!("https://archive.archlinux.org/packages/{initial}/{name}/");
    let with_status = ["--write-out", r"\n%{http_code}", &url];
    let (page, ended) = cx.fetch(with_status).allow(&[22]).said();
    let status = page.rsplit('\n').next().unwrap_or_default();
    let mut unreachable = false;
    match ended {
        Ok(0) => {
            for address in linked(&page) {
                note(false, format!("{url}{address}"));
            }
        }
        Ok(_) if status == "404" => {}
        _ => unreachable = true,
    }
    let mut versions = Vec::new();
    if !found.is_empty() {
        let lines: String = found.keys().map(|version| format!("{version}\n")).collect();
        let sorted = cx.cmd("pacsort", ["--reverse"]).filtered(&lines)?;
        versions.extend(sorted.lines().filter_map(|version| found.remove(version)));
    }
    VERSIONS.tell(&Versions {
        versions,
        unreachable,
    })
}

/// Of the dependencies given, those neither installed nor in a repository, both with what
/// provides them. pacman -T ends with 127 when one is missing.
fn unmet(cx: &mut Cx, args: &[String]) -> Result {
    let deps = args.iter().map(String::as_str);
    let missing = ["-T", "--"].into_iter().chain(deps);
    let (missing, ended) = cx.cmd("pacman", missing).allow(&[127]).said();
    let mut unmet = Vec::new();
    for dep in missing.split_terminator('\n') {
        let dep = dep.trim_matches([' ', '\t']);
        let provided = ["-Sddp", "--noconfirm", "--print-format", "%n", "--", dep];
        let provided = cx.cmd("pacman", provided).no_input().mute().quiet();
        if !provided.ok() {
            unmet.push(dep.to_string());
        }
    }
    ended?;
    UNMET.tell(&unmet)
}

/// The files and links below `folder` of a clone, each by its path within the clone.
fn files(clone: &Path, folder: &OsStr, found: &mut Vec<OsString>) {
    let entries = std::fs::read_dir(clone.join(folder));
    for entry in entries.into_iter().flatten().flatten() {
        let path = if folder.is_empty() {
            entry.file_name()
        } else {
            [folder, &entry.file_name()].join(OsStr::new("/"))
        };
        // git's own, which only the top of a clone has.
        if path == ".git" {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => files(clone, &path, found),
            _ => found.push(path),
        }
    }
}

/// Every file an AUR build runs or installs: `commit` with the one they are from, then the
/// PKGBUILD first `file` with its name, and its lines behind a tab, or `binary` for a link and
/// for what holds a NUL anywhere.
fn pkgbuild(cx: &mut Cx, args: &[String]) -> Result {
    let work = Scratch::new()?;
    let Some(clone) = aur::clone(cx, &work, arg(args, 0)?, "") else {
        return exit(10);
    };
    let commit = cx.cmd("git", ["rev-parse", "HEAD"]).within(&clone).out()?;
    tell!("commit\t{commit}");
    let mut found = Vec::new();
    files(Path::new(&clone), OsStr::new(""), &mut found);
    found.retain(|file| file != "PKGBUILD");
    found.sort();
    found.insert(0, "PKGBUILD".into());
    for file in found {
        let control = |c: char| c.is_control() || ['\u{2028}', '\u{2029}'].contains(&c);
        let name = file.to_string_lossy().replace(control, "?");
        tell!("file\t{name}");
        let file = Path::new(&clone).join(file);
        let text = if file.is_symlink() {
            None
        } else {
            std::fs::read(&file).ok()
        };
        match text.filter(|text| !text.contains(&0)) {
            Some(text) => pass(&indented(&text)),
            None => tell!("binary"),
        }
    }
    Ok(())
}

/// Each line of a text behind a tab.
fn indented(text: &[u8]) -> Vec<u8> {
    if text.is_empty() {
        return Vec::new();
    }
    let lines = text.strip_suffix(b"\n").unwrap_or(text);
    let lines = lines.split(|byte| *byte == b'\n');
    lines
        .flat_map(|line| [&b"\t"[..], line, b"\n"].concat())
        .collect()
}

/// The helper on the packages given. An AUR package is named with its source, as a helper
/// takes a repository package that provides the same name first.
fn aur_install<'a>(cx: &Cx, packages: impl Iterator<Item = &'a str>) -> Result {
    if aur::barred(cx) {
        return exit(15);
    }
    let named = packages.map(|package| format!("aur/{package}"));
    let sync = ["-S", "--"].map(str::to_string).into_iter().chain(named);
    let built = aur::sync(cx, sync)?.run();
    if aur::unreviewed(cx) {
        return exit(15);
    }
    built
}

/// `REPO` or `AUR`, then the packages.
fn install(cx: &mut Cx, args: &[String]) -> Result {
    let source = arg(args, 0)?;
    let packages = args[1..].iter().map(String::as_str);
    if ![REPO, AUR].contains(&source) {
        return unknown(source);
    }
    if cx.behind() {
        return exit(13);
    }
    match source {
        REPO => cx.install(packages),
        _ => {
            if cx.building()? {
                return exit(14);
            }
            aur_install(cx, packages)
        }
    }
}

fn remove(cx: &mut Cx, args: &[String]) -> Result {
    cx.remove(&[], args.iter().map(String::as_str))
}

fn removal(cx: &mut Cx, args: &[String]) -> Result {
    REMOVAL.tell(&cx.removal(args.iter().map(String::as_str))?)
}

/// `EXPLICIT` keeps a package nothing needs, `DEPENDENCY` leaves it to the packages that need it.
fn reason(cx: &mut Cx, args: &[String]) -> Result {
    let flag = match arg(args, 0)? {
        EXPLICIT => "--asexplicit",
        DEPENDENCY => "--asdeps",
        other => return unknown(other),
    };
    cx.sudo("pacman", ["-D", flag, "--", arg(args, 1)?]).run()
}

/// An argument of `change`: `REPO`, `AUR` or `OUT`, and the package.
pub fn changed(kind: &str, package: &str) -> String {
    format!("{kind}:{package}")
}

/// What `changed` names. Installed first, so a package that replaces
/// another takes it out in its own transaction or provides what depends on it.
fn change(cx: &mut Cx, args: &[String]) -> Result {
    let (mut repo, mut from_aur, mut remove) = (Vec::new(), Vec::new(), Vec::new());
    for arg in args {
        match arg.split_once(':') {
            Some((REPO, package)) => repo.push(package),
            Some((AUR, package)) => from_aur.push(package),
            Some((OUT, package)) => remove.push(package),
            _ => return unknown(arg),
        }
    }
    if !(repo.is_empty() && from_aur.is_empty()) && cx.behind() {
        return exit(13);
    }
    if !from_aur.is_empty() && cx.building()? {
        return exit(14);
    }
    if !repo.is_empty() {
        cx.install(repo)?;
    }
    if !from_aur.is_empty() {
        aur_install(cx, from_aur.into_iter())?;
    }
    // What the installs replaced is gone. pacman -Q would still find its name in what provides
    // it, pacman -R would not.
    let installed = cx.cmd("pacman", ["-Qq"]).out()?;
    let there = |name: &&str| installed.split('\n').any(|package| package == *name);
    let left: Vec<&str> = remove.into_iter().filter(there).collect();
    if left.is_empty() {
        return Ok(());
    }
    cx.remove(&[], left)
}

/// The package is found where the next update replaces it, which neither the newest version nor
/// one pacman ignores is.
fn downgrade(cx: &mut Cx, args: &[String]) -> Result {
    let file = arg(args, 0)?;
    if !offered(cx, file) {
        return Err(file).or_fail("neither in the cache nor in the archive");
    }
    cx.sudo("pacman", ["-U", "--", file]).run()?;
    let package = package(file);
    if cx.replaced(&package) {
        cx.found(&package);
    }
    Ok(())
}

/// Only what the page offers reaches pacman: a file of its cache or an address in the Arch
/// Linux Archive. As Arch configures it, pacman takes any local file without a signature.
fn offered(cx: &Cx, file: &str) -> bool {
    if file.starts_with("https://archive.archlinux.org/packages/") {
        return true;
    }
    let folder = file.rsplit_once('/').map_or(file, |(folder, _)| folder);
    cx.configured("CacheDir").0.iter().any(|dir| dir == folder)
}

#[cfg(test)]
mod tests {
    use super::{indented, linked, unescaped, version};

    #[test]
    fn a_version_is_read_from_a_file_of_the_package_only() {
        let of = |file: &str| version("foo", file);
        let named = |version: &str| Some(version.to_string());
        assert_eq!(of("/pkg/foo-1.0-1-x86_64.pkg.tar.zst"), named("1.0-1"));
        assert_eq!(of("foo-2:1.0-3-any.pkg.tar.xz.part"), named("2:1.0-3"));
        assert_eq!(
            of("https://a/f/foo/foo-1%3A2%2Bgit-1-any.pkg.tar.zst"),
            named("1:2+git-1")
        );
        assert_eq!(of("/pkg/foo-bar-1.0-1-any.pkg.tar.zst"), None);
        assert_eq!(of("/pkg/foo-1.0-any.pkg.tar.zst"), None);
        assert_eq!(of("/pkg/bar-1.0-1-any.pkg.tar.zst"), None);
        assert_eq!(of("/pkg/"), None);
    }

    #[test]
    fn an_address_is_unescaped_where_hex_digits_follow_the_percent() {
        assert_eq!(unescaped("a%3Ab%2bc"), "a:b+c");
        assert_eq!(unescaped("100%"), "100%");
        assert_eq!(unescaped("%zz%4g"), "%zz\x04g");
        assert_eq!(unescaped("ü%C3%BC"), "üü");
    }

    #[test]
    fn a_page_links_to_package_files_by_their_ending() {
        let page = "<a href=\"../\">../</a>\n\
            <a href=\"foo-1-1-any.pkg.tar.zst\">a</a> <a href=\"foo-1-1-any.pkg.tar.zst.sig\">b</a>\n\
            <a href=\"foo-2-1-any.pkg.tar.\">c</a><a href=\"x href=\"foo-3-1-any.pkg.tar.xz\">d</a>\n\
            <a href=\"foo-4-1-any.pkg.tar.Z\">e</a> href=\"foo-5-1-any.pkg.tar.gz\n\"\n200";
        assert_eq!(
            linked(page).collect::<Vec<_>>(),
            [
                "foo-1-1-any.pkg.tar.zst",
                "foo-2-1-any.pkg.tar.",
                "foo-3-1-any.pkg.tar.xz"
            ]
        );
    }

    #[test]
    fn a_text_is_shown_line_by_line_behind_a_tab() {
        assert_eq!(indented(b""), b"");
        assert_eq!(indented(b"\n"), b"\t\n");
        assert_eq!(indented(b"a\n\nb"), b"\ta\n\t\n\tb\n");
        assert_eq!(indented(b"a\r\n"), b"\ta\r\n");
    }
}
