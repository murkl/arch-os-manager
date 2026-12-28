use super::*;

/// The end of a pipe nobody reads.
fn unread() -> std::io::PipeWriter {
    std::io::pipe().unwrap().1
}

#[test]
fn a_failed_program_ends_the_operation_and_says_so() {
    let sandbox = Sandbox::new("mirrors-fail");
    sandbox.stand_in("sudo", "exit 3");
    let list = sandbox.path("list");
    std::fs::write(&list, "Server = https://example.org/$repo\n").unwrap();
    let failed = sandbox.op(&format!("mirrors save {list}"), &[]);
    assert_eq!(failed.out, "");
    assert_eq!(
        failed.calls,
        ["sudo install -m 644 -T -- /dev/stdin /etc/pacman.d/mirrorlist.new"]
    );
    assert_eq!(failed.code, Some(1));
    assert_eq!(failed.events, ["fail\t3"]);
}

#[test]
fn an_interrupt_leaves_the_end_to_the_program_that_runs() {
    let sandbox = Sandbox::new("interrupt");
    let list = sandbox.path("list");
    std::fs::write(&list, "Server = https://example.org/$repo\n").unwrap();
    // A program that takes the interrupt and ends well: the operation goes on.
    sandbox.stand_in(
        "sudo",
        r#"trap : INT; kill -INT "$PPID"; /usr/bin/sleep 0.2"#,
    );
    let finished = sandbox.op(&format!("mirrors save {list}"), &[]);
    assert_eq!(
        finished.calls,
        [
            "sudo install -m 644 -T -- /dev/stdin /etc/pacman.d/mirrorlist.new",
            "sudo mv -f -- /etc/pacman.d/mirrorlist.new /etc/pacman.d/mirrorlist"
        ]
    );
    assert_eq!(finished.out, "");
    assert_eq!(finished.events, NONE);
    assert_eq!(finished.code, Some(0));
    // One that dies of it takes the operation with it.
    sandbox.stand_in(
        "sudo",
        r#"kill -INT "$PPID"; /usr/bin/sleep 0.2; kill -INT $$"#,
    );
    let interrupted = sandbox.op(&format!("mirrors save {list}"), &[]);
    assert_eq!(
        interrupted.calls,
        ["sudo install -m 644 -T -- /dev/stdin /etc/pacman.d/mirrorlist.new"]
    );
    assert_eq!(interrupted.out, "");
    assert_eq!(interrupted.events, NONE);
    assert_eq!(interrupted.code, None);
}

#[test]
fn an_interrupt_during_pacman_ends_the_update_after_it() {
    let sandbox = Sandbox::new("interrupt-pacman");
    sandbox.stand_in(
        "sudo",
        r#"trap : INT; kill -INT "$PPID"; /usr/bin/sleep 0.2"#,
    );
    sandbox.stand_in("flatpak", "exit 0");
    let stopped = sandbox.op("upgrade run", &[("flatpak", "on")]);
    assert_eq!(stopped.calls, ["sudo pacman -Syu"]);
    assert_eq!(stopped.code, None);
    // paru tells it by its code alone.
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in(
        "paru",
        r#"trap : INT; kill -INT "$PPID"; /usr/bin/sleep 0.2; exit 130"#,
    );
    let stopped = sandbox.op("upgrade run", &[("flatpak", "on"), ("aur", "paru")]);
    assert!(
        stopped.calls.last().unwrap().starts_with("paru "),
        "{:?}",
        stopped.calls
    );
    assert_eq!(stopped.code, None);
}

#[test]
fn an_interrupt_leaves_the_renewal_of_the_time_stamp_running() {
    let mut renewal = std::process::Command::new(env!("CARGO_BIN_EXE_system-manager"))
        .args(["sudo-renew", &std::process::id().to_string()])
        .stdin(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = rustix::process::Pid::from_child(&renewal);
    // Its start takes a moment, in which either would end it.
    wait_until("both signals ignored", || {
        let status = std::fs::read_to_string(format!("/proc/{}/status", renewal.id())).unwrap();
        let ignored = status.lines().find_map(|l| l.strip_prefix("SigIgn:"));
        let ignored = u64::from_str_radix(ignored.unwrap().trim(), 16).unwrap();
        [libc::SIGINT, libc::SIGQUIT]
            .iter()
            .all(|signal| ignored & (1 << (signal - 1)) != 0)
    });
    for signal in [rustix::process::Signal::INT, rustix::process::Signal::QUIT] {
        rustix::process::kill_process(pid, signal).unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(100));
    let ended = renewal.try_wait().unwrap();
    let _ = renewal.kill();
    renewal.wait().unwrap();
    assert_eq!(ended, None);
}

#[test]
fn the_password_reaches_only_what_takes_it() {
    let sandbox = Sandbox::new("password-channels");
    let held = r#"if [ "$1" = --list ]; then exit 0; fi
for fd in 3 4 5; do
    if [ -e "/proc/$$/fd/$fd" ]; then echo "holds fd $fd" >>"${0%/bin/*}/calls"; fi
done
echo looked >>"${0%/bin/*}/calls""#;
    sandbox.stand_in("systemd-inhibit", held);
    sandbox.stand_in("sudo", LOOKED);
    let env = [RUN, &[("password", "on")]].concat();
    let ran = sandbox.op_given("system validate", &env, "secret\n");
    assert_eq!(ran.code, Some(0));
    assert!(ran.calls.iter().any(|call| call == "looked"));
    let held: Vec<_> = ran
        .calls
        .iter()
        .filter(|c| c.starts_with("holds"))
        .collect();
    assert_eq!(held, Vec::<&String>::new());
}

#[test]
fn a_signal_that_ends_a_program_always_ends_the_operation() {
    // All laid out first: a stand-in still open for writing in a process just started is busy.
    let laid_out = |at: usize| {
        let signal = ["INT", "TERM"][at % 2];
        let sandbox = Sandbox::new(&format!("signal-at-once-{at}"));
        sandbox.configured();
        sandbox.file("db/db.lck", "");
        let sudo = format!(r#"exec /usr/bin/kill -{signal} "$PPID" $$"#);
        sandbox.stand_in("sudo", &sudo);
        sandbox
    };
    let sandboxes: Vec<Sandbox> = (0..64).map(laid_out).collect();
    // Lost where the operation is faster than its own handler, so many run at once.
    let signalled = |sandbox: &Sandbox| {
        let ran = |_| sandbox.op("repair run", &[]);
        let went_on = |ran: &Outcome| ran.code.is_some();
        (0..8).map(ran).filter(went_on).collect::<Vec<_>>()
    };
    let went_on: Vec<Outcome> = std::thread::scope(|scope| {
        let start = |sandbox| scope.spawn(move || signalled(sandbox));
        let running: Vec<_> = sandboxes.iter().map(start).collect();
        running
            .into_iter()
            .flat_map(|run| run.join().unwrap())
            .collect()
    });
    assert!(went_on.is_empty(), "{went_on:#?}");
}

#[test]
fn a_lock_whose_holder_is_unknown_stays() {
    let sandbox = Sandbox::new("lock-unknown");
    sandbox.configured();
    sandbox.file("db/db.lck", "");
    sandbox.stand_in("sudo", "exit 137");
    let ran = sandbox.op("repair run", &[]);
    assert_eq!((ran.code, ran.calls.len()), (Some(1), 2), "{:?}", ran.calls);
    assert_eq!(ran.events, ["fail\t137"]);
}

#[test]
fn a_quit_ends_the_operation_and_leaves_nothing() {
    let mut sandbox = Sandbox::new("quit");
    let env = aur_package(&mut sandbox, "echo a >PKGBUILD; commit");
    // bash ignores it, a program it gives way to does not. Only a limit of 1 keeps the kernel from
    // reporting a crash, 0 still logs one.
    let quit = r#"kill -QUIT "$PPID"
(/usr/bin/sleep 0.2; kill -QUIT $$) &
exec /usr/bin/prlimit --core=1 /usr/bin/sleep 5"#;
    sandbox.stand_in("git", quit);
    let ran = sandbox.op("packages pkgbuild foo", &with(&env, &[]));
    assert_eq!(ran.code, Some(131));
    assert_eq!(sandbox.tree(), []);
}

#[test]
fn an_answer_nobody_reads_leaves_nothing() {
    let mut sandbox = Sandbox::new("unread");
    let env = aur_package(&mut sandbox, "echo a >PKGBUILD; commit");
    let mut command = sandbox.command(&as_program("packages pkgbuild foo"), &with(&env, &[]), "");
    let ended = command.stdout(unread()).status().unwrap();
    assert_eq!(ended.code(), Some(141));
    assert_eq!(sandbox.tree(), []);
}

#[test]
fn a_terminal_that_is_gone_stops_no_operation() {
    let sandbox = Sandbox::new("terminal-gone");
    sandbox.stand_in("sudo", "exit 0");
    let list = sandbox.file("list", "Server = https://example.org/$repo\n");
    let op = as_program(&format!("mirrors save {}", list.display()));
    let env = [("holds", "Test"), ("terminal", "on")];
    let ended = sandbox.command(&op, &env, "").stderr(unread()).status();
    assert_eq!(ended.unwrap().code(), Some(0));
    let calls = std::fs::read_to_string(sandbox.path("calls")).unwrap();
    assert_eq!(calls.lines().filter(|c| c.starts_with("sudo ")).count(), 2);
}

#[test]
fn the_inhibitor_asks_nothing_and_gets_no_interrupt() {
    let sandbox = Sandbox::new("inhibitor-group");
    let group = r#"if [ "$1" = --list ]; then exit 0; fi
read -r _ _ _ _ group _ <"/proc/$$/stat"
if [ "$group" = $$ ]; then echo apart >>"${0%/bin/*}/calls"; fi
echo looked >>"${0%/bin/*}/calls""#;
    sandbox.stand_in("systemd-inhibit", group);
    sandbox.stand_in("sudo", LOOKED);
    let ran = sandbox.op("system validate", RUN);
    assert!(ran.calls.iter().any(|call| call == "looked"));
    assert!(ran.calls.iter().any(|call| call == "apart"));
    let quiet = "systemd-inhibit --no-ask-password ";
    assert!(ran.calls.iter().any(|call| call.starts_with(quiet)));
}

/// Waits for the inhibitor, for which nobody else waits, to have looked.
const LOOKED: &str = r#"for _ in {1..400}; do
    if /usr/bin/grep -qx looked "${0%/bin/*}/calls"; then exit 0; fi
    /usr/bin/sleep 0.05
done"#;

#[test]
fn a_closed_terminal_stops_no_program_of_an_operation() {
    let sandbox = Sandbox::new("hangup");
    sandbox.stand_in("sudo", STARTED);
    let ranked = sandbox.op("mirrors rank", &[]);
    assert_eq!(
        ranked.calls,
        ["sudo systemctl start reflector.service", "hangup ignored"]
    );
    assert_eq!((ranked.code, &*ranked.out), (Some(10), ""));
    assert_eq!(ranked.events, NONE);
    assert_eq!(ranked.calls[1], "hangup ignored", "{:?}", ranked.calls);
}

#[test]
fn a_word_no_page_passes_is_refused_before_anything_runs() {
    let sandbox = Sandbox::new("unknown-words");
    for op in [
        "packages info remote foo",
        "packages install flatpak a",
        "packages change repo:a other:b",
        "packages change a",
        "services list all",
        "services log all a.service",
        "services system mask a.service",
        "cleanup run everything",
        "desktop apply /bin/sm yes off off",
        "desktop apply /bin/sm on monthly off",
        "desktop apply /bin/sm on off maybe",
    ] {
        let refused = sandbox.op(op, &[]);
        assert_eq!((refused.code, &*refused.out), (Some(1), ""), "{op}");
        assert_eq!(refused.events, ["fail\t1"], "{op}");
        assert_eq!(refused.calls, NONE, "{op}");
    }
}
