//! The command line against a throwaway home.

use std::fs::File;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use super::{PROGRAM, Sandbox, handed, helper};

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("sm-cli-{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".arch-os/logs")).unwrap();
        Home(dir)
    }

    fn logs(&self) -> PathBuf {
        self.0.join(".arch-os/logs")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_system-manager"));
        cmd.args(args)
            .env_clear()
            .env("HOME", &self.0)
            .env("LANG", "de_DE.UTF-8")
            .env("XDG_CURRENT_DESKTOP", "GNOME");
        handed(&mut cmd, &self.0);
        cmd
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(output: &[u8]) -> String {
    String::from_utf8_lossy(output).into_owned()
}

/// The loader of glibc. Only a build without optimisation names it, as it asks the loader for
/// the values of a thread.
const LOADER: &str = "ld-linux-x86-64.so.2";

/// What `depends` of the package brings and nothing more, so no display library.
#[test]
fn the_binary_links_glibc_libgcc_and_dbus_alone() {
    let read = Command::new("readelf")
        .args(["--dynamic", "--wide", PROGRAM])
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(read.status.success(), "{}", text(&read.stderr));
    let dynamic = text(&read.stdout);
    let needed = dynamic.lines().filter(|line| line.contains("(NEEDED)"));
    let named = needed.map(|line| line.split(['[', ']']).nth(1).unwrap_or(line));
    let mut linked: Vec<&str> = named.filter(|library| *library != LOADER).collect();
    linked.sort_unstable();
    assert_eq!(linked, ["libc.so.6", "libdbus-1.so.3", "libgcc_s.so.1"]);
}

/// What no report may hold, as a person, a package or another program says it.
const PRIVATE: &str = "private-words";

#[test]
fn a_report_holds_the_environment_and_the_failures_alone() {
    let sandbox = Sandbox::new("cli-report");
    let home = sandbox.path("home");
    sandbox.stand_in("timeout", r#"shift; "$@""#);
    sandbox.stand_in("pacman", &format!("echo {PRIVATE} >&2; exit 3"));
    helper(&sandbox, "paru", "exit 0", "exit 0", "exit 1");
    sandbox.file(
        "home/.arch-os/settings.yaml",
        &format!("output: verbose\ntheme: {PRIVATE}\nhidden-log: [{PRIVATE}]\n"),
    );
    let stamp = "2026-12-28 00:34:51";
    let old = format!("{stamp} FAIL  2.6.2 upgrade run: step aur, aur.rs:9, paru, exit 1\n");
    sandbox.file("home/.arch-os/logs/system-manager.log.1", &old);
    let logged = [
        format!("INFO  packages info [\"{PRIVATE}\"]: 1 lines in 9 ms"),
        format!("OUT   upgrade run| FAIL  {PRIVATE} in {home}"),
        format!("ERROR {PRIVATE}"),
        "FAIL  2.6.2 upgrade run: step aur, aur.rs:9, paru, exit 1".into(),
    ];
    let logged = logged.map(|line| format!("{stamp} {line}\n")).concat();
    sandbox.file("home/.arch-os/logs/system-manager.log", &logged);

    let env = [
        ("LANG", "de_DE.UTF-8"),
        ("LC_ALL", ""),
        ("XDG_CURRENT_DESKTOP", "KDE"),
    ];
    let mut command = sandbox.command(&[PROGRAM, "report"].map(String::from), &env, "");
    handed(&mut command, &sandbox.dir);
    let reported = sandbox.outcome(&mut command);
    assert_eq!(reported.code, Some(0), "{}", reported.err);
    let file = sandbox.dir.join("home/.arch-os/logs/report.txt");
    let report = std::fs::read_to_string(&file).unwrap();
    assert!(reported.out.starts_with(&report), "{}", reported.out);
    assert!(reported.out.contains("~/.arch-os/logs/report.txt"));
    assert!(!reported.out.contains(&home), "{}", reported.out);

    for part in [
        "\nkernel ",
        " XDG_CURRENT_DESKTOP=KDE language=de\n",
        "\nsettings {\"theme\":\"own\",\"output\":\"verbose\"}\n",
        "\nversions paru",
    ] {
        assert!(report.contains(part), "{part}: {report}");
    }
    let (_, failures) = report.split_once("\nfailures\n").unwrap();
    let failures: Vec<&str> = failures.lines().collect();
    let [before, now] = failures[..] else {
        panic!("{report}")
    };
    assert_eq!(
        before,
        "2.6.2 upgrade run: step aur, aur.rs:9, paru, exit 1"
    );
    assert!(now.contains(" system state: system.rs:"), "{now}");
    assert!(now.ends_with(", pacman, exit 3"), "{now}");
    assert!(!report.contains(PRIVATE), "{report}");
    assert!(
        !report.contains(stamp) && !report.contains(&home),
        "{report}"
    );
}

#[test]
fn a_window_that_does_not_open_is_kept_for_the_report() {
    let home = Home::new("window");
    let started = home.command(&["--window"]).output().unwrap();
    assert_eq!(started.status.code(), Some(1), "{}", text(&started.stderr));
    let log = std::fs::read_to_string(home.logs().join("system-manager.log")).unwrap();
    let kept: Vec<&str> = log.lines().filter(|line| line.contains(" FAIL ")).collect();
    assert_eq!(kept.len(), 1, "{log}");
    assert!(kept[0].ends_with(" window: ended with an error"), "{log}");
}

#[test]
fn a_check_probes_only_the_sources_of_updates() {
    let sandbox = Sandbox::new("cli-check");
    sandbox.stand_in("timeout", r#"shift; "$@""#);
    for there in ["flatpak", "fwupdmgr", "notify-send", "reflector", "vim"] {
        sandbox.stand_in(there, "exit 0");
    }
    helper(&sandbox, "paru", "exit 9", "exit 0", "echo 'bar 1 -> 2'");
    sandbox.stand_in("pacman", r#"echo "$3 1-1""#);
    sandbox.stand_in("checkupdates", "echo 'linux 6.1 -> 6.2'");
    let mut checked = sandbox.run(&[PROGRAM.to_string(), "check".to_string()], &[], "");
    assert_eq!(
        (checked.code, &*checked.out, &*checked.err),
        (Some(0), "linux 6.1 -> 6.2\naur/bar 1 -> 2\n", "")
    );
    checked.calls.sort();
    assert_eq!(
        checked.calls,
        [
            "checkupdates ",
            "flatpak --version",
            "flatpak list --columns=application,arch,branch,active,name,version",
            "flatpak remote-ls --updates --columns=application,arch,branch,commit,version",
            "pacman -Q -- paru flatpak",
            "paru --version",
            "paru -Qua",
            "timeout 10 flatpak --version",
            "timeout 10 paru --version",
        ]
    );
}

#[test]
fn the_timer_checks_once_an_interval_and_not_on_a_metered_connection() {
    const HOUR: i64 = 60 * 60;
    let sandbox = Sandbox::new("cli-notify");
    sandbox.stand_in("timeout", r#"shift; "$@""#);
    sandbox.stand_in("pacman", "exit 1");
    sandbox.stand_in("notify-send", "echo 7");
    let state = "home/.arch-os/state.yaml";
    let checked = || {
        let kept = std::fs::read_to_string(sandbox.dir.join(state)).unwrap_or_default();
        let line = kept.lines().find_map(|line| line.strip_prefix("checked: "));
        line.map(|at| at.parse::<i64>().unwrap())
    };
    let now = || {
        let since = std::time::UNIX_EPOCH.elapsed().unwrap();
        i64::try_from(since.as_secs()).unwrap()
    };
    let every = |interval: &str| {
        sandbox.file(
            "home/.arch-os/settings.yaml",
            &format!("notify: {interval}\n"),
        );
    };
    let ago = |hours: i64| {
        let at = now() - hours * HOUR;
        sandbox.file(state, &format!("checked: {at}\n"));
    };
    let notify = |args: &[&str]| {
        let command = [&[PROGRAM, "notify"], args].concat();
        let command: Vec<String> = command.iter().map(|word| word.to_string()).collect();
        let mut command = sandbox.command(&command, &[], "");
        handed(&mut command, &sandbox.dir);
        let outcome = sandbox.outcome(&mut command);
        assert_eq!(outcome.err, "");
        let asked = outcome
            .calls
            .iter()
            .any(|call| call.starts_with("checkupdates"));
        (outcome.out, asked, outcome.calls.len(), outcome.code)
    };
    let timed = || notify(&["--new"]);
    let held = |why: &str, calls| (format!("updates: {why}\n"), false, calls, Some(0));

    every("daily");
    sandbox.stand_in("checkupdates", "exit 2");
    sandbox.stand_in("busctl", "echo 'b true'");
    assert_eq!(timed(), held("metered connection", 1));
    assert_eq!(checked(), None, "left out, so the next hour asks again");

    sandbox.stand_in("busctl", "exit 1");
    sandbox.stand_in("checkupdates", "exit 1");
    assert!(timed().1);
    assert_eq!(checked(), None, "a check that failed is none");

    sandbox.stand_in("checkupdates", "exit 2");
    assert!(timed().1);
    assert!(checked().is_some_and(|at| (now() - at).abs() < 60));
    assert_eq!(timed(), held("not due", 0));
    assert!(notify(&[]).1, "a person asks at any time");

    for (interval, hours, due) in [
        ("daily", 22, false),
        // The timer comes up to an hour late, which would add up.
        ("daily", 23, true),
        ("weekly", 24, false),
        ("weekly", 7 * 24, true),
        // The clock was set back since.
        ("weekly", -24, true),
        ("hourly", 0, true),
    ] {
        every(interval);
        ago(hours);
        assert_eq!(timed().1, due, "{interval} after {hours} h");
    }

    // The timer itself keeps to an hour. The file would else change with each of its checks.
    every("hourly");
    sandbox.file(state, "");
    assert!(timed().1);
    assert_eq!(checked(), None);

    // One with updates counts as well, unless a source could not tell.
    every("daily");
    sandbox.stand_in("checkupdates", "echo 'linux 6.1 -> 6.2'");
    helper(
        &sandbox,
        "paru",
        "exit 0",
        "exit 0",
        "echo gone >&2; exit 1",
    );
    assert!(timed().1);
    assert_eq!(checked(), None);
    helper(&sandbox, "paru", "exit 0", "exit 0", "echo 'bar 1 -> 2'");
    assert!(timed().1);
    assert!(checked().is_some());
}

#[test]
fn an_argument_that_is_no_text_ends_as_an_unknown_one() {
    use std::os::unix::ffi::OsStrExt;
    let home = Home::new("no-text");
    let unknown = home.command(&["nothing"]).output().unwrap();
    assert_eq!(unknown.status.code(), Some(64));
    let told = text(&unknown.stderr).replace("nothing", "\u{fffd}");
    for before in [&[][..], &["op", "system", "state"]] {
        let mut command = home.command(before);
        let no_text = command.arg(std::ffi::OsStr::from_bytes(b"\xff"));
        let Output {
            status,
            stdout,
            stderr,
        } = no_text.output().unwrap();
        assert_eq!(status.code(), Some(64), "{before:?}");
        assert_eq!(
            (text(&stdout), text(&stderr)),
            (String::new(), told.clone())
        );
    }
}

#[test]
fn the_log_names_the_home_as_a_tilde() {
    let home = Home::new("tilde");
    let page = format!("{}/x", home.0.display());
    std::fs::write(
        home.0.join(".arch-os/settings.yaml"),
        format!("aur-helper: {page}\n"),
    )
    .unwrap();
    home.command(&["check"]).env("PATH", "").output().unwrap();
    let log = std::fs::read_to_string(home.logs().join("system-manager.log")).unwrap();
    assert!(
        log.contains("~/x") && !log.contains(&*home.0.to_string_lossy()),
        "{log}"
    );
}

#[test]
fn a_closed_output_ends_quietly_and_a_full_disk_fails() {
    let home = Home::new("output");
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let closed = home
        .command(&["--help"])
        .stdout(writer)
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(
        (closed.status.code(), text(&closed.stderr)),
        (Some(0), String::new())
    );

    let full = File::options().write(true).open("/dev/full").unwrap();
    let full = home
        .command(&["--help"])
        .stdout(full)
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(full.status.code(), Some(1));
    assert!(
        text(&full.stderr).starts_with("system-manager: "),
        "{}",
        text(&full.stderr)
    );
}

/// A sandbox in which a check finds no update.
fn nothing_pending(name: &str) -> Sandbox {
    let sandbox = Sandbox::new(name);
    sandbox.stand_in("timeout", r#"shift; "$@""#);
    sandbox.stand_in("pacman", "exit 1");
    sandbox.stand_in("checkupdates", "exit 2");
    sandbox
}

#[test]
fn a_notify_whose_reader_is_gone_ends_quietly() {
    let sandbox = nothing_pending("cli-notify-closed");
    let mut notify = sandbox.command(&[PROGRAM, "notify"].map(String::from), &[], "");
    handed(&mut notify, &sandbox.dir);
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let closed = notify
        .stdout(writer)
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(
        (closed.status.code(), text(&closed.stderr)),
        (Some(0), String::new())
    );
}

#[test]
fn more_than_a_page_or_a_command_is_refused() {
    let home = Home::new("two");
    for words in [
        &["check", "notify"][..],
        &["report", "upgrade"],
        &["upgrade", "news"],
        &["--window", "check"],
    ] {
        let asked = home.command(words).env("PATH", "").output().unwrap();
        assert_eq!(asked.status.code(), Some(64), "{words:?}");
        assert!(text(&asked.stderr).contains("\n\nUsage\n"), "{words:?}");
    }
}

#[test]
fn settings_that_do_not_parse_are_said_and_logged() {
    let sandbox = nothing_pending("cli-settings");
    let settings = format!("hidden-log: [{PRIVATE}]\nbogus: 1\n");
    sandbox.file("home/.arch-os/settings.yaml", &settings);
    let checked = sandbox.run(&[PROGRAM, "check"].map(String::from), &[], "");
    let said = "settings.yaml not used: ";
    assert_eq!(checked.code, Some(2));
    assert!(
        checked.err.starts_with(&format!("system-manager: {said}")),
        "{}",
        checked.err
    );
    let log = sandbox.dir.join("home/.arch-os/logs/system-manager.log");
    let log = std::fs::read_to_string(log).unwrap();
    assert!(log.contains(said) && log.contains("line 2"), "{log}");
    assert!(!log.contains(PRIVATE), "{log}");
}
