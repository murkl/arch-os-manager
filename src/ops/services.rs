//! The services of systemd, the system's and this user's.

use super::exec::{OrFail, arg, tell};
use super::{Area, Cx, Op, Operation, Result};

pub static AREA: Area = Area::new(
    "services",
    &[
        Operation::new("list", "Listing the services", list),
        Operation::new("log", "Reading the service log", log),
        Operation {
            sudo: true,
            ..Operation::new("system", "Changing the service", system)
        },
        Operation::new("user", "Changing the service", user),
    ],
);

pub const LIST: Op = AREA.op("list");
pub const LOG: Op = AREA.op("log");
pub const SYSTEM: Op = AREA.op("system");
pub const USER: Op = AREA.op("user");

/// system or user: the loaded units with their state, then the unit files with theirs. The
/// system's also names the units the graphical session cannot do without, the display manager
/// and the bus, by what their alias stands for. GNOME's own user units refuse a manual stop.
fn list(cx: &mut Cx, args: &[String]) -> Result {
    let scope: &[&str] = if arg(args, 0)? == "user" {
        &["--user"]
    } else {
        &[]
    };
    let asked = |what: &[&'static str]| {
        let args = scope
            .iter()
            .chain(what)
            .chain(&["--output=json", "--no-pager"]);
        cx.cmd("systemctl", args).out()
    };
    let units = asked(&["list-units", "--type=service", "--all"])?;
    let files = asked(&["list-unit-files", "--type=service"])?;
    tell!("units\t{units}\nfiles\t{files}");
    if args[0] == "system" {
        let session = [
            "show",
            "--property=Id",
            "--value",
            "display-manager.service",
            "dbus.service",
        ];
        for id in cx.cmd("systemctl", session).out()?.lines().map(str::trim) {
            if !id.is_empty() {
                tell!("session\t{id}");
            }
        }
    }
    Ok(())
}

/// system or user, then the unit: its latest journal entries. Without --all a message over
/// 4 KiB, such as a core dump's stack trace, comes as null.
fn log(cx: &mut Cx, args: &[String]) -> Result {
    let scope = if arg(args, 0)? == "user" {
        "--user-unit"
    } else {
        "--unit"
    };
    let entries = [
        scope,
        arg(args, 1)?,
        "-n",
        "30",
        "--output=json",
        "--all",
        "--no-pager",
    ];
    cx.cmd("journalctl", entries).run()
}

/// start, stop, restart, enable or disable, then the unit.
fn system(cx: &mut Cx, args: &[String]) -> Result {
    let (verb, unit) = (verb(args)?, arg(args, 1)?);
    cx.sudo("systemctl", [verb, "--", unit]).run()
}

fn user(cx: &mut Cx, args: &[String]) -> Result {
    let (verb, unit) = (verb(args)?, arg(args, 1)?);
    cx.cmd("systemctl", ["--user", verb, "--", unit]).run()
}

/// Only what the page offers reaches systemctl.
#[track_caller]
fn verb(args: &[String]) -> Result<&str> {
    let verb = arg(args, 0)?;
    let offered = ["start", "stop", "restart", "enable", "disable"].contains(&verb);
    offered.then_some(verb).ok_or("not offered").or_fail(verb)
}
