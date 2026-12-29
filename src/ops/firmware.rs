//! The firmware of the device, through fwupd.

use super::exec::OrFail;
use super::{Area, Cx, Op, Operation, Query, Reading, Result, exit};
use crate::data::firmware::{self, Firmware};

pub static AREA: Area = Area {
    errors: &[(10, "Firmware metadata not loaded")],
    ..Area::new(
        "firmware",
        &[
            Operation {
                needs: &["fwupd"],
                ..Operation::new("list", "Checking the firmware", list)
            },
            Operation {
                sudo: true,
                needs: &["fwupd"],
                confirm: Some("Update the firmware?\nKeep the device connected until done.\n"),
                steps: &[
                    ("refresh", "Loading the firmware metadata", 1),
                    ("update", "Installing the firmware", 4),
                ],
                // fwupd is a unit, which the update starts.
                changes: &[Reading::Firmware, Reading::Services, Reading::Journal],
                ..Operation::new("update", "Updating the firmware", update)
            },
        ],
    )
};

pub const LIST: Query<Vec<Firmware>> = AREA.query("list");
pub const UPDATE: Op = AREA.op("update");

/// fwupdmgr ends with 2 when nothing is to update. Old metadata is refreshed by
/// fwupd-refresh.timer, which installing fwupd here enables, and asking about it here would
/// wait for an answer.
fn list(cx: &mut Cx, _: &[String]) -> Result {
    let args = [
        "get-updates",
        "--json",
        "--no-metadata-check",
        "--no-remote-check",
    ];
    let updates = cx.cmd("fwupdmgr", args).allow(&[2]).out()?;
    LIST.tell(&firmware::parse(&updates).or_fail("fwupdmgr")?)
}

/// Yes to every question but uploading a report to the LVFS, which it never asks. What was
/// updated elsewhere since the list leaves nothing to update.
fn update(cx: &mut Cx, _: &[String]) -> Result {
    cx.step("refresh");
    if !cx.sudo("fwupdmgr", ["refresh", "--force"]).ok() {
        return exit(10);
    }
    cx.step("update");
    let yes = cx.unasked(&["--assume-yes"]);
    let checks = ["--no-reboot-check", "--no-unreported-check"];
    let args = ["update"].iter().chain(yes).chain(&checks);
    cx.sudo("fwupdmgr", args).allow(&[2]).run()
}
