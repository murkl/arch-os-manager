use super::*;

#[test]
fn the_state_of_the_system_names_the_desktop_of_the_session() {
    let sandbox = Sandbox::new("system-state");
    sandbox.stand_in("pacman", "echo 'pacman 7.1.0-2'");
    let read = |file: &str| std::fs::read_to_string(file).unwrap();
    let (hostname, kernel) = (
        read("/proc/sys/kernel/hostname"),
        read("/proc/sys/kernel/osrelease"),
    );
    let stat = read("/proc/stat");
    let booted = stat.lines().find_map(|line| line.strip_prefix("btime "));
    let booted: i64 = booted.unwrap().trim().parse().unwrap();
    // The one answer, without the pending restart, which is the machine's own.
    let state = |outcome: &Outcome| {
        let mut state = match &told(&outcome.out)[..] {
            [state] => state.clone(),
            _ => panic!("{}", outcome.out),
        };
        let pending = state.as_object_mut().unwrap().remove("reboot");
        assert!(pending.unwrap().is_boolean(), "{}", outcome.out);
        let unfinished = state.as_object_mut().unwrap().remove("unfinished");
        assert_eq!(unfinished, Some(json!(false)), "{}", outcome.out);
        state
    };
    let with = |desktop: Option<&str>, session: Option<&str>| {
        json!({
            "hostname": hostname.trim_end(),
            "kernel": kernel.trim_end(),
            "booted": booted,
            "pacman": "7.1.0-2",
            "desktop": desktop,
            "session": session,
        })
    };
    let plain = sandbox.op("system state", &[]);
    assert_eq!(plain.events, NONE);
    assert_eq!(plain.calls, ["pacman -Q pacman"]);
    assert_eq!(plain.code, Some(0));
    assert_eq!(state(&plain), with(None, None));

    let gnome = [
        ("XDG_CURRENT_DESKTOP", "GNOME"),
        ("XDG_SESSION_TYPE", "wayland"),
    ];
    let without = sandbox.op("system state", &gnome);
    assert_eq!(without.code, Some(0));
    assert_eq!(without.events, NONE);
    assert_eq!(without.calls, ["pacman -Q pacman"]);
    assert_eq!(state(&without), with(Some("GNOME"), Some("wayland")));
    sandbox.stand_in("gnome-shell", "echo 'GNOME Shell 49.2'");
    let versioned = sandbox.op("system state", &gnome);
    assert_eq!(versioned.code, Some(0));
    assert_eq!(versioned.events, NONE);
    assert_eq!(
        versioned.calls,
        ["pacman -Q pacman", "gnome-shell --version"]
    );
    assert_eq!(state(&versioned), with(Some("GNOME 49.2"), Some("wayland")));
    let other = sandbox.op("system state", &[("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")]);
    assert_eq!(other.code, Some(0));
    assert_eq!(other.events, NONE);
    assert_eq!(other.calls, ["pacman -Q pacman"]);
    assert_eq!(state(&other), with(Some("ubuntu, GNOME"), None));

    sandbox.stand_in("pacman", "exit 1");
    let failed = sandbox.op("system state", &[]);
    assert_eq!(failed.code, Some(1));
    assert_eq!(failed.calls, ["pacman -Q pacman"]);
    assert_eq!(failed.events, ["fail\t1"]);
    assert_eq!(failed.out, "");
}

#[test]
fn an_unfinished_update_rules_out_a_restart() {
    let sandbox = Sandbox::new("system-unfinished");
    sandbox.stand_in("pacman", "echo 'pacman 7.1.0-2'");
    let changes = ["transaction started", "upgraded linux (6-1 -> 7-1)"];
    let state = || {
        let state = &told(&sandbox.op("system state", &[]).out)[0];
        ["unfinished", "reboot"].map(|key| state[key].as_bool().unwrap())
    };
    let completed = [&changes[..], &["transaction completed"]].concat();
    sandbox.logged(&completed);
    assert_eq!(state(), [false, true]);
    sandbox.logged(&[&changes[..], &["transaction interrupted"]].concat());
    assert_eq!(state(), [true, false]);
    // An update still at work may finish it, one that was killed leaves its lock behind.
    sandbox.file("db/db.lck", "");
    sandbox.stand_in("pgrep", "echo 4711");
    assert_eq!(state(), [false, false]);
    sandbox.stand_in("pgrep", "exit 1");
    assert_eq!(state(), [true, false]);
    // Killed at a package, whose entry pacman writes last.
    sandbox.logged(&completed);
    sandbox.file("db/local/tree-2.3.2-1/desc", "%NAME%\ntree\n");
    assert_eq!(state(), [false, true]);
    sandbox.file("db/local/vim-9.2-1/mtree", "");
    assert_eq!(state(), [true, false]);
}

#[test]
fn the_log_and_the_restart_go_to_systemd() {
    let sandbox = Sandbox::new("system-log");
    // An entry without its time is none.
    let entries = r#"echo '{"MESSAGE":"it broke"}'
        echo '{"__REALTIME_TIMESTAMP":"1700000000000000","_COMM":"sshd","MESSAGE":"pid 42 broke"}'"#;
    sandbox.stand_in("journalctl", entries);
    sandbox.stand_in("systemctl", "exit 0");
    let errors = sandbox.op("system errors", &[]);
    assert_eq!(errors.code, Some(0));
    assert_eq!(errors.events, NONE);
    let entry = json!({
        "time": 1700000000000000i64,
        "ident": "sshd",
        "message": "pid 42 broke",
    });
    assert_eq!(told(&errors.out), [json!([entry])]);
    let listed = format!("journalctl --boot --priority=3 --lines=500 {JOURNAL}");
    assert_eq!(errors.calls, [listed]);
    let reboot = sandbox.op("system reboot", &[]);
    assert_eq!((reboot.code, &*reboot.out), (Some(0), ""));
    assert_eq!(reboot.events, NONE);
    assert_eq!(reboot.calls, ["systemctl reboot"]);
}
