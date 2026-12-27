//! The program in the desktop of this user: its menu entry, the notification of updates with
//! its timer, and the GNOME extension that shows updates in the top bar.

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, ErrorKind};
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::exec::{Cmd, OrFail, arg, base, unknown};
use super::{Area, Cx, Op, Operation, Query, Reading, Result, exit};

pub static AREA: Area = Area {
    errors: &[
        (
            10,
            "Program path unusable in a menu entry\nMove the program to a path without \" \\ ` $ %.\n",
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
            Operation::new(
                "apply",
                "Updating the menu entry and the notification",
                apply,
            ),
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

pub const APPLY: Op = AREA.op("apply");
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
const OFF: &str = "off";

/// What the desktop finds and describes the menu entry by, each in every language.
pub const DESCRIBED: [(&str, &str); 2] = [
    ("Comment", "Update, maintain and repair Arch Linux"),
    (
        "Keywords",
        "update;upgrade;package;pacman;AUR;Flatpak;mirror;clean-up;",
    ),
];

const ICON: &[u8] = include_bytes!("../../assets/desktop-icon.svg");
const SYMBOLIC: &[u8] = include_bytes!("../../assets/desktop-icon-symbolic.svg");
/// Notifications show the Arch Linux mark of the package filesystem, the menu entry its own
/// icon.
const LOGO: &str = "/usr/share/pixmaps/archlinux-logo.svg";
const TIMER: &str = "system-manager-notify.timer";
const SCHEMA: &str = "org.gnome.shell.extensions.arch-update";

/// A path as its text, with what follows it.
fn under(folder: &OsStr, rest: &str) -> PathBuf {
    let mut path = folder.to_os_string();
    path.push(rest);
    path.into()
}

/// Writes a file only where it differs, so a start that changes nothing touches nothing. Tells
/// whether it wrote.
fn put(file: &Path, content: &[u8]) -> Result<bool> {
    if std::fs::read(file).is_ok_and(|written| written == content) {
        return Ok(false);
    }
    crate::files::replace(file, content).or_fail(file.display())?;
    Ok(true)
}

/// Removes each of the files that is there, the others also where one cannot go.
fn remove(files: &[&Path]) -> Result {
    let mut removed = Ok(());
    for file in files {
        match std::fs::remove_file(file) {
            Err(e) if !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                removed = removed.and(Err(e).or_fail(file.display()));
            }
            _ => {}
        }
    }
    removed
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

/// What `apply` puts in place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Applied {
    /// The menu entry.
    pub entry: bool,
    /// How often the timer announces, or `off`.
    pub timer: &'static str,
    /// The update indicator, set up only where installed.
    pub indicator: bool,
}

impl Applied {
    /// The arguments of `apply` for the program at `path`.
    pub fn args<'a>(&self, path: &'a str) -> [&'a str; 4] {
        let on = |on| if on { "on" } else { "off" };
        [path, on(self.entry), self.timer, on(self.indicator)]
    }
}

/// What `Applied::args` names. All of it follows the program wherever it lies.
fn apply(cx: &mut Cx, args: &[String]) -> Result {
    let program = arg(args, 0)?;
    if program.contains(['"', '\\', '`', '$', '%']) {
        return exit(10);
    }
    let every = arg(args, 2)?;
    if !INTERVALS.iter().any(|interval| interval.name == every) {
        return unknown(every);
    }
    let on = |index| match arg(args, index)? {
        "on" => Ok(true),
        "off" => Ok(false),
        other => unknown(other),
    };
    let (entry, indicator) = (on(1)?, on(3)?);
    let data = base("XDG_DATA_HOME", "/.local/share")?;
    let config = base("XDG_CONFIG_HOME", "/.config")?;
    menu_entry(&data, program, entry)?;
    timer(cx, &under(&config, "/systemd/user"), program, every != OFF)?;
    if indicator {
        point_indicator(cx, program)?;
    }
    Ok(())
}

fn menu_entry(data: &OsStr, program: &str, on: bool) -> Result {
    let entry = under(data, "/applications/system-manager.desktop");
    let theme = under(data, "/icons/hicolor");
    let icon = theme.join("scalable/apps/system-manager.svg");
    let symbolic = theme.join("symbolic/apps/system-manager-symbolic.svg");
    let changed = if on {
        let mut text = format!(
            "[Desktop Entry]\nType=Application\nName=System Manager\nIcon=system-manager\n\
             Exec=\"{program}\" --window\nTerminal=false\nCategories=System;\n\
             StartupWMClass=system-manager\nSingleMainWindow=true\n\
             X-GNOME-UsesNotifications=true\n"
        );
        for (key, described) in DESCRIBED {
            text += &format!("{key}={described}\n");
            for (code, translated) in crate::i18n::translations(described) {
                text += &format!("{key}[{code}]={translated}\n");
            }
        }
        let drawn = put(&icon, ICON)?;
        let changed = put(&symbolic, SYMBOLIC)? || drawn;
        put(&entry, text.as_bytes())?;
        changed
    } else {
        let changed = icon.exists() || symbolic.exists();
        remove(&[&entry, &icon, &symbolic])?;
        changed
    };
    // GTK trusts a cache another program left in the theme, with no entry for this icon, until
    // the theme is newer than the cache.
    if changed {
        let now = std::time::SystemTime::now();
        let touched = std::fs::FileTimes::new()
            .set_accessed(now)
            .set_modified(now);
        let touch = |folder: std::fs::File| folder.set_times(touched);
        let folder = std::fs::File::open(&theme);
        folder.and_then(touch).or_fail(theme.display())?;
    }
    Ok(())
}

/// The timer that announces updates, with its service, or neither. It comes every hour, and
/// `notify --new` keeps to a longer interval: a timer of systemd would start it over with each
/// login, or count a check that failed.
fn timer(cx: &Cx, units: &Path, program: &str, on: bool) -> Result {
    let service = units.join("system-manager-notify.service");
    let timer = units.join(TIMER);
    let wants = units.join("timers.target.wants").join(TIMER);
    let systemctl = |args: &[&str]| cx.cmd("systemctl", ["--user"].iter().chain(args));
    // Whether this user's service manager answers: in the session it does, in the installer's
    // chroot it does not, and the timer then starts with the next login.
    let manager = || systemctl(&["show-environment"]).mute().quiet().ok();
    // Whether the manager reads the timer from where it was written. A throwaway
    // configuration, as make run sets, lies where it does not look.
    let known = || systemctl(&["cat", TIMER]).mute().quiet().ok();
    if !on {
        if !timer.exists() {
            return Ok(());
        }
        if manager() && known() {
            systemctl(&["stop", TIMER]).run()?;
        }
        remove(&[&wants, &timer, &service])?;
        if manager() {
            systemctl(&["daemon-reload"]).run()?;
        }
        return Ok(());
    }
    let about = "[Unit]\nDescription=Announce system updates\n";
    // The units outlive the package, as they lie in the home.
    let run = format!(
        "{about}ConditionFileIsExecutable={program}\n\n[Service]\nType=oneshot\n\
         ExecStart=\"{program}\" notify --new\n"
    );
    let due = format!(
        "{about}\n[Timer]\nOnStartupSec=2min\nOnUnitActiveSec=1h\n\n\
         [Install]\nWantedBy=timers.target\n"
    );
    let served = put(&service, run.as_bytes())?;
    let changed = put(&timer, due.as_bytes())? || served;
    // Enabled as systemctl enables it, which needs no running manager.
    enable(&wants).or_fail(wants.display())?;
    if manager() {
        if changed {
            systemctl(&["daemon-reload"]).run()?;
        }
        if known() {
            systemctl(&["start", TIMER]).run()?;
        }
    }
    Ok(())
}

/// Links the timer into what its target wants. The link lies beside first and takes its place
/// in one rename.
fn enable(wants: &Path) -> std::io::Result<()> {
    if let Some(folder) = wants.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let beside = under(wants.as_os_str(), ".new");
    let _ = std::fs::remove_file(&beside);
    std::os::unix::fs::symlink(format!("../{TIMER}"), &beside)?;
    std::fs::rename(&beside, wants)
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
fn point_indicator(cx: &Cx, program: &str) -> Result {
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
