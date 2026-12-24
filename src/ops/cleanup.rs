//! What the system no longer needs: orphans, old packages in the cache, builds of AUR helpers
//! and the unused images of container engines.

use std::collections::{BTreeSet, HashSet};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::exec::{OrFail, base, tell};
use super::{Area, Cx, Op, Operation, Result, exit};

pub static AREA: Area = Area {
    errors: &[(
        14,
        "Another package build running\nWait until it finishes.\n",
    )],
    ..Area::new(
        "cleanup",
        &[
            Operation::new("plan", "Finding what to clean up", plan),
            Operation {
                sudo: true,
                steps: &[
                    ("orphans", "Removing unneeded packages"),
                    ("cache", "Trimming the package cache"),
                    ("aur", "Removing old AUR builds"),
                    ("flatpak", "Removing unused Flatpak runtimes"),
                    (
                        "docker",
                        "Removing unused Docker images and the build cache",
                    ),
                    ("podman", "Removing unused Podman images"),
                ],
                ..Operation::new("run", "Cleaning up", run)
            },
        ],
    )
};

pub const PLAN: Op = AREA.op("plan");
pub const RUN: Op = AREA.op("run");

/// paccache's own choice: three versions of what is installed, none of what is not.
const KEPT: [&[&str]; 2] = [&["--keep", "3"], &["--uninstalled", "--keep", "0"]];

/// What the clean-up removes, one line each: orphan, cache, aur, then what each container
/// engine there is says.
fn plan(cx: &mut Cx, _: &[String]) -> Result {
    plan_orphans(cx)?;
    plan_cache(cx)?;
    for dir in builds(cx)? {
        // A build that broke off keeps its package folder closed, as makepkg leaves it until
        // it packs: the rest still counts.
        let size = bytes(&dir, &mut HashSet::new()).map(|size| size.to_string());
        tell!("aur\t{}\t{}", dir.display(), size.unwrap_or_default());
    }
    plan_docker(cx)?;
    plan_podman(cx);
    Ok(())
}

/// Packages installed as a dependency that nothing needs any more, one per line. pacman ends
/// with 1 when there is none.
fn orphans(cx: &Cx) -> Result<String> {
    cx.cmd("pacman", ["-Qdtq"]).allow(&[1]).out()
}

/// What a line of `pacman -Qi` says: `Name            : pacman`.
fn value(line: &str) -> &str {
    line.split_once(": ").map_or("", |(_, value)| value)
}

/// Each orphan with its size.
fn plan_orphans(cx: &Cx) -> Result {
    let orphans = orphans(cx)?;
    if orphans.is_empty() {
        return Ok(());
    }
    let asked = ["-Qi", "--"].into_iter().chain(orphans.split('\n'));
    let (about, ended) = cx.cmd("pacman", asked).said();
    let mut name = "";
    for line in about.split('\n') {
        if line.starts_with("Name ") {
            name = value(line);
        }
        if line.starts_with("Installed Size ") {
            tell!("orphan\t{name}\t{}", value(line));
        }
    }
    ended.map(drop)
}

/// The package caches that exist, each as paccache takes it, without a slash at its end.
/// pacman passes over one that is missing, paccache ends at it.
fn caches(cx: &Cx) -> Vec<String> {
    let (dirs, _) = cx.cmd("pacman-conf", ["CacheDir"]).said();
    dirs.split('\n')
        .filter(|dir| Path::new(dir).is_dir())
        .map(|dir| format!("--cachedir={}", dir.strip_suffix('/').unwrap_or(dir)))
        .collect()
}

/// Each package paccache would remove with its size. It lists each signature too, which goes
/// with its package.
fn plan_cache(cx: &Cx) -> Result {
    let caches = caches(cx);
    if caches.is_empty() {
        return Ok(());
    }
    let mut paths = BTreeSet::new();
    for choice in KEPT {
        // Verbose twice, paccache names each candidate by its path.
        let listing = ["--dryrun", "-vv", "--nocolor"].into_iter();
        let args = listing
            .chain(caches.iter().map(String::as_str))
            .chain(choice.iter().copied());
        let listed = cx.cmd("paccache", args).out()?;
        let packages = |line: &&str| line.starts_with('/') && !line.ends_with(".sig");
        paths.extend(listed.split('\n').filter(packages).map(str::to_string));
    }
    for path in paths {
        let size = std::fs::symlink_metadata(&path).or_fail(&path)?.len();
        tell!("cache\t{path}\t{size}");
    }
    Ok(())
}

/// The folders in `within` that are not hidden, by name.
fn folders(within: &Path) -> Vec<PathBuf> {
    let hidden = |path: &Path| {
        let name = path.file_name().unwrap_or_default();
        name.as_encoded_bytes().starts_with(b".")
    };
    let entries = std::fs::read_dir(within).into_iter().flatten().flatten();
    let mut found: Vec<PathBuf> = entries
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && !hidden(path))
        .collect();
    found.sort();
    found
}

/// Build directories of AUR helpers for packages no longer installed.
fn builds(cx: &Cx) -> Result<Vec<PathBuf>> {
    let cache = base("XDG_CACHE_HOME", "/.cache")?;
    let of = |helper: &str| {
        let mut built = cache.clone();
        built.push(helper);
        folders(Path::new(&built))
    };
    let built: Vec<PathBuf> = ["/paru/clone", "/yay"].into_iter().flat_map(of).collect();
    if built.is_empty() {
        return Ok(built);
    }
    let (packages, _) = cx.cmd("pacman", ["-Qq"]).said();
    let mut installed: HashSet<String> = packages.split('\n').map(str::to_string).collect();
    // pacman-conf prints DBPath as written, with a slash at its end or without.
    let db = cx.cmd("pacman-conf", ["DBPath"]).out()?;
    let local = format!("{}/local", db.strip_suffix('/').unwrap_or(&db));
    for package in folders(Path::new(&local)) {
        let Ok(desc) = std::fs::read(package.join("desc")) else {
            continue;
        };
        let desc = String::from_utf8_lossy(&desc);
        let mut lines = desc.split('\n');
        while let Some(line) = lines.next() {
            if line == "%BASE%" {
                installed.extend(lines.next().map(str::to_string));
            }
        }
    }
    let gone = |dir: &PathBuf| {
        let base = dir.file_name().unwrap_or_default().to_string_lossy();
        !installed.contains(&*base)
    };
    Ok(built.into_iter().filter(gone).collect())
}

/// The bytes of the files and links in `path`, a file of several names once, as far as it can
/// be read. None where there is no such path.
fn bytes(path: &Path, seen: &mut HashSet<(u64, u64)>) -> Option<u64> {
    let file = std::fs::symlink_metadata(path).ok()?;
    if file.is_dir() {
        let within = std::fs::read_dir(path).into_iter().flatten().flatten();
        return Some(within.filter_map(|e| bytes(&e.path(), seen)).sum());
    }
    let sized = file.is_file() || file.is_symlink();
    let first = file.nlink() == 1 || seen.insert((file.dev(), file.ino()));
    Some(if sized && first { file.len() } else { 0 })
}

/// Whether the program is there and runs.
fn has(cx: &Cx, program: &str) -> bool {
    cx.cmd(program, ["--version"]).mute().quiet().ok()
}

fn docker_runs(cx: &Cx) -> bool {
    cx.cmd("systemctl", ["is-active", "--quiet", "docker.service"])
        .ok()
}

/// Where systemd listens for Docker.
fn docker_socket(cx: &Cx) -> Result<String> {
    let show = ["show", "--property=Listen", "--value", "docker.socket"];
    let listens = cx.cmd("systemctl", show).out()?;
    Ok(listens.split(' ').next().unwrap_or_default().to_string())
}

/// The system's Docker, asked and cleaned up only while it runs: its socket would start it, and
/// with it every container set to restart. The socket is where systemd listens, writable for the
/// group docker.
fn plan_docker(cx: &Cx) -> Result {
    let installed = has(cx, "docker")
        && cx
            .cmd("systemctl", ["cat", "docker.service"])
            .mute()
            .quiet()
            .ok();
    if !installed {
        return Ok(());
    }
    if !docker_runs(cx) {
        tell!("docker\tstopped");
        return Ok(());
    }
    let socket = docker_socket(cx)?;
    if rustix::fs::access(&*socket, rustix::fs::Access::WRITE_OK).is_err() {
        tell!("docker\tdenied");
        return Ok(());
    }
    let host = format!("unix://{socket}");
    let usage = |detail: &[&str]| {
        let df = ["--host", &host, "system", "df"].into_iter();
        let args = df.chain(detail.iter().copied()).chain(["--format", "json"]);
        cx.cmd("docker", args).out()
    };
    // Each takes Docker over a second, so both run at once.
    let (total, images) = std::thread::scope(|both| {
        let total = both.spawn(|| usage(&[]));
        let images = usage(&["--verbose"]);
        (total.join(), images)
    });
    let (Ok(Ok(total)), Ok(images)) = (total, images) else {
        tell!("docker\tfailed");
        return Ok(());
    };
    tell!("docker\tready");
    tagged("docker-df", &total);
    tagged("docker-du", &images);
    Ok(())
}

/// This user's own Podman storage, which podman reads without a daemon.
fn plan_podman(cx: &Cx) {
    if !has(cx, "podman") {
        return;
    }
    let unused = [
        "images",
        "--filter",
        "containers=false",
        "--format",
        r#"{{.Repository}}:{{.Tag}}{{"\t"}}{{.ID}}"#,
    ];
    let asked = || -> Result<(String, String)> {
        let usage = ["system", "df", "--format", "{{json .}}"];
        let usage = cx.cmd("podman", usage).out()?;
        Ok((usage, cx.cmd("podman", unused).out()?))
    };
    let Ok((usage, images)) = asked() else {
        tell!("podman\tfailed");
        return;
    };
    tell!("podman\tready");
    tagged("podman-df", &usage);
    if !images.is_empty() {
        tagged("podman-image", &images);
    }
}

/// Each line of the text after a kind and a tab, as the plan's own lines are.
fn tagged(kind: &str, text: &str) {
    for line in text.split('\n') {
        tell!("{kind}\t{line}");
    }
}

type Remove = fn(&Cx) -> Result;

/// The parts to clean up, by id, in the order they go. Each finds what it removes right before
/// removing, with the tool that removes it.
const PARTS: &[(&str, Remove)] = &[
    ("orphans", remove_orphans),
    ("cache", trim_cache),
    ("aur", remove_builds),
    ("flatpak", remove_runtimes),
    ("docker", prune_docker),
    ("podman", prune_podman),
];

fn run(cx: &mut Cx, args: &[String]) -> Result {
    let taken = |part: &str| args.iter().any(|arg| arg == part);
    for arg in args {
        let part = PARTS.iter().find(|(part, _)| part == arg);
        part.ok_or("no part").or_fail(arg)?;
    }
    // A running build works in one of the folders this removes.
    if taken("aur") && cx.building()? {
        return exit(14);
    }
    for (part, remove) in PARTS {
        if taken(part) {
            remove(cx)?;
        }
    }
    Ok(())
}

fn remove_orphans(cx: &Cx) -> Result {
    let found = orphans(cx)?;
    if found.is_empty() {
        return Ok(());
    }
    cx.step("orphans");
    let yes = cx.unasked(&["--noconfirm"]).iter().copied();
    let args = ["-Rns"].into_iter().chain(yes).chain(["--"]);
    cx.sudo("pacman", args.chain(found.split('\n'))).run()
}

/// The plan's choice, each signature with its package.
fn trim_cache(cx: &Cx) -> Result {
    cx.step("cache");
    let caches = caches(cx);
    if caches.is_empty() {
        return Ok(());
    }
    for choice in KEPT {
        let caches = caches.iter().map(String::as_str);
        let args = ["--remove"].into_iter().chain(caches);
        cx.sudo("paccache", args.chain(choice.iter().copied()))
            .run()?;
    }
    Ok(())
}

fn remove_builds(cx: &Cx) -> Result {
    let found = builds(cx)?;
    if found.is_empty() {
        return Ok(());
    }
    cx.step("aur");
    // Opened first: makepkg closes the package folder of a build until it packs, and Go leaves
    // its modules read-only.
    for dir in &found {
        open(dir).or_fail(dir.display())?;
    }
    for dir in &found {
        std::fs::remove_dir_all(dir).or_fail(dir.display())?;
    }
    Ok(())
}

/// Lets the owner read and write a file and what lies in it, and enter each folder. A link in
/// it stays as it is.
fn open(path: &Path) -> std::io::Result<()> {
    let file = std::fs::metadata(path)?;
    let enter = file.is_dir() || file.mode() & 0o111 != 0;
    let mode = file.mode() & 0o7777 | if enter { 0o700 } else { 0o600 };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    if !file.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        if !entry.file_type()?.is_symlink() {
            open(&entry.path())?;
        }
    }
    Ok(())
}

/// Flatpak finds unused runtimes only while removing them.
fn remove_runtimes(cx: &Cx) -> Result {
    cx.step("flatpak");
    let yes = cx.unasked(&["--assumeyes", "--noninteractive"]);
    cx.cmd("flatpak", ["uninstall", "--unused"].iter().chain(yes))
        .run()
}

/// Images first, so the build cache they shared goes free with it. Containers and volumes hold
/// data and stay. As root, so the group docker is not needed.
fn prune_docker(cx: &Cx) -> Result {
    if !docker_runs(cx) {
        return Ok(());
    }
    cx.step("docker");
    let host = format!("unix://{}", docker_socket(cx)?);
    for kind in ["image", "builder"] {
        let prune = ["--host", &host, kind, "prune", "--all"].into_iter();
        let yes = cx.unasked(&["--force"]).iter().copied();
        cx.sudo("docker", prune.chain(yes)).run()?;
    }
    Ok(())
}

fn prune_podman(cx: &Cx) -> Result {
    if !has(cx, "podman") {
        return Ok(());
    }
    cx.step("podman");
    let yes = cx.unasked(&["--force"]);
    cx.cmd("podman", ["image", "prune", "--all"].iter().chain(yes))
        .run()
}
