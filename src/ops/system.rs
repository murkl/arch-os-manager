//! The machine as a whole: its state, sudo, a restart and the errors of this boot.

use super::exec::{read, which};
use super::{Area, Cx, Op, Operation, Query, Result, exit};
use crate::data::journal::{self, Entry};
use crate::data::system::System;

/// The code of a sudo that needs the password.
pub const PASSWORD: i32 = 10;

pub static AREA: Area = Area {
    errors: &[(PASSWORD, "sudo password required")],
    ..Area::new(
        "system",
        &[
            Operation::new("state", "Reading the system state", state),
            Operation {
                sudo: true,
                ..Operation::new("validate", "Checking sudo", validate)
            },
            Operation {
                confirm: Some("Restart now?\nUnsaved work is lost.\n"),
                // A restart that begins ends the session, and one that does not changed nothing.
                changes: &[],
                ..Operation::new("reboot", "Restarting", reboot)
            },
            Operation::new("errors", "Reading the system log", errors),
        ],
    )
};

pub const STATE: Query<System> = AREA.query("state");
pub const VALIDATE: Op = AREA.op("validate");
pub const REBOOT: Op = AREA.op("reboot");
pub const ERRORS: Query<Vec<Entry>> = AREA.query("errors");

fn state(cx: &mut Cx, _: &[String]) -> Result {
    let set = |name| {
        std::env::var(name)
            .ok()
            .filter(|value: &String| !value.is_empty())
    };
    let hostname = read("/proc/sys/kernel/hostname")?;
    let kernel = read("/proc/sys/kernel/osrelease")?;
    let kernel = kernel.trim_end_matches('\n');
    // The boot in seconds since the epoch, as the kernel counts it.
    let stat = read("/proc/stat")?;
    let mut boots = stat.lines().filter_map(|line| line.strip_prefix("btime "));
    let booted = boots.next_back().and_then(|booted| {
        let seconds = booted.split_whitespace().next();
        seconds.and_then(|seconds| seconds.parse().ok())
    });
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
    let modules = std::path::Path::new("/usr/lib/modules");
    let installed = || {
        std::fs::read_dir(modules)
            .is_ok_and(|kernels| kernels.flatten().any(|k| k.path().join("pkgbase").exists()))
    };
    let current = modules.join(kernel).is_dir() || !installed();
    STATE.tell(&System {
        hostname: hostname.trim_end_matches('\n').into(),
        reboot: !current,
        kernel: kernel.into(),
        booted,
        pacman: pacman.into(),
        desktop,
        session: set("XDG_SESSION_TYPE"),
    })
}

/// Whether sudo goes without the password, or proves the one handed to sudo before. Without a
/// prompt PAM is not asked, so nothing counts towards the lock of pam_faillock, as a prompt
/// left unanswered does.
fn validate(cx: &mut Cx, _: &[String]) -> Result {
    if cx
        .cmd("sudo", ["--non-interactive", "--validate"])
        .quiet()
        .ok()
    {
        return Ok(());
    }
    exit(PASSWORD)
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
