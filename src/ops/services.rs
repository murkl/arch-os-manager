//! The services of systemd, the system's and this user's.

use super::exec::{OrFail, arg, unknown};
use super::{Area, Cx, Op, Operation, Query, Reading, Result};
use crate::data::journal::{self, Entry};
use crate::data::services::{self, Service};

pub static AREA: Area = Area::new(
    "services",
    &[
        Operation::new("list", "Listing the services", list),
        Operation::new("log", "Reading the service log", log),
        // Docker, reflector and fwupd are units other readings ask or read the work of.
        Operation {
            sudo: true,
            changes: &[
                Reading::Services,
                Reading::Journal,
                Reading::Updates,
                Reading::Cleanup,
                Reading::Mirrors,
                Reading::Firmware,
            ],
            ..Operation::new("system", "Changing the service", system)
        },
        // A container of Podman runs as a unit of this user, and its image is in use then.
        Operation {
            changes: &[Reading::Services, Reading::Journal, Reading::Cleanup],
            ..Operation::new("user", "Changing the service", user)
        },
    ],
);

pub const LIST: Query<Vec<Service>> = AREA.query("list");
pub const LOG: Query<Vec<Entry>> = AREA.query("log");
pub const SYSTEM: Op = AREA.op("system");
pub const USER: Op = AREA.op("user");

/// The services an operation is about: the system's or this user's.
pub fn scope(user: bool) -> &'static str {
    if user { "user" } else { "system" }
}

/// Whether the first argument names this user's.
#[track_caller]
fn of_user(args: &[String]) -> Result<bool> {
    let named = arg(args, 0)?;
    let known = [true, false].into_iter().find(|user| scope(*user) == named);
    known.map_or_else(|| unknown(named), Ok)
}

/// After the scope: the loaded units with their state, joined with the unit files and theirs.
/// The system's also names the display manager and the bus, by what their alias stands for, as
/// the graphical session cannot do without them.
fn list(cx: &mut Cx, args: &[String]) -> Result {
    let user = of_user(args)?;
    let scope: &[&str] = if user { &["--user"] } else { &[] };
    let asked = |what: &[&'static str]| {
        let args = scope
            .iter()
            .chain(what)
            .chain(&["--output=json", "--no-pager"]);
        cx.cmd("systemctl", args).out()
    };
    let units = asked(&["list-units", "--type=service", "--all"])?;
    let files = asked(&["list-unit-files", "--type=service"])?;
    let mut session = String::new();
    if !user {
        let ids = [
            "show",
            "--property=Id",
            "--value",
            "display-manager.service",
            "dbus.service",
        ];
        session = cx.cmd("systemctl", ids).out()?;
    }
    let session: Vec<&str> = session.lines().map(str::trim).collect();
    LIST.tell(&services::parse(&units, &files, &session, user).or_fail("systemctl")?)
}

/// The scope, then the unit: its latest journal entries.
fn log(cx: &mut Cx, args: &[String]) -> Result {
    let scope = if of_user(args)? {
        "--user-unit"
    } else {
        "--unit"
    };
    let entries = [scope, arg(args, 1)?, "-n", "30"];
    let entries = entries.iter().chain(&journal::FORMAT);
    LOG.tell(&journal::parse(&cx.cmd("journalctl", entries).out()?))
}

/// start, stop, restart, enable or disable, then the unit.
fn system(cx: &mut Cx, args: &[String]) -> Result {
    let (verb, unit) = (verb(args)?, unit(args)?);
    cx.sudo("systemctl", [verb, "--", unit]).run()
}

fn user(cx: &mut Cx, args: &[String]) -> Result {
    let (verb, unit) = (verb(args)?, unit(args)?);
    cx.cmd("systemctl", ["--user", verb, "--", unit]).run()
}

/// Only what the page offers reaches systemctl.
#[track_caller]
fn verb(args: &[String]) -> Result<&str> {
    let verb = arg(args, 0)?;
    match verb {
        "start" | "stop" | "restart" | "enable" | "disable" => Ok(verb),
        _ => unknown(verb),
    }
}

/// A unit by its name, as enable takes a unit file from anywhere by its path.
#[track_caller]
fn unit(args: &[String]) -> Result<&str> {
    let unit = arg(args, 1)?;
    match unit.contains('/') {
        true => unknown(unit),
        false => Ok(unit),
    }
}
