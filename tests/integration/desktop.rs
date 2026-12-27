use super::*;

const SERVICE: &str = "home/.config/systemd/user/system-manager-notify.service";

const TIMER: &str = "home/.config/systemd/user/system-manager-notify.timer";

const WANTS: &str = "home/.config/systemd/user/timers.target.wants/system-manager-notify.timer";

const ENTRY: &str = "home/.local/share/applications/system-manager.desktop";

const ICON: &str = "home/.local/share/icons/hicolor/scalable/apps/system-manager.svg";

const SYMBOLIC: &str = "home/.local/share/icons/hicolor/symbolic/apps/system-manager-symbolic.svg";

/// What `desktop apply` lays out for a program, once it did.
fn laid_out(sandbox: &Sandbox, program: &str) -> Vec<(String, String)> {
    let about = "[Unit]\nDescription=Announce system updates\n";
    let service = format!(
        "{about}ConditionFileIsExecutable={program}\n\n[Service]\nType=oneshot\n\
         ExecStart=\"{program}\" notify --new\n"
    );
    let timer = format!(
        "{about}\n[Timer]\nOnStartupSec=2min\nOnUnitActiveSec=1h\n\n[Install]\n\
         WantedBy=timers.target\n"
    );
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=System Manager\nIcon=system-manager\n\
         Exec=\"{program}\" --window\nTerminal=false\nCategories=System;\n\
         StartupWMClass=system-manager\nSingleMainWindow=true\n\
         X-GNOME-UsesNotifications=true\n\
         Comment=Update, maintain and repair Arch Linux\n\
         Comment[de]=Arch Linux aktualisieren, pflegen und reparieren\n\
         Keywords=update;upgrade;package;pacman;AUR;Flatpak;mirror;clean-up;\n\
         Keywords[de]=Update;Aktualisierung;Paket;Pacman;AUR;Flatpak;Spiegelserver;Bereinigung;\n"
    );
    // Which languages there are besides German follows `po/`.
    let written = std::fs::read_to_string(sandbox.dir.join(ENTRY)).unwrap();
    let mut lines: Vec<&str> = written.split_inclusive('\n').collect();
    lines.retain(|line| !line.contains("]=") || line.contains("[de]="));
    assert_eq!(lines.concat(), entry);
    let icon = include_str!("../../assets/desktop-icon.svg");
    let symbolic = include_str!("../../assets/desktop-icon-symbolic.svg");
    [
        (SERVICE, &*service),
        (TIMER, &*timer),
        (WANTS, "-> ../system-manager-notify.timer"),
        (ENTRY, &*written),
        (ICON, icon),
        (SYMBOLIC, symbolic),
    ]
    .map(|(name, held)| (name.to_string(), held.to_string()))
    .to_vec()
}

fn closed(id: &str) -> String {
    format!(
        "busctl --user --timeout=5s call org.freedesktop.Notifications \
         /org/freedesktop/Notifications org.freedesktop.Notifications CloseNotification u {id}"
    )
}

const THEME: &str = "home/.local/share/icons/hicolor";

/// Sets the time a file of the sandbox was changed to long ago, and tells whether it still is.
fn aged(sandbox: &Sandbox, name: &str, set: bool) -> bool {
    let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let file = std::fs::File::open(sandbox.dir.join(name)).unwrap();
    if set {
        file.set_modified(long_ago).unwrap();
    }
    file.metadata().unwrap().modified().unwrap() == long_ago
}

#[test]
fn the_menu_entry_and_the_timer_follow_the_program() {
    let sandbox = Sandbox::new("desktop-apply");
    let program = "/opt/my tools/system-manager";
    let timer = "system-manager-notify.timer";
    let (reload, known, start, stop) = (
        "daemon-reload",
        &*format!("cat {timer}"),
        &*format!("start {timer}"),
        &*format!("stop {timer}"),
    );
    sandbox.stand_in("systemctl", "exit 0");
    let fresh = || sandbox.restore(&[]);

    let hourly = [program, "on", "hourly", "off"];
    fresh();
    let first = sandbox.op_of("desktop apply", &hourly, &[]);
    assert_eq!(first.events, NONE);
    assert_eq!((first.code, &*first.out), (Some(0), ""));
    assert_eq!(
        first.calls,
        systemctl(&["show-environment", reload, known, start])
    );
    let installed = laid_out(&sandbox, program);
    assert_eq!(sandbox.tree(), installed);

    // A start that changes nothing touches nothing.
    aged(&sandbox, THEME, true);
    let again = sandbox.op_of("desktop apply", &hourly, &[]);
    assert_eq!((again.code, &*again.out), (Some(0), ""));
    assert_eq!(again.events, NONE);
    assert_eq!(again.calls, systemctl(&["show-environment", known, start]));
    assert_eq!(sandbox.tree(), installed);
    assert!(aged(&sandbox, THEME, false));

    // What differs is replaced, a link that leads elsewhere too.
    let stale = || {
        sandbox.restore(&installed);
        for name in [SERVICE, ENTRY, SYMBOLIC] {
            sandbox.file(name, "stale");
        }
        std::fs::remove_file(sandbox.dir.join(WANTS)).unwrap();
        std::os::unix::fs::symlink("/elsewhere", sandbox.dir.join(WANTS)).unwrap();
        aged(&sandbox, THEME, true);
    };
    stale();
    let renewed = sandbox.op_of("desktop apply", &hourly, &[]);
    assert_eq!((renewed.code, &*renewed.out), (Some(0), ""));
    assert_eq!(renewed.events, NONE);
    assert_eq!(
        renewed.calls,
        systemctl(&["show-environment", reload, known, start])
    );
    assert_eq!(sandbox.tree(), installed);
    assert!(!aged(&sandbox, THEME, false));

    let other = || {
        sandbox.restore(&installed);
        aged(&sandbox, THEME, true);
    };
    // The program itself keeps to a longer interval.
    for interval in ["daily", "weekly"] {
        other();
        let slower = sandbox.op_of("desktop apply", &[program, "on", interval, "off"], &[]);
        assert_eq!((slower.code, &*slower.out), (Some(0), ""));
        assert_eq!(slower.events, NONE);
        assert_eq!(slower.calls, systemctl(&["show-environment", known, start]));
        assert_eq!(sandbox.tree(), installed, "{interval}");
        assert!(aged(&sandbox, THEME, false));
    }

    let off = [program, "off", "off", "off"];
    other();
    let removed = sandbox.op_of("desktop apply", &off, &[]);
    assert_eq!(removed.out, "");
    assert_eq!(removed.events, NONE);
    assert_eq!(removed.code, Some(0));
    assert_eq!(
        removed.calls,
        systemctl(&["show-environment", known, stop, "show-environment", reload])
    );
    assert_eq!(sandbox.tree(), []);
    assert!(!aged(&sandbox, THEME, false));

    // Without its icons the theme stays as it is.
    let drawn = || {
        sandbox.restore(&installed[..4]);
        std::fs::create_dir_all(sandbox.dir.join(THEME)).unwrap();
        aged(&sandbox, THEME, true);
    };
    drawn();
    let cleared = sandbox.op_of("desktop apply", &off, &[]);
    assert_eq!((cleared.code, &*cleared.out), (Some(0), ""));
    assert_eq!(cleared.events, NONE);
    assert_eq!(
        cleared.calls,
        [
            "systemctl --user show-environment",
            "systemctl --user cat system-manager-notify.timer",
            "systemctl --user stop system-manager-notify.timer",
            "systemctl --user show-environment",
            "systemctl --user daemon-reload"
        ]
    );
    assert_eq!(sandbox.tree(), []);
    assert!(aged(&sandbox, THEME, false));
    let one = || {
        sandbox.restore(&installed[5..]);
        aged(&sandbox, THEME, true);
    };
    one();
    let nothing = sandbox.op_of("desktop apply", &off, &[]);
    assert_eq!((nothing.code, &*nothing.out), (Some(0), ""));
    assert_eq!(nothing.events, NONE);
    assert_eq!(nothing.calls, NONE);
    assert_eq!((nothing.calls.len(), sandbox.tree().len()), (0, 0));
    assert!(!aged(&sandbox, THEME, false));

    let entry_only = [program, "on", "off", "off"];
    fresh();
    let kept = sandbox.op_of("desktop apply", &entry_only, &[]);
    assert_eq!(kept.calls, NONE);
    assert_eq!((kept.code, &*kept.out), (Some(0), ""));
    assert_eq!(kept.events, NONE);
    assert_eq!(sandbox.tree(), installed[3..]);
    let timer_only = [program, "off", "hourly", "off"];
    fresh();
    let timed = sandbox.op_of("desktop apply", &timer_only, &[]);
    assert_eq!((timed.code, &*timed.out), (Some(0), ""));
    assert_eq!(timed.events, NONE);
    assert_eq!(
        timed.calls,
        [
            "systemctl --user show-environment",
            "systemctl --user daemon-reload",
            "systemctl --user cat system-manager-notify.timer",
            "systemctl --user start system-manager-notify.timer"
        ]
    );
    assert_eq!(sandbox.tree(), installed[..3]);
}

#[test]
fn the_timer_waits_for_a_service_manager_that_reads_it() {
    let sandbox = Sandbox::new("desktop-manager");
    let program = "/opt/system-manager";
    let timer = "system-manager-notify.timer";
    let known = &*format!("cat {timer}");
    let fresh = || sandbox.restore(&[]);
    let (on, off) = (
        [program, "on", "hourly", "off"],
        [program, "on", "off", "off"],
    );

    // In an installer's chroot no service manager answers.
    sandbox.stand_in("systemctl", "exit 1");
    fresh();
    let alone = sandbox.op_of("desktop apply", &on, &[]);
    assert_eq!(alone.out, "");
    assert_eq!(alone.events, NONE);
    assert_eq!(alone.code, Some(0));
    assert_eq!(alone.calls, systemctl(&["show-environment"]));
    let installed = laid_out(&sandbox, program);
    let there = || sandbox.restore(&installed);
    assert_eq!(sandbox.tree(), installed);
    there();
    let alone = sandbox.op_of("desktop apply", &off, &[]);
    assert_eq!((alone.code, &*alone.out), (Some(0), ""));
    assert_eq!(alone.events, NONE);
    assert_eq!(
        alone.calls,
        systemctl(&["show-environment", "show-environment"])
    );
    assert_eq!(sandbox.tree(), installed[3..]);

    // A throwaway configuration lies where the manager does not look.
    sandbox.stand_in("systemctl", r#"if [ "$2" = cat ]; then exit 1; fi"#);
    fresh();
    let unread = sandbox.op_of("desktop apply", &on, &[]);
    assert_eq!((unread.code, &*unread.out), (Some(0), ""));
    assert_eq!(unread.events, NONE);
    assert_eq!(
        unread.calls,
        systemctl(&["show-environment", "daemon-reload", known])
    );
    assert_eq!(sandbox.tree(), installed);
    there();
    let unread = sandbox.op_of("desktop apply", &off, &[]);
    assert_eq!((unread.code, &*unread.out), (Some(0), ""));
    assert_eq!(unread.events, NONE);
    assert_eq!(
        unread.calls,
        systemctl(&[
            "show-environment",
            known,
            "show-environment",
            "daemon-reload"
        ])
    );
    assert_eq!(sandbox.tree(), installed[3..]);

    let (start, stop) = (&*format!("start {timer}"), &*format!("stop {timer}"));
    let env = "show-environment";
    for (failing, state, args, calls, left) in [
        (
            "daemon-reload",
            &fresh as &dyn Fn(),
            on,
            &[env, "daemon-reload"][..],
            &installed[..],
        ),
        ("start", &there, on, &[env, known, start], &installed),
        ("stop", &there, off, &[env, known, stop], &installed),
        (
            "daemon-reload",
            &there,
            off,
            &[env, known, stop, env, "daemon-reload"],
            &installed[3..],
        ),
    ] {
        let fails = format!(r#"if [ "$2" = {failing} ]; then exit 5; fi"#);
        sandbox.stand_in("systemctl", &fails);
        state();
        let failed = sandbox.op_of("desktop apply", &args, &[]);
        assert_eq!(failed.out, "");
        assert_eq!(
            (failed.code, &failed.events[..]),
            (Some(1), &["fail\t5".to_string()][..]),
            "{failing}"
        );
        assert_eq!(failed.calls, systemctl(calls), "{failing}");
        assert_eq!(sandbox.tree(), left, "{failing}");
    }
}

#[test]
fn the_menu_entry_takes_no_program_it_could_not_quote() {
    let sandbox = Sandbox::new("desktop-refused");
    sandbox.stand_in("systemctl", "exit 0");
    for unusable in ["/opt/a\"b", "/opt/a\\b", "/opt/a`b", "/opt/a$b", "/opt/a%b"] {
        let args = [unusable, "on", "hourly", "on"];
        let refused = sandbox.op_of("desktop apply", &args, &[]);
        assert_eq!(sandbox.tree(), []);
        assert_eq!((refused.code, &*refused.out), (Some(10), ""), "{unusable}");
        assert!(refused.calls.is_empty() && refused.events.is_empty());
    }
    let args = ["/opt/system-manager", "on", "monthly", "off"];
    let unknown = sandbox.op_of("desktop apply", &args, &[]);
    assert_eq!(unknown.out, "");
    assert_eq!(unknown.calls, NONE);
    assert_eq!(
        (unknown.code, &unknown.events[..]),
        (Some(1), &["fail\t1".to_string()][..])
    );
    assert_eq!((unknown.calls.len(), sandbox.tree().len()), (0, 0));
}

#[test]
fn the_menu_entry_and_the_timer_lie_where_the_session_keeps_them() {
    let sandbox = Sandbox::new("desktop-xdg");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("systemctl", "exit 1");
    let (data, config) = (format!("{dir}/home/data/"), format!("{dir}/home/config"));
    let env = [("XDG_DATA_HOME", &*data), ("XDG_CONFIG_HOME", &*config)];
    let args = ["/opt/system-manager", "on", "daily", "off"];
    sandbox.restore(&[]);
    let moved = sandbox.op_of("desktop apply", &args, &env);
    assert_eq!(moved.out, "");
    assert_eq!(moved.events, NONE);
    assert_eq!(moved.calls, ["systemctl --user show-environment"]);
    assert_eq!(moved.code, Some(0));
    let names: Vec<String> = sandbox.tree().into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        names,
        [
            "home/config/systemd/user/system-manager-notify.service",
            "home/config/systemd/user/system-manager-notify.timer",
            "home/config/systemd/user/timers.target.wants/system-manager-notify.timer",
            "home/data/applications/system-manager.desktop",
            "home/data/icons/hicolor/scalable/apps/system-manager.svg",
            "home/data/icons/hicolor/symbolic/apps/system-manager-symbolic.svg",
        ]
    );
}

/// GSettings that keeps what it is set to in the sandbox.
const GSETTINGS: &str = r#"kept="${0%/bin/*}/settings"
/usr/bin/mkdir -p "$kept"
case "$3" in
    set) printf '%s\n' "$6" >"$kept/$5" ;;
    get) /usr/bin/cat "$kept/$5" ;;
esac"#;

#[test]
fn the_update_indicator_is_pointed_at_the_program() {
    let sandbox = Sandbox::new("desktop-indicator");
    let dir = sandbox.dir.display().to_string();
    let program = "/opt/my tools/system-manager";
    let args = [program, "off", "off", "on"];
    sandbox.stand_in("gsettings", GSETTINGS);
    sandbox.stand_in("dbus-run-session", r#"shift; exec "$@""#);
    let missing = sandbox.op_of("desktop apply", &args, &[]);
    assert_eq!(missing.out, "");
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        (missing.code, &missing.events[..]),
        (Some(1), &["fail\t1".to_string()][..])
    );
    assert!(missing.calls.is_empty(), "{:?}", missing.calls);

    sandbox.file(&format!("{EXTENSION}/metadata.json"), "{}");
    let schema = format!("gsettings --schemadir {dir}/{EXTENSION}/schemas");
    let schema = |verb: &str, key: &str| {
        format!("{schema} {verb} org.gnome.shell.extensions.arch-update {key}")
    };
    let commands = [
        ("check-cmd", "check"),
        ("update-cmd", "--window upgrade"),
        ("package-manager", "--window"),
    ];
    // A command that differs is set and read back.
    let pointed = |value: &dyn Fn(&str) -> String| -> Vec<String> {
        let set = |(key, arguments): &(&str, &str)| {
            let set = format!("{} {}", schema("set", key), value(arguments));
            [schema("get", key), set, schema("get", key)]
        };
        commands.iter().flat_map(set).collect()
    };
    let direct = pointed(&|arguments| format!("'\"{program}\" {arguments}'"));
    let kept: Vec<String> = commands.iter().map(|(key, _)| schema("get", key)).collect();

    let files = sandbox.tree();

    // In an installer's chroot no session bus answers.
    let private = sandbox.op_of("desktop apply", &args, &[]);
    assert_eq!(sandbox.tree(), files);
    assert_eq!(private.events, NONE);
    assert_eq!((private.code, &*private.out), (Some(0), ""));
    let through: Vec<String> = direct
        .iter()
        .flat_map(|call| [format!("dbus-run-session -- {call}"), call.clone()])
        .collect();
    assert_eq!(private.calls, through);
    assert_eq!(
        std::fs::read_to_string(sandbox.dir.join("settings/update-cmd")).unwrap(),
        "'\"/opt/my tools/system-manager\" --window upgrade'\n"
    );

    let bus = [("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nowhere")];
    let session = sandbox.op_of("desktop apply", &args, &bus);
    assert_eq!(sandbox.tree(), files);
    assert_eq!((session.code, &*session.out), (Some(0), ""));
    assert_eq!(session.events, NONE);
    assert_eq!(session.calls, kept);
    let empty = [("DBUS_SESSION_BUS_ADDRESS", "")];
    let unnamed = sandbox.op_of("desktop apply", &args, &empty);
    assert_eq!((unnamed.code, &*unnamed.out), (Some(0), ""));
    assert_eq!(unnamed.events, NONE);
    let through: Vec<String> = kept
        .iter()
        .flat_map(|call| [format!("dbus-run-session -- {call}"), call.clone()])
        .collect();
    assert_eq!(unnamed.calls, through);
    assert_eq!(sandbox.tree(), files);
    let _socket = std::os::unix::net::UnixListener::bind(sandbox.dir.join("runtime/bus")).unwrap();
    let found = sandbox.op_of("desktop apply", &args, &[]);
    assert_eq!((found.code, &*found.out), (Some(0), ""));
    assert_eq!(found.events, NONE);
    assert_eq!(found.calls, kept);
    assert_eq!(sandbox.tree(), files);

    // GSettings prints a string that holds a single quote in double ones.
    let quoted = ["/opt/it's/system-manager", "off", "off", "on"];
    let single = sandbox.op_of("desktop apply", &quoted, &[]);
    assert_eq!(single.out, "");
    assert_eq!(single.events, NONE);
    assert_eq!(single.code, Some(0));
    let doubled = pointed(&|arguments| format!(r#""\"/opt/it's/system-manager\" {arguments}""#));
    assert_eq!(single.calls, doubled);
    assert_eq!(sandbox.tree(), files);

    let other = GSETTINGS.replace(r#"/usr/bin/cat "$kept/$5""#, "echo \"'other'\"");
    sandbox.stand_in("gsettings", &other);
    let unset = sandbox.op_of("desktop apply", &args, &[]);
    assert_eq!(unset.out, "");
    assert_eq!((unset.code, &unset.events[..]), (Some(13), &[][..]));
    assert_eq!(unset.calls, direct[..3]);
    assert_eq!(sandbox.tree(), files);
    sandbox.stand_in("gsettings", r#"if [ "$3" = get ]; then exit 1; fi"#);
    let unread = sandbox.op_of("desktop apply", &args, &[]);
    assert_eq!(unread.out, "");
    assert_eq!(unread.events, NONE);
    assert_eq!((unread.code, &unread.calls[..]), (Some(13), &direct[..3]));
    assert_eq!(sandbox.tree(), files);
    sandbox.stand_in("gsettings", "exit 2");
    let failed = sandbox.op_of("desktop apply", &args, &[]);
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
    assert_eq!(failed.events, ["fail\t2"]);
    assert_eq!(failed.calls, direct[..2]);
    assert_eq!(sandbox.tree(), files);
}

/// The session bus with a notification server on it, which closes what it is asked to.
const SERVER: &str = r#"case "$*" in
    *GetId) echo 's "bus1"' ;;
    *GetNameOwner*) echo 's ":1.42"' ;;
esac"#;

/// What asks the session bus for the notification server as it runs now.
const ASKED: [&str; 2] = [
    "busctl --user --timeout=5s call org.freedesktop.DBus /org/freedesktop/DBus \
     org.freedesktop.DBus GetId",
    "busctl --user --timeout=5s call org.freedesktop.DBus /org/freedesktop/DBus \
     org.freedesktop.DBus GetNameOwner s org.freedesktop.Notifications",
];

#[test]
fn a_notification_tells_its_handle_and_what_was_chosen() {
    let sandbox = Sandbox::new("desktop-notify");
    sandbox.stand_in("busctl", SERVER);
    let sent = |button: &str| {
        format!(
            "timeout 60 notify-send --app-name=System Manager \
             --icon=/usr/share/pixmaps/archlinux-logo.svg \
             --hint=string:desktop-entry:system-manager --wait {button}--id-fd=4 -- \
             System update 3 updates available."
        )
    };
    let notify = |button: &str| {
        let args = ["System update", "3 updates available.", button, "60"];
        let outcome = sandbox.op_of("desktop notify", &args, &[]);
        assert_eq!(sandbox.tree(), []);
        outcome
    };
    let button = sent("--action=default=Update --action=open=Update ");
    let usual = [ASKED[0], ASKED[1], &button];
    let shown = |id: u32| json!({"Shown": format!("bus1 :1.42 {id}")});
    let chosen = |action: &str| json!({"Chosen": action});
    let open = chosen("open");

    sandbox.stand_in("timeout", "echo 17 >&4; echo open");
    let opened = notify("Update");
    assert_eq!(
        (opened.code, told(&opened.out)),
        (Some(0), vec![shown(17), open.clone()])
    );
    assert_eq!(opened.calls, usual);
    assert_eq!(opened.events, NONE);
    let plain = notify("");
    assert_eq!(
        (plain.code, told(&plain.out)),
        (Some(0), vec![shown(17), open.clone()])
    );
    assert_eq!(plain.calls, [ASKED[0], ASKED[1], &sent("")]);
    assert_eq!(plain.events, NONE);

    sandbox.stand_in("timeout", "echo ' 18 ' >&4; exit 124");
    let standing = notify("Update");
    assert_eq!(
        (standing.code, told(&standing.out)),
        (Some(0), vec![shown(18), json!("Standing")])
    );
    assert_eq!(standing.calls, usual);
    assert_eq!(standing.events, NONE);

    // Each line of what the desktop answers is a choice, the last also without its end.
    sandbox.stand_in("timeout", r"printf 'open\n  spaced\t\n\nlast'");
    let several = notify("Update");
    assert_eq!(
        told(&several.out),
        [&open, &chosen("spaced"), &chosen(""), &chosen("last")].map(Value::clone)
    );
    assert_eq!(
        (several.code, &several.calls[..]),
        (Some(0), &usual.map(str::to_string)[..])
    );
    assert_eq!(several.events, NONE);
    // An outcome that shows no handle and fails nothing, with what was chosen.
    let chose = |outcome: Outcome, chosen: &[&Value], why: &str| {
        let answered: Vec<Value> = chosen.iter().map(|value| (*value).clone()).collect();
        assert_eq!(
            (outcome.code, told(&outcome.out)),
            (Some(0), answered),
            "{why}"
        );
        assert_eq!(outcome.events, NONE, "{why}");
        outcome.calls
    };
    sandbox.stand_in("timeout", r"printf 'open\n \t'");
    assert_eq!(chose(notify("Update"), &[&open], "blank"), usual);
    sandbox.stand_in("timeout", "exit 0");
    assert_eq!(chose(notify("Update"), &[], "nothing"), usual);

    for no_id in ["echo soon >&4", "echo 1a >&4", "echo >&4"] {
        sandbox.stand_in("timeout", &format!("{no_id}; echo open"));
        assert_eq!(chose(notify("Update"), &[&open], no_id), usual);
    }

    sandbox.stand_in("timeout", "echo 19 >&4; echo open; exit 1");
    let failed = notify("Update");
    assert_eq!(
        (failed.code, told(&failed.out), &failed.events[..]),
        (Some(1), vec![shown(19)], &["fail\t1".to_string()][..])
    );
    assert_eq!(failed.calls, usual);

    // Without a server to name, the id names nothing.
    sandbox.stand_in("timeout", "echo 17 >&4; echo open");
    sandbox.stand_in(
        "busctl",
        r#"case "$*" in *GetNameOwner*) exit 1 ;; esac; echo 's "bus1"'"#,
    );
    let unnamed = notify("Update");
    assert_eq!(chose(unnamed, &[&open], "no server"), usual);
    sandbox.stand_in("busctl", "exit 1");
    let unreached = chose(notify("Update"), &[&open], "no bus");
    assert_eq!(unreached, [ASKED[0], &button]);
}

#[test]
fn a_notification_takes_the_place_of_the_one_standing() {
    let sandbox = Sandbox::new("desktop-replace");
    sandbox.stand_in("busctl", SERVER);
    sandbox.stand_in("timeout", "echo 17 >&4; exit 124");
    let notify = |handle: &str| {
        let args = ["Title", "Text", "", "5", handle];
        let outcome = sandbox.op_of("desktop notify", &args, &[]);
        assert_eq!((outcome.code, &outcome.events[..]), (Some(0), &[][..]));
        assert_eq!(sandbox.tree(), []);
        outcome
    };
    let standing = [json!({"Shown": "bus1 :1.42 17"}), json!("Standing")];
    let sent = "timeout 5 notify-send --app-name=System Manager \
                --icon=/usr/share/pixmaps/archlinux-logo.svg \
                --hint=string:desktop-entry:system-manager --wait --id-fd=4 -- Title Text";

    let replaced = notify("bus1 :1.42 16");
    assert_eq!(told(&replaced.out), standing);
    assert_eq!(
        replaced.calls,
        [ASKED[0], ASKED[1], &closed("16"), ASKED[0], ASKED[1], sent]
    );
    // An id names a notification only for the server that gave it.
    for gone in ["bus1 :1.7 16", "bus0 :1.42 16", "16"] {
        let fresh = notify(gone);
        assert_eq!(fresh.calls, [ASKED[0], ASKED[1], ASKED[0], ASKED[1], sent]);
        assert_eq!(told(&fresh.out), standing, "{gone}");
    }
    let first = notify("");
    assert_eq!(first.calls, [ASKED[0], ASKED[1], sent]);
    assert_eq!(told(&first.out), standing);

    // The specification answers the close of one already gone with an error, and whatever
    // the call prints is no part of the answer.
    let refuses =
        format!("{SERVER}\ncase \"$*\" in *CloseNotification*) echo gone; exit 1 ;; esac");
    sandbox.stand_in("busctl", &refuses);
    let after = notify("bus1 :1.42 16");
    assert_eq!((after.code, told(&after.out)), (Some(0), standing.to_vec()));
    let shell = closed("16").replacen("org.freedesktop.Notifications", "org.gnome.Shell", 1);
    let calls = [&replaced.calls[..3], &[shell], &replaced.calls[3..]].concat();
    assert_eq!(after.calls, calls);
}

#[test]
fn a_notification_tells_its_handle_while_it_still_waits() {
    use std::io::{BufRead, Read};
    let sandbox = Sandbox::new("desktop-shown");
    sandbox.stand_in("busctl", SERVER);
    let waits = r#"echo 17 >&4
        for _ in {1..400}; do
            if [ -e "${0%/bin/*}/seen" ]; then echo seen; exit 0; fi
            /usr/bin/sleep 0.05
        done
        echo unseen"#;
    sandbox.stand_in("timeout", waits);
    // As a query starts it: with nothing on fd 4 and 5.
    let query = [
        "/usr/bin/bash",
        "-c",
        r#"exec "$@" 4<&- 5<&-"#,
        "_",
        PROGRAM,
    ];
    let notify = ["op", "desktop", "notify", "Title", "Text", "", "5"];
    let command: Vec<String> = query.iter().chain(&notify).map(|w| w.to_string()).collect();
    let mut shown = sandbox
        .command(&command, &[], "")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = std::io::BufReader::new(shown.stdout.take().unwrap());
    let mut handle = String::new();
    out.read_line(&mut handle).unwrap();
    assert_eq!(handle, "{\"Shown\":\"bus1 :1.42 17\"}\n");
    sandbox.file("seen", "");
    let mut chosen = String::new();
    out.read_to_string(&mut chosen).unwrap();
    assert_eq!(chosen, "{\"Chosen\":\"seen\"}\n");
    assert_eq!(shown.wait().unwrap().code(), Some(0));
}

#[test]
fn a_standing_notification_is_closed_where_its_server_still_runs() {
    let sandbox = Sandbox::new("desktop-close");
    sandbox.stand_in("busctl", SERVER);
    let close = |handle: &[&str]| {
        let outcome = sandbox.op_of("desktop close", handle, &[]);
        assert_eq!((&*outcome.out, sandbox.tree().len()), ("", 0));
        outcome
    };
    let standing = close(&["bus1 :1.42 16"]);
    assert_eq!((standing.code, &*standing.out), (Some(0), ""));
    assert_eq!(standing.calls, [ASKED[0], ASKED[1], &closed("16")]);
    assert_eq!(standing.events, NONE);
    let other = close(&["bus1 :1.7 16"]);
    assert_eq!((other.code, &other.events[..]), (Some(0), &[][..]));
    assert_eq!(other.calls, ASKED);
    for none in [&[""][..], &[]] {
        let none = close(none);
        assert_eq!(
            (none.code, none.calls.len(), none.events.len()),
            (Some(0), 0, 0)
        );
    }

    sandbox.stand_in("busctl", r#"case "$*" in *GetId) exit 1 ;; esac"#);
    let unreached = close(&["bus1 :1.42 16"]);
    assert_eq!((unreached.code, &unreached.events[..]), (Some(0), &[][..]));
    assert_eq!(unreached.calls, ASKED[..1]);
    let refuses = format!("{SERVER}\ncase \"$*\" in *CloseNotification*) exit 1 ;; esac");
    sandbox.stand_in("busctl", &refuses);
    let failed = close(&["bus1 :1.42 16"]);
    assert_eq!(
        (failed.code, &failed.events[..]),
        (Some(1), &["fail\t1".to_string()][..])
    );
    // GNOME closes one only for the program that showed it, but its shell for every program.
    let shell = closed("16").replacen("org.freedesktop.Notifications", "org.gnome.Shell", 1);
    let both = [&standing.calls[..], &[shell]].concat();
    assert_eq!(failed.calls, both);
    let refuses =
        format!("{SERVER}\ncase \"$*\" in *'call org.freedesktop.Notifications'*) exit 1 ;; esac");
    sandbox.stand_in("busctl", &refuses);
    let shown_by_another = close(&["bus1 :1.42 16"]);
    assert_eq!(shown_by_another.code, Some(0));
    assert_eq!(shown_by_another.calls, both);
}

#[test]
fn a_connection_is_metered_only_where_the_portal_says_so() {
    let sandbox = Sandbox::new("desktop-metered");
    let asked = "busctl --user --timeout=5s call org.freedesktop.portal.Desktop \
                 /org/freedesktop/portal/desktop org.freedesktop.portal.NetworkMonitor GetMetered";
    for (answer, metered) in [
        ("echo 'b true'", "true"),
        ("echo 'b false'", "false"),
        ("exit 1", "false"),
        ("echo 'b true'; exit 1", "false"),
    ] {
        sandbox.stand_in("busctl", answer);
        let told = sandbox.op("desktop metered", &[]);
        assert_eq!((told.code, told.out.trim_end()), (Some(0), metered));
        assert_eq!(told.calls, [asked]);
        assert_eq!(told.events, NONE);
    }
}

#[test]
fn the_manager_opens_as_a_unit_of_its_own() {
    let sandbox = Sandbox::new("desktop-open");
    sandbox.stand_in("systemd-run", "exit 0");
    let args = ["/opt/my tools/system-manager", "upgrade"];
    let opened = sandbox.op_of("desktop open", &args, &[]);
    assert_eq!(opened.out, "");
    assert_eq!(opened.events, NONE);
    assert_eq!(sandbox.tree(), []);
    assert_eq!(opened.code, Some(0));
    assert_eq!(
        opened.calls,
        ["systemd-run --user --collect --quiet -- /opt/my tools/system-manager upgrade"]
    );
    sandbox.stand_in("systemd-run", "exit 3");
    let failed = sandbox.op("desktop open /opt/sm", &[]);
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
    assert_eq!(
        failed.calls,
        ["systemd-run --user --collect --quiet -- /opt/sm"]
    );
    assert_eq!(failed.events, ["fail\t3"]);
}

#[test]
fn the_extension_comes_and_goes_through_the_running_shell() {
    let sandbox = Sandbox::new("desktop-extension");
    let dir = sandbox.dir.display().to_string();
    let traced = [("terminal", "off")];
    let install = "busctl --user --timeout=300s call org.gnome.Shell /org/gnome/Shell \
                   org.gnome.Shell.Extensions InstallRemoteExtension s arch-update@RaphaelRochet";
    sandbox.stand_in("busctl", r#"echo 's "successful"'"#);
    let installed = sandbox.op("desktop extension-install", &traced);
    assert_eq!((installed.code, &*installed.out), (Some(0), ""));
    assert_eq!(installed.calls, [install]);
    assert_eq!(installed.events, [format!("cmd\t{install}")]);
    for refused in [
        r#"echo 's "cancelled"'"#,
        r#"echo 's "successful"'; exit 1"#,
        "exit 1",
    ] {
        sandbox.stand_in("busctl", refused);
        let refused = sandbox.op("desktop extension-install", &[]);
        assert_eq!(refused.out, "");
        assert_eq!(refused.events, NONE);
        assert_eq!(
            refused.calls,
            [
                "busctl --user --timeout=300s call org.gnome.Shell /org/gnome/Shell org.gnome.Shell.Extensions InstallRemoteExtension s arch-update@RaphaelRochet"
            ]
        );
        assert_eq!((refused.code, refused.events.len()), (Some(11), 0));
    }

    for tool in ["gsettings", "gnome-extensions"] {
        sandbox.stand_in(tool, "exit 0");
    }
    let absent = sandbox.op("desktop extension-remove", &[]);
    assert_eq!(absent.out, "");
    assert_eq!(absent.events, NONE);
    assert_eq!(absent.calls, NONE);
    assert_eq!((absent.code, absent.calls.len()), (Some(0), 0));
    // One a package installed stays, and this user's is found before it.
    sandbox.file(&format!("{PACKAGED}/metadata.json"), "{}");
    let kept = sandbox.op("desktop extension-remove", &traced);
    assert_eq!((kept.code, &*kept.out), (Some(12), ""));
    assert_eq!(kept.calls, NONE);
    assert_eq!(kept.events, NONE);
    sandbox.file(&format!("{EXTENSION}/metadata.json"), "{}");
    let removed = sandbox.op("desktop extension-remove", &traced);
    assert_eq!(removed.out, "");
    assert_eq!(removed.code, Some(0));
    let ran = [
        format!(
            "gsettings --schemadir {dir}/{EXTENSION}/schemas reset-recursively \
             org.gnome.shell.extensions.arch-update"
        ),
        "gnome-extensions disable arch-update@RaphaelRochet".to_string(),
        "gnome-extensions uninstall arch-update@RaphaelRochet".to_string(),
    ];
    assert_eq!(removed.calls, ran);
    assert_eq!(
        removed.events,
        ran.clone().map(|call| format!("cmd\t{call}"))
    );

    // The data of this user as the session names them, with a slash at the end.
    let data = format!("{dir}/home/.local/share/");
    let named = sandbox.op("desktop extension-remove", &[("XDG_DATA_HOME", &data)]);
    assert_eq!((named.code, &*named.out), (Some(0), ""));
    assert_eq!(named.events, NONE);
    assert_eq!(
        named.calls[0],
        ran[0].replace("share/gnome-shell", "share//gnome-shell")
    );
    assert_eq!(named.calls[1..], ran[1..]);

    sandbox.stand_in(
        "gnome-extensions",
        r#"if [ "$1" = disable ]; then exit 4; fi"#,
    );
    let failed = sandbox.op("desktop extension-remove", &[]);
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
    assert_eq!(failed.events, ["fail\t4"]);
    assert_eq!(failed.calls, ran[..2]);
    sandbox.stand_in("gsettings", "exit 5");
    let failed = sandbox.op("desktop extension-remove", &[]);
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
    assert_eq!(failed.events, ["fail\t5"]);
    assert_eq!(failed.calls, ran[..1]);
}
