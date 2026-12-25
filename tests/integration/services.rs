use super::*;

#[test]
fn services_are_listed_per_scope_and_changed_only_as_offered() {
    let sandbox = Sandbox::new("services");
    // A unit without a file and a template are no services, a file never loaded is one.
    let answers = r#"scope=system; if [ "$1" = --user ]; then scope=user; fi
    case "$*" in
        *show*) printf 'gdm.service\n\n  dbus-broker.service\n' ;;
        *list-unit-files*) echo '[{"unit_file":"gdm.service","state":"enabled"},
            {"unit_file":"dbus-broker.service","state":"static"},
            {"unit_file":"idle.service","state":"disabled"},
            {"unit_file":"getty@.service","state":"enabled"}]' ;;
        *list-units*) echo '[{"unit":"gdm.service","load":"loaded","active":"active",
            "description":"Display of '"$scope"'"},
            {"unit":"dbus-broker.service","load":"loaded","active":"failed","description":"Bus"},
            {"unit":"gone.service","load":"not-found","active":"inactive","description":""}]' ;;
        *) echo "[\"$*\"]" ;;
    esac"#;
    sandbox.stand_in("systemctl", answers);
    let entry = r#"printf '{"__REALTIME_TIMESTAMP":"7","_COMM":"unit","MESSAGE":"%s"}\n' "$1 $2""#;
    sandbox.stand_in("journalctl", entry);
    sandbox.stand_in("sudo", "exit 0");
    // Failed first, then running, each with the state of its file.
    let listed = |user: bool| {
        let service = |unit: &str, description: &str, active: &str, enabled: &str| {
            json!({
                "user": user,
                "unit": unit,
                "description": description,
                "active": active,
                "enabled": enabled,
                "session": !user && unit != "idle.service",
            })
        };
        let display = if user {
            "Display of user"
        } else {
            "Display of system"
        };
        json!([
            service("dbus-broker.service", "Bus", "failed", "static"),
            service("gdm.service", display, "active", "enabled"),
            service("idle.service", "", "", "disabled"),
        ])
    };
    let logged = |message: &str| json!([{"time": 7, "ident": "unit", "message": message}]);
    let system = sandbox.op("services list system", &[]);
    assert_eq!(told(&system.out), [listed(false)]);
    assert_eq!(system.events, NONE);
    assert_eq!(
        system.calls,
        [
            "systemctl list-units --type=service --all --output=json --no-pager",
            "systemctl list-unit-files --type=service --output=json --no-pager",
            "systemctl show --property=Id --value display-manager.service dbus.service"
        ]
    );
    assert_eq!(system.code, Some(0));
    let user = sandbox.op("services list user", &[]);
    assert_eq!(user.code, Some(0));
    assert_eq!(user.events, NONE);
    assert_eq!(
        user.calls,
        [
            "systemctl --user list-units --type=service --all --output=json --no-pager",
            "systemctl --user list-unit-files --type=service --output=json --no-pager"
        ]
    );
    assert_eq!(told(&user.out), [listed(true)]);
    let unasked = sandbox.op("services list", &[]);
    assert_eq!((unasked.code, &*unasked.out), (Some(1), ""));
    assert_eq!(unasked.calls, NONE);
    assert_eq!(unasked.events, ["fail\t1"]);

    let log = sandbox.op("services log user pipewire.service", &[]);
    assert_eq!(log.code, Some(0));
    assert_eq!(log.events, NONE);
    assert_eq!(
        log.calls,
        ["journalctl --user-unit pipewire.service -n 30 --output=json --all --no-pager"]
    );
    assert_eq!(told(&log.out), [logged("--user-unit pipewire.service")]);
    let log = sandbox.op("services log system sshd.service", &[]);
    assert_eq!(log.code, Some(0));
    assert_eq!(log.events, NONE);
    assert_eq!(
        log.calls,
        ["journalctl --unit sshd.service -n 30 --output=json --all --no-pager"]
    );
    assert_eq!(told(&log.out), [logged("--unit sshd.service")]);

    let stopped = sandbox.op("services system stop sshd.service", RUN);
    assert_eq!((stopped.code, &*stopped.out), (Some(0), ""));
    assert_eq!(stopped.events, ["cmd\tsudo systemctl stop -- sshd.service"]);
    assert_eq!(
        stopped.calls,
        [
            "systemd-inhibit --list",
            "sudo systemctl stop -- sshd.service"
        ]
    );
    assert_eq!(stopped.calls[1], "sudo systemctl stop -- sshd.service");
    let started = sandbox.op("services user start pipewire.service", &[]);
    assert_eq!(
        (started.code, &*started.out),
        (Some(0), "[\"--user start -- pipewire.service\"]\n")
    );
    assert_eq!(started.events, NONE);
    assert_eq!(
        started.calls,
        ["systemctl --user start -- pipewire.service"]
    );
    for refused in [
        "services system mask sshd.service",
        "services user edit a.service",
        // A unit file from anywhere, as enable takes one.
        "services system enable /tmp/a.service",
        "services user enable ./a.service",
    ] {
        let refused = sandbox.op(refused, &[]);
        assert_eq!(refused.out, "");
        assert_eq!(
            (refused.code, &refused.events[..]),
            (Some(1), &["fail\t1".to_string()][..])
        );
        assert!(refused.calls.is_empty(), "{:?}", refused.calls);
    }
}
