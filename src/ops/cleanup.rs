//! What the system no longer needs: orphans, old packages in the cache, builds of AUR helpers
//! and the unused images of container engines.

use std::collections::{BTreeSet, HashSet};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::aur::{HELPERS, Helper};
use super::exec::{OrFail, base};
use super::{Area, BUILDING, Cx, Op, Operation, Query, Result, exit};
use crate::data::cleanup::{Engine, Plan, Removed};
use crate::data::parse_size;

pub static AREA: Area = Area {
    errors: &[(14, BUILDING)],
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
                confirm: Some("Clean up now?\nPermanently removes the chosen parts.\n"),
                ..Operation::new("run", "Cleaning up", run)
            },
        ],
    )
};

pub const PLAN: Query<Plan> = AREA.query("plan");
pub const RUN: Op = AREA.op("run");

/// paccache's own choice: three versions of what is installed, none of what is not.
const KEPT: [&[&str]; 2] = [&["--keep", "3"], &["--uninstalled", "--keep", "0"]];

/// What the clean-up removes: the orphans, the cache, the builds, then what each container
/// engine there is says.
fn plan(cx: &mut Cx, _: &[String]) -> Result {
    let orphans = plan_orphans(cx)?;
    let cache = plan_cache(cx)?;
    let mut aur = Vec::new();
    for dir in builds(cx)? {
        // A build that broke off keeps its package folder closed, as makepkg leaves it until
        // it packs: the rest still counts.
        let size = bytes(&dir, &mut HashSet::new()).unwrap_or_default();
        aur.push(Removed {
            name: dir.display().to_string(),
            bytes: size,
        });
    }
    let docker = plan_docker(cx)?;
    let podman = plan_podman(cx);
    PLAN.tell(&Plan {
        orphans,
        cache,
        aur,
        docker,
        podman,
    })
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
fn plan_orphans(cx: &Cx) -> Result<Vec<Removed>> {
    let orphans = orphans(cx)?;
    if orphans.is_empty() {
        return Ok(Vec::new());
    }
    let asked = ["-Qi", "--"].into_iter().chain(orphans.split('\n'));
    let about = cx.cmd("pacman", asked).out()?;
    let (mut name, mut sized) = ("", Vec::new());
    for line in about.split('\n') {
        if line.starts_with("Name ") {
            name = value(line);
        }
        if line.starts_with("Installed Size ") {
            sized.push(Removed {
                name: name.to_string(),
                bytes: parse_size(value(line)),
            });
        }
    }
    Ok(sized)
}

/// The package caches that exist, each as paccache takes it, without a slash at its end.
/// pacman passes over one that is missing, paccache ends at it.
fn caches(cx: &Cx) -> Vec<String> {
    let (dirs, _) = cx.configured("CacheDir");
    dirs.into_iter()
        .filter(|dir| Path::new(dir).is_dir())
        .map(|dir| format!("--cachedir={dir}"))
        .collect()
}

/// Each package paccache would remove with its size. It lists each signature too, which goes
/// with its package.
fn plan_cache(cx: &Cx) -> Result<Vec<Removed>> {
    let caches = caches(cx);
    if caches.is_empty() {
        return Ok(Vec::new());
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
    let sized = |name: String| {
        let bytes = std::fs::symlink_metadata(&name).or_fail(&name)?.len();
        Ok(Removed { name, bytes })
    };
    paths.into_iter().map(sized).collect()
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
    let of = |helper: &Helper| {
        let mut built = cache.clone();
        built.push(helper.builds);
        folders(Path::new(&built))
    };
    let built: Vec<PathBuf> = HELPERS.iter().flat_map(of).collect();
    if built.is_empty() {
        return Ok(built);
    }
    let (packages, _) = cx.cmd("pacman", ["-Qq"]).said();
    let mut installed: HashSet<String> = packages.split('\n').map(str::to_string).collect();
    let local = format!("{}/local", cx.configured_one("DBPath")?);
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
    let active = ["is-active", "--quiet", "docker.service"];
    cx.cmd("systemctl", active).mute().ok()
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
fn plan_docker(cx: &Cx) -> Result<Option<Engine>> {
    let installed = has(cx, "docker")
        && cx
            .cmd("systemctl", ["cat", "docker.service"])
            .mute()
            .quiet()
            .ok();
    if !installed {
        return Ok(None);
    }
    if !docker_runs(cx) {
        return Ok(Some(Engine::Stopped));
    }
    let socket = docker_socket(cx)?;
    if rustix::fs::access(&*socket, rustix::fs::Access::WRITE_OK).is_err() {
        return Ok(Some(Engine::Denied));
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
    Ok(Some(match (total, images) {
        (Ok(Ok(total)), Ok(images)) => Engine::docker(&total, &images),
        _ => Engine::Failed,
    }))
}

/// This user's own Podman storage, which podman reads without a daemon.
fn plan_podman(cx: &Cx) -> Option<Engine> {
    if !has(cx, "podman") {
        return None;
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
    Some(match asked() {
        Ok((usage, images)) => Engine::podman(&usage, &images),
        Err(_) => Engine::Failed,
    })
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

/// Images first, so the build cache they shared goes free with it, while containers and volumes
/// hold data and stay. As root, so the group docker is not needed.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::cleanup::Part;

    #[test]
    fn every_part_is_a_step_of_the_run_and_every_step_a_part() {
        let steps = RUN.operation.steps;
        let mut steps: Vec<&str> = steps.iter().map(|(key, _)| *key).collect();
        steps.sort();
        let mut ids: Vec<&str> = Part::ALL.into_iter().map(Part::id).collect();
        ids.sort();
        assert_eq!(steps, ids);
    }
}
