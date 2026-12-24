//! The machine as a whole: its state, sudo, a restart and the errors of this boot.

use super::exec::{read, tell, which};
use super::{Area, Cx, Op, Operation, Result, exit};

pub static AREA: Area = Area {
    errors: &[(10, "sudo password required")],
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
                ..Operation::new("reboot", "Restarting", reboot)
            },
            Operation::new("errors", "Reading the system log", errors),
        ],
    )
};

pub const STATE: Op = AREA.op("state");
pub const VALIDATE: Op = AREA.op("validate");
pub const REBOOT: Op = AREA.op("reboot");
pub const ERRORS: Op = AREA.op("errors");

fn state(cx: &mut Cx, _: &[String]) -> Result {
    let set = |name| {
        std::env::var(name)
            .ok()
            .filter(|value: &String| !value.is_empty())
    };
    tell!(
        "hostname\t{}",
        read("/proc/sys/kernel/hostname")?.trim_end_matches('\n')
    );
    let kernel = read("/proc/sys/kernel/osrelease")?;
    let kernel = kernel.trim_end_matches('\n');
    tell!("kernel\t{kernel}");
    // The boot in seconds since the epoch, as the kernel counts it.
    for line in read("/proc/stat")?.lines() {
        if let Some(("btime", booted)) = line.split_once(' ') {
            tell!(
                "booted\t{}",
                booted.split_whitespace().next().unwrap_or_default()
            );
        }
    }
    let version = cx.cmd("pacman", ["-Q", "pacman"]).out()?;
    tell!(
        "pacman\t{}",
        version.split_once(' ').map_or(&*version, |(_, v)| v)
    );
    // The desktop of the session it runs in. GNOME also tells its version.
    if let Some(desktop) = set("XDG_CURRENT_DESKTOP") {
        if desktop == "GNOME" && which("gnome-shell").is_some() {
            let version = cx.cmd("gnome-shell", ["--version"]).out()?;
            tell!(
                "desktop\tGNOME {}",
                version.rsplit(' ').next().unwrap_or_default()
            );
        } else {
            tell!("desktop\t{}", desktop.replace(':', ", "));
        }
    }
    if let Some(session) = set("XDG_SESSION_TYPE") {
        tell!("session\t{session}");
    }
    // An updated kernel removes the running one's modules: nothing new loads until a restart.
    // Where no kernel is installed, as in a container, the running one is not this system's.
    let modules = std::path::Path::new("/usr/lib/modules");
    let installed = || {
        std::fs::read_dir(modules)
            .is_ok_and(|kernels| kernels.flatten().any(|k| k.path().join("pkgbase").exists()))
    };
    let current = modules.join(kernel).is_dir() || !installed();
    tell!("reboot\t{}", if current { "no" } else { "yes" });
    Ok(())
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
    exit(10)
}

fn reboot(cx: &mut Cx, _: &[String]) -> Result {
    cx.cmd("systemctl", ["reboot"]).run()
}

/// The errors of this boot, newest last, the system journal readable for wheel. Without --all
/// a message over 4 KiB, such as a stack trace, comes as null.
fn errors(cx: &mut Cx, _: &[String]) -> Result {
    let args = [
        "--boot",
        "--priority=3",
        "--lines=500",
        "--output=json",
        "--all",
        "--no-pager",
    ];
    cx.cmd("journalctl", args).run()
}
