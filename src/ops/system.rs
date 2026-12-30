//! The machine as a whole: its state, a restart and the errors of this boot.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::DirEntry;
use std::path::{Path, PathBuf};

use super::exec::{read, which};
use super::{Area, Cx, Op, Operation, Query, Result};
use crate::data::journal::{self, Entry};
use crate::data::system::{self, System};

pub static AREA: Area = Area::new(
    "system",
    &[
        Operation::new("state", "Reading the system state", state),
        Operation {
            confirm: Some("Restart now?\nUnsaved work is lost.\n"),
            // A restart that begins ends the session, and one that does not changed nothing.
            changes: &[],
            ..Operation::new("reboot", "Restarting", reboot)
        },
        Operation::new("errors", "Reading the system log", errors),
    ],
);

pub const STATE: Query<System> = AREA.query("state");
pub const REBOOT: Op = AREA.op("reboot");
pub const ERRORS: Query<Vec<Entry>> = AREA.query("errors");

fn state(cx: &mut Cx, _: &[String]) -> Result {
    let set = |name| {
        std::env::var(name)
            .ok()
            .filter(|value: &String| !value.is_empty())
    };
    let hostname = read("/proc/sys/kernel/hostname")?;
    let (kernel, booted) = running()?;
    let version = cx.cmd("pacman", ["-Q", "pacman"]).out()?;
    let pacman = version.split_once(' ').map_or(&*version, |(_, v)| v);
    // The desktop of the session it runs in. GNOME also tells its version.
    let desktop = match set("XDG_CURRENT_DESKTOP") {
        Some(desktop) if desktop == "GNOME" && which("gnome-shell").is_some() => {
            let version = cx.cmd("gnome-shell", ["--version"]).out()?;
            let version = version.rsplit(' ').next().unwrap_or_default();
            Some(format!("GNOME {version}"))
        }
        desktop => desktop.map(|desktop| desktop.replace(':', ", ")),
    };
    // An updated kernel removes the running one's modules: nothing new loads until a restart.
    // Where no kernel is installed, as in a container, the running one is not this system's.
    let modules = modules(cx);
    let current = modules.join(&kernel).is_dir() || kernels(&modules).is_empty();
    // Asked first, as an update that ends in between has nothing left.
    let working = working(cx);
    let unfinished = unfinished(cx).is_some();
    STATE.tell(&System {
        hostname: hostname.trim_end_matches('\n').into(),
        reboot: !current && !unfinished,
        unfinished: unfinished && !working,
        kernel,
        booted,
        pacman: pacman.into(),
        desktop,
        session: set("XDG_SESSION_TYPE"),
    })
}

/// The release of the running kernel, and its boot in seconds since the epoch as it counts it.
fn running() -> Result<(String, Option<i64>)> {
    let kernel = read("/proc/sys/kernel/osrelease")?;
    let stat = read("/proc/stat")?;
    let mut boots = stat.lines().filter_map(|line| line.strip_prefix("btime "));
    let booted = boots.next_back().and_then(|booted| {
        let seconds = booted.split_whitespace().next();
        seconds.and_then(|seconds| seconds.parse().ok())
    });
    Ok((kernel.trim_end_matches('\n').into(), booted))
}

/// Where each kernel has its modules, in a folder by its release.
fn modules(cx: &Cx) -> PathBuf {
    let root = cx.configured_one("RootDir").unwrap_or_default();
    format!("{root}/usr/lib/modules").into()
}

/// The package of the kernel with its modules in this folder.
fn package(modules: &Path) -> Option<String> {
    let name = std::fs::read_to_string(modules.join("pkgbase")).ok()?;
    Some(name.trim_end().into())
}

/// The packages of the installed kernels.
fn kernels(modules: &Path) -> Vec<String> {
    let folders = std::fs::read_dir(modules).into_iter().flatten().flatten();
    folders
        .filter_map(|folder| package(&folder.path()))
        .collect()
}

/// What a stopped transaction left to pacman, in names of packages.
#[derive(Default)]
pub struct Unfinished {
    /// Those whose scriptlets and hooks did not all run, and the kernels without a boot image.
    pub packages: BTreeSet<String>,
    /// Those of them it was killed at, with their folder in the database. pacman writes `desc`
    /// there last.
    pub broken: BTreeMap<String, PathBuf>,
}

/// None where nothing is left. In the middle of an update there always is.
pub fn unfinished(cx: &Cx) -> Option<Unfinished> {
    let log = cx.configured_one("LogFile").ok();
    let log = log.and_then(|path| std::fs::read(path).ok());
    let log = String::from_utf8_lossy(log.as_deref().unwrap_or_default());
    let modules = modules(cx);
    let started = running().ok().and_then(|(kernel, booted)| {
        let running = package(&modules.join(kernel))?;
        Some((booted?, running))
    });
    let started = started.as_ref().map(|(boot, running)| (*boot, &**running));
    let kernels = kernels(&modules);
    let left = system::unfinished(&log, &kernels, started);
    let database = cx.configured_one("DBPath").ok();
    let folders = database.and_then(|path| std::fs::read_dir(format!("{path}/local")).ok());
    let folders = folders.into_iter().flatten().flatten();
    let broken: BTreeMap<String, PathBuf> = folders.filter_map(|folder| cut_off(&folder)).collect();
    (!left.is_empty() || !broken.is_empty()).then(|| Unfinished {
        packages: left
            .into_iter()
            .map(str::to_string)
            .chain(broken.keys().cloned())
            .collect(),
        broken,
    })
}

/// The package of a folder such as `linux-7.3.11.arch1-2`, where its `desc` is missing or empty.
fn cut_off(folder: &DirEntry) -> Option<(String, PathBuf)> {
    let desc = std::fs::metadata(folder.path().join("desc"));
    let whole = desc.is_ok_and(|desc| desc.len() > 0);
    // ALPM_DB_VERSION lies beside the folders.
    if whole || !folder.file_type().ok()?.is_dir() {
        return None;
    }
    let name = folder.file_name().into_string().ok()?;
    Some((name.rsplitn(3, '-').nth(2)?.into(), folder.path()))
}

/// Whether something works with libalpm. Only root sees who holds the lock, and one that was
/// killed leaves it behind.
fn working(cx: &Cx) -> bool {
    let locked = cx.configured_one("DBPath");
    locked.is_ok_and(|db| Path::new(&db).join("db.lck").exists())
        && cx
            .cmd("pgrep", ["-x", "pacman|pamac-daemon|packagekitd"])
            .mute()
            .quiet()
            .ok()
}

fn reboot(cx: &mut Cx, _: &[String]) -> Result {
    cx.cmd("systemctl", ["reboot"]).run()
}

/// The errors of this boot, newest last, the system journal readable for wheel.
fn errors(cx: &mut Cx, _: &[String]) -> Result {
    let args = ["--boot", "--priority=3", "--lines=500"];
    let args = args.iter().chain(&journal::FORMAT);
    ERRORS.tell(&journal::parse(&cx.cmd("journalctl", args).out()?))
}
