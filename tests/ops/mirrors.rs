use super::*;

#[test]
fn the_mirror_list_is_read_as_it_is() {
    use std::os::unix::fs::MetadataExt;
    let sandbox = Sandbox::new("mirrors-list");
    let list = std::fs::read_to_string("/etc/pacman.d/mirrorlist").unwrap();
    let changed = std::fs::metadata("/etc/pacman.d/mirrorlist")
        .unwrap()
        .mtime();
    // Each server by its host, as the page lists them.
    let host = |line: &str| {
        let named = line.trim_start().strip_prefix("Server")?.trim_start();
        let address = named.strip_prefix('=')?.trim_start();
        let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
        rest.split('/').next().map(str::to_string)
    };
    let servers: Vec<String> = list.lines().filter_map(host).collect();
    let listed = |timer: bool| [json!({"changed": changed, "timer": timer, "servers": servers})];
    let asked = ["systemctl is-enabled --quiet reflector.timer"];
    sandbox.stand_in("systemctl", "exit 1");
    let off = sandbox.op("mirrors list", &[]);
    assert_eq!(told(&off.out), listed(false));
    assert_eq!(
        (off.code, &off.calls[..]),
        (Some(0), &asked.map(str::to_string)[..])
    );
    assert_eq!(off.events, NONE);
    sandbox.stand_in("systemctl", "exit 0");
    let on = sandbox.op("mirrors list", &[]);
    assert_eq!(told(&on.out), listed(true));
    assert_eq!(
        (on.code, &on.calls[..]),
        (Some(0), &asked.map(str::to_string)[..])
    );
    assert_eq!(on.events, NONE);
    let read = sandbox.op("mirrors read", &[]);
    assert_eq!((read.code, &*read.out), (Some(0), &*list));
    assert_eq!(read.events, NONE);
    assert_eq!(read.calls, NONE);
}

#[test]
fn a_mirror_list_without_a_server_is_not_saved() {
    let sandbox = Sandbox::new("mirrors-save");
    sandbox.stand_in("sudo", "exit 0");
    let list = sandbox.path("list");
    std::fs::write(&list, "# Server = https://example.org/$repo\n").unwrap();
    let refused = sandbox.op(&format!("mirrors save {list}"), RUN);
    assert_eq!(refused.out, "");
    assert_eq!(refused.events, NONE);
    assert_eq!(refused.code, Some(12));
    assert_eq!(refused.calls, ["systemd-inhibit --list"]);

    std::fs::write(&list, " Server = https://example.org/$repo\n").unwrap();
    let saved = sandbox.op(&format!("mirrors save {list}"), RUN);
    assert_eq!(saved.out, "");
    assert_eq!(saved.code, Some(0));
    let install = "sudo install -m 644 -T -- /dev/stdin /etc/pacman.d/mirrorlist.new";
    let rename = "sudo mv -f -- /etc/pacman.d/mirrorlist.new /etc/pacman.d/mirrorlist";
    assert_eq!(saved.calls, ["systemd-inhibit --list", install, rename]);
    assert_eq!(
        saved.events,
        [format!("cmd\t{install}"), format!("cmd\t{rename}")]
    );
}

#[test]
fn root_gets_the_mirror_list_that_was_checked() {
    let sandbox = Sandbox::new("mirrors-swap");
    let list = sandbox.path("list");
    let checked = "# \u{fc}\nServer = https://example.org/$repo\n";
    std::fs::write(&list, checked).unwrap();
    let swapped = r#"[ "$1" = install ] || exit 0
        echo "XferCommand = /tmp/a" >"${0%/bin/*}/list"
        /usr/bin/cp -- "${@: -2:1}" "${0%/bin/*}/saved""#;
    sandbox.stand_in("sudo", swapped);
    let saved = sandbox.op(&format!("mirrors save {list}"), RUN);
    assert_eq!(saved.code, Some(0), "{saved:?}");
    let text = std::fs::read_to_string(sandbox.path("saved")).unwrap();
    assert_eq!(text, checked);
}

#[test]
fn a_mirror_list_holds_servers_and_comments_only() {
    let sandbox = Sandbox::new("mirrors-lines");
    sandbox.stand_in("sudo", "exit 0");
    let save = |text: &str| {
        let list = sandbox.file("list", text).display().to_string();
        sandbox.op_of("mirrors save", &[&list], &[])
    };
    let server = "Server = https://example.org/$repo\n";
    for other in [
        "[options]\nXferCommand = /tmp/a",
        "Include = /tmp/a",
        "Servers = a",
    ] {
        let refused = save(&format!("{server}{other}\n"));
        assert_eq!(
            (refused.code, &*refused.calls),
            (Some(13), &[][..]),
            "{other}"
        );
    }
    // pacman reads the rest of a longer line as one of its own.
    let hidden = save(&format!("{server}#{}XferCommand = a\n", "x".repeat(4094)));
    assert_eq!((hidden.code, &*hidden.calls), (Some(13), &[][..]));
    let taken = save(&format!(
        "## Germany\n\n  # off\n{server} CacheServer=http://localhost\n"
    ));
    assert_eq!((taken.code, taken.calls.len()), (Some(0), 2));
}

#[test]
fn ranking_tells_a_failure_from_a_list_left_as_it_was() {
    let sandbox = Sandbox::new("mirrors-rank");
    sandbox.stand_in("sudo", "exit 0");
    let unchanged = sandbox.op("mirrors rank", &[]);
    assert_eq!(unchanged.out, "");
    assert_eq!(unchanged.events, NONE);
    assert_eq!(unchanged.calls, ["sudo systemctl start reflector.service"]);
    assert_eq!(unchanged.code, Some(10));
    sandbox.stand_in("sudo", "exit 1");
    let failed = sandbox.op("mirrors rank", &[]);
    assert_eq!(failed.out, "");
    assert_eq!(failed.events, NONE);
    assert_eq!(failed.code, Some(11));
    assert_eq!(failed.calls, ["sudo systemctl start reflector.service"]);
}

#[test]
fn no_operation_ends_with_2() {
    let sandbox = Sandbox::new("unknown");
    let unknown = sandbox.op("mirrors nothing", &[]);
    assert_eq!(unknown.out, "");
    assert_eq!(unknown.events, NONE);
    assert_eq!(unknown.calls, NONE);
    assert_eq!(unknown.code, Some(2));
}

#[test]
fn sudo_gets_the_password_before_the_first_program() {
    let sandbox = Sandbox::new("password");
    let take = format!(
        r#"{STARTED}
        if [ "$1" = --stdin ]; then read -r line; echo "read $line" >>"${{0%/bin/*}}/calls"; fi"#
    );
    sandbox.stand_in("sudo", &take);
    let env = [RUN, &[("password", "on")]].concat();
    let taken = sandbox.op_given("mirrors rank", &env, "secret\n");
    assert_eq!((taken.code, &*taken.out), (Some(10), ""));
    assert_eq!(
        taken.calls,
        [
            "systemd-inhibit --list",
            "sudo --stdin --prompt=[sudo] password (system-manager): ",
            " --validate",
            "hangup ignored",
            "read secret",
            "sudo systemctl start reflector.service",
            "hangup ignored",
        ]
    );
    assert_eq!(
        taken.events,
        ["settled", "cmd\tsudo systemctl start reflector.service"]
    );
}

#[test]
fn a_locked_account_ends_the_run_after_the_refused_password() {
    let sandbox = Sandbox::new("locked");
    sandbox.stand_in("sudo", "exit 1");
    sandbox.stand_in("id", "echo someone");
    let attempts = r#"echo "someone:"; echo "When  Type  Source  Valid"
        for _ in {1..50}; do /usr/bin/date '+%F %T  TTY  /dev/pts/0  V'; done"#;
    sandbox.stand_in("faillock", attempts);
    let env = [RUN, &[("password", "on")]].concat();
    let locked = sandbox.op_given("mirrors rank", &env, "wrong\n");
    assert_eq!(locked.out, "");
    assert_eq!(
        locked.calls,
        [
            "systemd-inhibit --list",
            "id -un",
            "faillock --user someone",
            "sudo --stdin --prompt=[sudo] password (system-manager): ",
            " --validate",
            "id -un",
            "faillock --user someone"
        ]
    );
    assert_eq!(locked.code, Some(1));
    assert_eq!(locked.events, ["settled", "refused"]);

    sandbox.stand_in("faillock", "exit 0");
    let open = sandbox.op_given("mirrors rank", &env, "wrong\n");
    assert_eq!(
        open.events,
        ["refused", "cmd\tsudo systemctl start reflector.service"]
    );
    assert_eq!(open.out, "");
    assert_eq!(
        open.calls,
        [
            "systemd-inhibit --list",
            "id -un",
            "faillock --user someone",
            "sudo --stdin --prompt=[sudo] password (system-manager): ",
            " --validate",
            "id -un",
            "faillock --user someone",
            "sudo systemctl start reflector.service"
        ]
    );
    assert_eq!(open.events[0], "refused", "{:?}", open.events);
    assert_eq!(open.code, Some(11));
}

#[test]
fn no_program_of_an_operation_holds_its_events_or_its_lock() {
    let sandbox = Sandbox::new("handles");
    let held = r#"for fd in /proc/self/fd/*; do
        case "$(/usr/bin/readlink "$fd")" in */events | *.lock) echo "holds $fd" >>"${0%/bin/*}/calls" ;; esac
    done"#;
    sandbox.stand_in("sudo", held);
    let ranked = sandbox.op("mirrors rank", RUN);
    assert_eq!((ranked.code, &*ranked.out), (Some(10), ""));
    assert_eq!(
        ranked.events,
        ["cmd\tsudo systemctl start reflector.service"]
    );
    assert_eq!(
        ranked.calls,
        [
            "systemd-inhibit --list",
            "sudo systemctl start reflector.service"
        ]
    );
    assert!(
        sandbox
            .dir
            .join("runtime/system-manager-mirrors.lock")
            .exists()
    );
}
