//! The program in the desktop of this user: the notification of updates with its timer, and the
//! GNOME extension that shows updates in the top bar.

use std::ffi::{OsStr, OsString};
use std::io::BufRead;
use std::os::unix::fs::FileTypeExt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::exec::{Cmd, OrFail, arg, base, unknown};
use super::leftovers;
use super::{Area, Cx, Op, Operation, Query, Reading, Result, exit};

pub static AREA: Area = Area {
    errors: &[
        (
            10,
            "Program path unusable\nMove the program to a path without \" \\ ` $ %.\n",
        ),
        (11, "Extension not installed"),
        (
            12,
            "Extension installed by a package\nRemove it on the Packages page.\n",
        ),
        (13, "Update indicator not set up"),
    ],
    ..Area::new(
        "desktop",
        &[
            Operation::new("timer", "Switching the update notification", timer),
            Operation::new("indicator", "Setting up the update indicator", indicator),
            Operation {
                needs: &["libnotify"],
                ..Operation::new("notify", "Showing a notification", notify)
            },
            Operation::new("close", "Closing the notification", close),
            Operation::new("open", "Opening the manager", open),
            Operation::new("metered", "Checking the connection", metered),
            Operation {
                changes: EXTENSION,
                ..Operation::new(
                    "extension-install",
                    "Installing the GNOME extension",
                    extension_install,
                )
            },
            Operation {
                confirm: Some("Remove the extension?\nResets its settings.\n"),
                changes: EXTENSION,
                ..Operation::new(
                    "extension-remove",
                    "Removing the GNOME extension",
                    extension_remove,
                )
            },
        ],
    )
};

/// What the extension changes as it comes or goes: it is an optional package, and GNOME Shell
/// logs what it fails at.
const EXTENSION: &[Reading] = &[Reading::Features, Reading::Journal];

pub const TIMER: Op = AREA.op("timer");
pub const INDICATOR: Op = AREA.op("indicator");
pub const NOTIFY: Query<Notice> = AREA.query("notify");
pub const CLOSE: Op = AREA.op("close");
pub const OPEN: Op = AREA.op("open");
pub const METERED: Query<bool> = AREA.query("metered");
pub const EXTENSION_INSTALL: Op = AREA.op("extension-install");
pub const EXTENSION_REMOVE: Op = AREA.op("extension-remove");

/// What becomes of a notification, each told as it happens.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub enum Notice {
    /// It shows, with the handle that names it to `close` and to the next `notify`.
    Shown(String),
    /// The action the person chose.
    Chosen(String),
    /// The time ran out unanswered, and it still stands.
    Standing,
}

/// The actions of a notification. The desktop gives a click on the text this name.
pub const TEXT: &str = "default";
pub const BUTTON: &str = "open";

/// How often updates are announced.
pub struct Interval {
    pub name: &'static str,
    pub label: &'static str,
    /// The time between two, which a notification waits for an answer.
    pub hours: u64,
}

/// The intervals, `off` for never. The first is the default.
pub const INTERVALS: [Interval; 4] = [
    Interval {
        name: "hourly",
        label: "every hour",
        hours: 1,
    },
    Interval {
        name: "daily",
        label: "every day",
        hours: 24,
    },
    Interval {
        name: "weekly",
        label: "every week",
        hours: 7 * 24,
    },
    Interval {
        name: OFF,
        label: "off",
        hours: 1,
    },
];

/// The interval without a timer.
pub const OFF: &str = "off";

/// Notifications show the Arch Linux mark of the package filesystem, the menu entry its own
/// icon.
const LOGO: &str = "/usr/share/pixmaps/archlinux-logo.svg";
const SCHEMA: &str = "org.gnome.shell.extensions.arch-update";

/// A path as its text, with what follows it.
fn under(folder: &OsStr, rest: &str) -> PathBuf {
    let mut path = folder.to_os_string();
    path.push(rest);
    path.into()
}

/// The GNOME extension that shows pending updates in the top bar.
const ARCH_UPDATE: &str = "arch-update@RaphaelRochet";

/// The folders the system keeps data in, as the XDG base directories read `XDG_DATA_DIRS`:
/// the default where it names none, without an entry that is no absolute path.
fn system_data(dirs: Option<OsString>) -> Vec<OsString> {
    let dirs = dirs.filter(|dirs| !dirs.is_empty());
    let dirs = dirs.unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let absolute = std::env::split_paths(&dirs).filter(|dir| dir.is_absolute());
    absolute.map(PathBuf::into_os_string).collect()
}

/// Its folder where it is installed, this user's before the system's, as GNOME Shell looks
/// for it.
pub fn arch_update_dir() -> Option<PathBuf> {
    let own = base("XDG_DATA_HOME", "/.local/share").ok()?;
    let installed = |mut base: OsString| {
        base.push(format!("/gnome-shell/extensions/{ARCH_UPDATE}"));
        let dir = PathBuf::from(base);
        dir.join("metadata.json").is_file().then_some(dir)
    };
    let system = system_data(std::env::var_os("XDG_DATA_DIRS"));
    std::iter::once(own).chain(system).find_map(installed)
}

/// Switches the timer that announces updates on or off. It comes every hour, and `notify --new`
/// keeps to a longer interval: a timer of systemd would start it over with each login, or count a
/// check that failed.
fn timer(cx: &mut Cx, args: &[String]) -> Result {
    let verb = match arg(args, 0)? {
        "on" => "enable",
        "off" => "disable",
        other => return unknown(other),
    };
    leftovers::clear()?;
    // In the installer's chroot no service manager answers. systemctl then only sets the link,
    // and the timer starts with the next login.
    let manager = cx.cmd("systemctl", ["--user", "show-environment"]);
    let offline = (!manager.mute().quiet().ok()).then_some("SYSTEMD_OFFLINE=1");
    let unit = "system-manager-notify.timer";
    let switch = ["systemctl", "--user", verb, "--now", unit];
    cx.cmd("env", offline.into_iter().chain(switch)).run()
}

/// What reads or writes GSettings, on the session bus, or where none answers, as in an
/// installer's chroot, on a private one, which dconf writes to this user's database all the
/// same. `man dbus-run-session`
fn on_bus<'a>(cx: &'a Cx, program: &str, args: &[&OsStr]) -> Cmd<'a> {
    let set = |name| std::env::var_os(name).unwrap_or_default();
    let socket = under(&set("XDG_RUNTIME_DIR"), "/bus");
    let listens = std::fs::metadata(socket).is_ok_and(|bus| bus.file_type().is_socket());
    if !set("DBUS_SESSION_BUS_ADDRESS").is_empty() || listens {
        return cx.cmd(program, args);
    }
    let private = [OsStr::new("--"), OsStr::new(program)];
    cx.cmd("dbus-run-session", private.iter().chain(args))
}

/// Points the update indicator at the program, each command that differs, and reads what it
/// set back, as GSettings prints a string: in double quotes where it holds a single one.
fn indicator(cx: &mut Cx, args: &[String]) -> Result {
    let program = arg(args, 0)?;
    if program.contains(['"', '\\', '`', '$', '%']) {
        return exit(10);
    }
    let dir = arch_update_dir().ok_or("not installed");
    let schemas = dir.or_fail(ARCH_UPDATE)?.join("schemas");
    let commands = [
        ("check-cmd", "check"),
        ("update-cmd", "--window upgrade"),
        ("package-manager", "--window"),
    ];
    for (key, arguments) in commands {
        let value = format!("\"{program}\" {arguments}");
        let value = match value.contains('\'') {
            true => format!("\"{}\"", value.replace('"', "\\\"")),
            false => format!("'{value}'"),
        };
        let asked = |verb: &'static str| -> Vec<&OsStr> {
            let schemas = ["--schemadir".as_ref(), schemas.as_os_str()].into_iter();
            schemas.chain([verb, SCHEMA, key].map(OsStr::new)).collect()
        };
        let differs = || on_bus(cx, "gsettings", &asked("get")).said().0 != value;
        if !differs() {
            continue;
        }
        let mut set = asked("set");
        set.push(value.as_ref());
        on_bus(cx, "gsettings", &set).run()?;
        if differs() {
            return exit(13);
        }
    }
    Ok(())
}

/// A method of a service on the session bus, called for no longer than `limit`.
fn call<'a>(cx: &'a Cx, limit: &str, service: [&str; 3], method: &[&str]) -> Cmd<'a> {
    let limit = format!("--timeout={limit}");
    let call = ["--user", &limit, "call"].into_iter().chain(service);
    cx.cmd("busctl", call.chain(method.iter().copied()))
}

/// The bus itself, the notification server, the portal for the connection and the GNOME Shell on
/// it: name, path, interface.
const DBUS: [&str; 3] = [
    "org.freedesktop.DBus",
    "/org/freedesktop/DBus",
    "org.freedesktop.DBus",
];
const NOTIFICATIONS: [&str; 3] = [
    "org.freedesktop.Notifications",
    "/org/freedesktop/Notifications",
    "org.freedesktop.Notifications",
];
const CONNECTION: [&str; 3] = [
    "org.freedesktop.portal.Desktop",
    "/org/freedesktop/portal/desktop",
    "org.freedesktop.portal.NetworkMonitor",
];
const SHELL: [&str; 3] = [
    "org.gnome.Shell",
    "/org/gnome/Shell",
    "org.gnome.Shell.Extensions",
];

/// The notification server as it runs now: the bus and the server's name on it. An id names a
/// notification only for the server that gave it, which a new login or a restarted shell
/// starts anew.
fn server(cx: &Cx) -> Option<String> {
    let asked = |method: &[&str]| {
        let (answer, ended) = call(cx, "5s", DBUS, method).said();
        ended.ok()?;
        // A string as busctl prints it: `s "text"`.
        let text = answer.strip_prefix("s \"").unwrap_or(&answer);
        Some(text.strip_suffix('"').unwrap_or(text).to_string())
    };
    let bus = asked(&["GetId"])?;
    let owner = asked(&["GetNameOwner", "s", NOTIFICATIONS[0]])?;
    Some(format!("{bus} {owner}"))
}

/// The id of the notification a handle names, where the server that gave it still runs.
fn standing<'a>(cx: &Cx, handle: &'a str) -> Option<&'a str> {
    if handle.is_empty() {
        return None;
    }
    let now = server(cx)?;
    let (shown_by, id) = handle.rsplit_once(' ')?;
    (shown_by == now).then_some(id)
}

/// Title, text, button label or nothing, seconds to wait, and the handle of the standing
/// notification, which goes first. Tells this one's handle once shown, then the chosen action
/// or that it stands on timeout, the header icon coming from the menu entry the hint names.
fn notify(cx: &mut Cx, args: &[String]) -> Result {
    let (title, text, label, seconds) =
        (arg(args, 0)?, arg(args, 1)?, arg(args, 2)?, arg(args, 3)?);
    // Closed rather than replaced: GNOME tells only the program that showed a notification that
    // it closed. The specification answers the close of one already gone with an error.
    let _ = withdraw(cx, args.get(4).map_or("", String::as_str));
    let server = server(cx);
    let (id, shows) = std::io::pipe().or_fail("pipe")?;
    let icon = format!("--icon={LOGO}");
    let app = ["--app-name=System Manager", &icon];
    let entry = ["--hint=string:desktop-entry:system-manager", "--wait"];
    let actions = [TEXT, BUTTON].map(|name| format!("--action={name}={label}"));
    let actions = actions.iter().filter(|_| !label.is_empty());
    let send = [seconds, "notify-send"].into_iter().chain(app).chain(entry);
    let send = send
        .chain(actions.map(String::as_str))
        .chain(["--id-fd=4", "--", title, text]);
    let waiting = cx.cmd("timeout", send).fd(4, shows.into()).allow(&[124]);
    let (shown, (chosen, ended)) = std::thread::scope(|scope| {
        // The id comes once it shows, and the handle with it, while it still waits.
        let shown = scope.spawn(|| {
            let mut line = String::new();
            let _ = std::io::BufReader::new(id).read_line(&mut line);
            let id = line.trim_matches([' ', '\t', '\n']);
            if let Some(server) = &server
                && !id.is_empty()
                && id.bytes().all(|b| b.is_ascii_digit())
            {
                return NOTIFY.tell(&Notice::Shown(format!("{server} {id}")));
            }
            Ok(())
        });
        let said = waiting.said();
        (shown.join(), said)
    });
    shown.map_err(|_| "panicked").or_fail("notify")??;
    if ended? == 124 {
        return NOTIFY.tell(&Notice::Standing);
    }
    let mut actions: Vec<&str> = chosen.split('\n').collect();
    // What follows the last line break is a line only where it holds something.
    if actions
        .last()
        .is_some_and(|rest| rest.trim_matches([' ', '\t']).is_empty())
    {
        actions.pop();
    }
    for action in actions {
        NOTIFY.tell(&Notice::Chosen(action.trim_matches([' ', '\t']).into()))?;
    }
    Ok(())
}

/// Closes the notification a handle names, where its server still runs. A server that does not
/// answer, as a frozen shell, holds the call for the limit and no longer.
fn close(cx: &mut Cx, args: &[String]) -> Result {
    withdraw(cx, args.first().map_or("", String::as_str))
}

fn withdraw(cx: &Cx, handle: &str) -> Result {
    let Some(id) = standing(cx, handle) else {
        return Ok(());
    };
    // Whatever it prints is no part of what the operation answers.
    let close = |service| call(cx, "5s", service, &["CloseNotification", "u", id]).mute();
    // GNOME refuses while the program that showed it still waits. Its shell, which it hands the
    // call to, does not.
    if close(NOTIFICATIONS).allow(&[1]).ok() {
        return Ok(());
    }
    close([SHELL[0], NOTIFICATIONS[1], NOTIFICATIONS[2]]).run()
}

/// Whether the connection is metered. One nobody knows of is not.
fn metered(cx: &mut Cx, _: &[String]) -> Result {
    let (answer, ended) = call(cx, "5s", CONNECTION, &["GetMetered"]).said();
    METERED.tell(&(ended.is_ok() && answer == "b true"))
}

/// Started as its own unit, so it outlives the timer's service that asks for it.
fn open(cx: &mut Cx, args: &[String]) -> Result {
    let unit = ["--user", "--collect", "--quiet", "--"].into_iter();
    cx.cmd("systemd-run", unit.chain(args.iter().map(String::as_str)))
        .run()
}

/// The update indicator from extensions.gnome.org, through the running GNOME Shell, which asks
/// the person and loads it at once. The shell itself serves the call: the name
/// org.gnome.Shell.Extensions starts a helper that drops one left waiting for the person.
fn extension_install(cx: &mut Cx, _: &[String]) -> Result {
    let install = ["InstallRemoteExtension", "s", ARCH_UPDATE];
    let (answer, ended) = call(cx, "300s", SHELL, &install).said();
    if ended.is_err() || answer != "s \"successful\"" {
        return exit(11);
    }
    Ok(())
}

/// Takes the indicator out of this user's GNOME, with the commands it was given, through the
/// running shell, which unloads it.
fn extension_remove(cx: &mut Cx, _: &[String]) -> Result {
    let Some(dir) = arch_update_dir() else {
        return Ok(());
    };
    // GNOME Shell removes only what lies in its folder among this user's data.
    let own = under(&base("XDG_DATA_HOME", "/.local/share")?, "/gnome-shell");
    if !dir.starts_with(own) {
        return exit(12);
    }
    let schemas = dir.join("schemas");
    let reset = ["--schemadir".as_ref(), schemas.as_os_str()];
    let reset = reset
        .into_iter()
        .chain(["reset-recursively", SCHEMA].map(OsStr::new));
    cx.cmd("gsettings", reset).run()?;
    cx.cmd("gnome-extensions", ["disable", ARCH_UPDATE]).run()?;
    cx.cmd("gnome-extensions", ["uninstall", ARCH_UPDATE]).run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_of_the_system_lie_where_the_session_names_them() {
        let named = |dirs: &str| system_data(Some(dirs.into()));
        assert_eq!(named("/a:/b/"), ["/a", "/b/"]);
        assert_eq!(named("/a::share:./b:/c"), ["/a", "/c"]);
        let default = ["/usr/local/share", "/usr/share"];
        assert_eq!(named(""), default);
        assert_eq!(system_data(None), default);
    }
}
