//! Operations as the program runs them, out of reach of the system: every program that would
//! change it is a stand-in that notes how it was called. Until the scripts are gone, each
//! operation runs as its script too, and both must do the same.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const PROGRAM: &str = env!("CARGO_BIN_EXE_system-manager");

/// Programs of the system that only read, or write where they are told, which a script calls.
const TOOLS: &[&str] = &[
    "awk", "basename", "cat", "chmod", "cmp", "comm", "cp", "cut", "date", "du", "env", "find",
    "flock", "grep", "id", "install", "ln", "mkdir", "mkfifo", "mktemp", "mv", "realpath", "rm",
    "sed", "sort", "stat", "tail", "touch", "tr", "uname",
];

struct Sandbox {
    dir: PathBuf,
}

#[derive(Debug)]
struct Outcome {
    code: Option<i32>,
    out: String,
    err: String,
    /// What it wrote to fd 3, without the lines that differ by nature.
    events: Vec<String>,
    /// The stand-ins as they were called, in order.
    calls: Vec<String>,
}

/// What it says on stderr is worded by who runs it, so it is no part of the comparison.
impl PartialEq for Outcome {
    fn eq(&self, other: &Outcome) -> bool {
        let compared = |o: &Outcome| (o.code, o.out.clone(), o.events.clone(), o.calls.clone());
        compared(self) == compared(other)
    }
}

/// A line without the processes of the moment and the names drawn by chance: each row of
/// `/proc/<pid>/fd` as one word, and a folder `mktemp -d` made by its fixed part.
fn settled(line: &str) -> String {
    let process = |word: &str| {
        let pid = word
            .strip_prefix("/proc/")
            .and_then(|w| w.strip_suffix("/fd"));
        pid.is_some_and(|pid| pid.bytes().all(|b| b.is_ascii_digit()))
    };
    let any = |word| if process(word) { "/proc/*/fd" } else { word };
    let mut words: Vec<&str> = line.split(' ').map(any).collect();
    words.dedup_by(|a, b| a == b && *a == "/proc/*/fd");
    let line = words.join(" ");
    let (mut settled, mut rest) = (String::new(), &*line);
    while let Some(at) = rest.find("/tmp.") {
        let (before, name) = rest.split_at(at + 5);
        settled.push_str(before);
        let drawn = name.bytes().take(10).filter(u8::is_ascii_alphanumeric);
        let drawn = drawn.count() == 10;
        if drawn {
            settled.push('*');
        }
        rest = &name[if drawn { 10 } else { 0 }..];
    }
    settled + rest
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let dir = std::env::temp_dir().join(format!("sm-ops-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["bin", "runtime", "home", "tmp"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let sandbox = Sandbox { dir };
        for tool in TOOLS {
            let link = sandbox.dir.join("bin").join(tool);
            std::os::unix::fs::symlink(format!("/usr/bin/{tool}"), link).unwrap();
        }
        sandbox.stand_in("systemd-inhibit", "exit 1");
        sandbox
    }

    fn path(&self, name: &str) -> String {
        self.dir.join(name).display().to_string()
    }

    /// A program that notes how it was called, then does `body`.
    fn stand_in(&self, program: &str, body: &str) -> &Sandbox {
        let file = self.dir.join("bin").join(program);
        let calls = self.path("calls");
        let script =
            format!("#!/usr/bin/bash\nprintf '%s\\n' \"{program} $*\" >>'{calls}'\n{body}\n");
        let _ = std::fs::remove_file(&file);
        std::fs::write(&file, script).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        self
    }

    fn stands_in(&self, program: &str) -> bool {
        std::fs::symlink_metadata(self.dir.join("bin").join(program)).is_ok_and(|m| m.is_file())
    }

    /// `command` with fd 3 for its events and `given` on fd 4 and 5, in the sandbox.
    fn command(&self, command: &[String], env: &[(&str, &str)], given: &str) -> Command {
        let (events, calls, password) =
            (self.path("events"), self.path("calls"), self.path("given"));
        for file in [&events, &calls] {
            std::fs::write(file, "").unwrap();
        }
        std::fs::write(&password, given).unwrap();
        let wrap = format!(r#"exec "$@" 3>>'{events}' 4<'{password}' 5<'{password}'"#);
        let mut wrapped = Command::new("/usr/bin/bash");
        wrapped
            .args(["-c", &wrap, "_"])
            .args(command)
            .env_clear()
            .env("PATH", self.path("bin"))
            .env("HOME", self.path("home"))
            .env("XDG_RUNTIME_DIR", self.path("runtime"))
            .env("TMPDIR", self.path("tmp"))
            .envs([("LC_ALL", "C.UTF-8"), ("SM_AUR", ""), ("SM_FLATPAK", "off")])
            .env("SUDO_PROMPT", "[sudo] password (system-manager): ")
            .envs(env.iter().copied());
        wrapped
    }

    fn run(&self, command: &[String], env: &[(&str, &str)], given: &str) -> Outcome {
        let out = self.command(command, env, given).output().unwrap();
        let lines = |file: &str| -> Vec<String> {
            let text = std::fs::read_to_string(self.path(file)).unwrap();
            text.lines().map(settled).collect()
        };
        let mut failed = false;
        let events = lines("events")
            .into_iter()
            .filter(|line| !line.is_empty())
            // A script unsets a variable for a program through env, which then starts it.
            .map(|line| line.replacen("cmd\tenv -u LC_ALL ", "cmd\t", 1))
            // Nested shells each report a failure, and the runtime reads the first.
            .filter(|line| !(line.starts_with("fail\t") && std::mem::replace(&mut failed, true)))
            // A script names every program, the tools included.
            .filter(|line| {
                line.strip_prefix("cmd\t").is_none_or(|command| {
                    self.stands_in(command.split(' ').next().unwrap_or_default())
                })
            })
            // Where it failed is a line of the script or of the Rust file.
            .map(|line| match line.strip_prefix("fail\t") {
                Some(rest) => format!("fail\t{}", rest.split('\t').next().unwrap_or_default()),
                None => line,
            })
            .collect();
        Outcome {
            code: out.status.code(),
            out: String::from_utf8_lossy(&out.stdout).into_owned(),
            err: String::from_utf8_lossy(&out.stderr).into_owned(),
            events,
            calls: lines("calls"),
        }
    }

    fn rust(&self, op: &str, env: &[(&str, &str)], given: &str) -> Outcome {
        self.run(&as_program(op), env, given)
    }

    fn bash(&self, op: &str, env: &[(&str, &str)], given: &str) -> Outcome {
        self.run(&as_script(op), env, given)
    }

    /// The operation as its script and as the program run it, which must agree.
    fn both(&self, op: &str, env: &[(&str, &str)]) -> Outcome {
        self.both_given(op, env, "")
    }

    fn both_given(&self, op: &str, env: &[(&str, &str)], given: &str) -> Outcome {
        let script = self.bash(op, env, given);
        let program = self.rust(op, env, given);
        assert_eq!(program, script, "{op}: the program, then the script");
        program
    }

    /// As `both`, for an operation that starts two programs at once, whichever comes first.
    fn both_at_once(&self, op: &str) -> Outcome {
        let [script, program] = [self.bash(op, &[], ""), self.rust(op, &[], "")].map(|mut o| {
            o.calls.sort();
            o
        });
        assert_eq!(program, script, "{op}: the program, then the script");
        program
    }

    /// As `both`, with arguments after those of `op` that may hold a space or nothing, each run
    /// from the state `prepare` leaves. Both must leave the same files.
    fn both_of(
        &self,
        op: &str,
        args: &[&str],
        env: &[(&str, &str)],
        prepare: &dyn Fn(),
    ) -> Outcome {
        let run = |mut command: Vec<String>| {
            command.extend(args.iter().map(|arg| arg.to_string()));
            prepare();
            (self.run(&command, env, ""), self.tree())
        };
        let script = run(as_script(op));
        let program = run(as_program(op));
        assert_eq!(program, script, "{op}: the program, then the script");
        program.0
    }

    /// The files and links an operation may write in the sandbox, each with what it holds.
    fn tree(&self) -> Vec<(String, String)> {
        fn walk(folder: &Path, root: &Path, found: &mut Vec<(String, String)>) {
            let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
            let mut paths: Vec<PathBuf> = entries.map(|entry| entry.path()).collect();
            paths.sort();
            for path in paths {
                let name = path.strip_prefix(root).unwrap().display().to_string();
                let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
                if kind.is_symlink() {
                    let to = std::fs::read_link(&path).unwrap();
                    found.push((name, format!("-> {}", to.display())));
                } else if kind.is_dir() {
                    walk(&path, root, found);
                } else {
                    let held = std::fs::read(&path).unwrap();
                    found.push((name, String::from_utf8_lossy(&held).into_owned()));
                }
            }
        }
        let mut found = Vec::new();
        for folder in ["etc", "home", "tmp"] {
            walk(&self.dir.join(folder), &self.dir, &mut found);
        }
        found
    }

    /// Lays out the files of a `tree` in place of those there.
    fn restore(&self, tree: &[(String, String)]) {
        for folder in ["etc", "home", "tmp"] {
            let _ = std::fs::remove_dir_all(self.dir.join(folder));
            std::fs::create_dir_all(self.dir.join(folder)).unwrap();
        }
        for (name, held) in tree {
            match held.strip_prefix("-> ") {
                Some(to) => {
                    let link = self.dir.join(name);
                    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
                    std::os::unix::fs::symlink(to, link).unwrap();
                }
                None => drop(self.file(name, held)),
            }
        }
    }

    /// A file of the sandbox with `text`, its folders made.
    fn file(&self, name: &str, text: &str) -> PathBuf {
        let file = self.dir.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        file
    }

    /// pacman-conf as it names folders of the sandbox, one cache of them missing.
    fn configured(&self) -> &Sandbox {
        let folders = r#"case "$1" in
            CacheDir) printf '%s\n' DIR/pkg/ DIR/missing/ ;;
            DBPath) echo DIR/db/ ;;
            GPGDir) echo DIR/gnupg/ ;;
        esac"#;
        let dir = self.dir.display().to_string();
        self.stand_in("pacman-conf", &folders.replace("DIR", &dir))
    }
}

/// An operation as the program runs it.
fn as_program(op: &str) -> Vec<String> {
    let words = [PROGRAM, "op"].into_iter().chain(op.split(' '));
    words.map(str::to_string).collect()
}

/// An operation as its script runs it.
fn as_script(op: &str) -> Vec<String> {
    let (area, rest) = op.split_once(' ').unwrap();
    let script = format!("{}/scripts/{area}.sh", env!("CARGO_MANIFEST_DIR"));
    let bash = ["/usr/bin/bash", "--noprofile", "--norc", &script];
    let words = bash.into_iter().chain(rest.split(' '));
    words.map(str::to_string).collect()
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // A folder a test closed would stay behind.
        let open = ["-R", "u+rwX", "--"];
        let _ = Command::new("/usr/bin/chmod")
            .args(open)
            .arg(&self.dir)
            .status();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A run that elevates, its programs named on fd 3.
const RUN: &[(&str, &str)] = &[("SM_RUN", "Test"), ("SM_TERMINAL", "off")];

#[test]
fn the_mirror_list_is_read_as_it_is() {
    let sandbox = Sandbox::new("mirrors-list");
    sandbox.stand_in("systemctl", "exit 1");
    let off = sandbox.both("mirrors list", &[]);
    assert_eq!(off.code, Some(0));
    assert!(off.out.contains("\ntimer\toff\n"), "{}", off.out);
    sandbox.stand_in("systemctl", "exit 0");
    assert!(
        sandbox
            .both("mirrors list", &[])
            .out
            .contains("\ntimer\ton\n")
    );
    assert_eq!(
        sandbox.both("mirrors read", &[]).out,
        std::fs::read_to_string("/etc/pacman.d/mirrorlist").unwrap()
    );
}

#[test]
fn a_mirror_list_without_a_server_is_not_saved() {
    let sandbox = Sandbox::new("mirrors-save");
    sandbox.stand_in("sudo", "exit 0");
    let list = sandbox.path("list");
    std::fs::write(&list, "# Server = https://example.org/$repo\n").unwrap();
    let refused = sandbox.both(&format!("mirrors save {list}"), RUN);
    assert_eq!(refused.code, Some(12));
    assert_eq!(refused.calls, ["systemd-inhibit --list"]);

    std::fs::write(&list, " Server = https://example.org/$repo\n").unwrap();
    let saved = sandbox.both(&format!("mirrors save {list}"), RUN);
    assert_eq!(saved.code, Some(0));
    let install = format!("sudo install -m 644 -T -- {list} /etc/pacman.d/mirrorlist.new");
    let rename = "sudo mv -f -- /etc/pacman.d/mirrorlist.new /etc/pacman.d/mirrorlist";
    assert_eq!(saved.calls, ["systemd-inhibit --list", &install, rename]);
    assert_eq!(
        saved.events,
        [format!("cmd\t{install}"), format!("cmd\t{rename}")]
    );
}

#[test]
fn a_failed_program_ends_the_operation_and_says_so() {
    let sandbox = Sandbox::new("mirrors-fail");
    sandbox.stand_in("sudo", "exit 3");
    let list = sandbox.path("list");
    std::fs::write(&list, "Server = https://example.org/$repo\n").unwrap();
    let failed = sandbox.both(&format!("mirrors save {list}"), &[]);
    assert_eq!(failed.code, Some(1));
    assert_eq!(failed.events, ["fail\t3"]);
    assert_eq!(failed.calls.len(), 1);
}

#[test]
fn ranking_tells_a_failure_from_a_list_left_as_it_was() {
    let sandbox = Sandbox::new("mirrors-rank");
    sandbox.stand_in("sudo", "exit 0");
    assert_eq!(sandbox.both("mirrors rank", &[]).code, Some(10));
    sandbox.stand_in("sudo", "exit 1");
    let failed = sandbox.both("mirrors rank", &[]);
    assert_eq!(failed.code, Some(11));
    assert_eq!(failed.calls, ["sudo systemctl start reflector.service"]);
}

#[test]
fn no_operation_ends_with_2() {
    let sandbox = Sandbox::new("unknown");
    assert_eq!(sandbox.both("mirrors nothing", &[]).code, Some(2));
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
    let finished = sandbox.both(&format!("mirrors save {list}"), &[]);
    assert_eq!(finished.code, Some(0));
    assert_eq!(finished.calls.len(), 2, "{:?}", finished.calls);
    // One that dies of it takes the operation with it.
    sandbox.stand_in(
        "sudo",
        r#"kill -INT "$PPID"; /usr/bin/sleep 0.2; kill -INT $$"#,
    );
    let interrupted = sandbox.both(&format!("mirrors save {list}"), &[]);
    assert_eq!(interrupted.code, None);
    assert_eq!(interrupted.calls.len(), 1, "{:?}", interrupted.calls);
}

/// What a stand-in notes about how it was started.
const STARTED: &str = r#"
read -r _ ignored < <(/usr/bin/grep SigIgn /proc/self/status)
if (( 0x$ignored & 1 )); then echo "hangup ignored" >>"${0%/bin/*}/calls"; fi
if [ -n "${SM_PASSWORD:-}" ]; then echo "password flag passed on" >>"${0%/bin/*}/calls"; fi
"#;

#[test]
fn a_closed_terminal_stops_no_program_of_an_operation() {
    let sandbox = Sandbox::new("hangup");
    sandbox.stand_in("sudo", STARTED);
    let ranked = sandbox.both("mirrors rank", &[]);
    assert_eq!(ranked.calls[1], "hangup ignored", "{:?}", ranked.calls);
}

#[test]
fn sudo_gets_the_password_before_the_first_program() {
    let sandbox = Sandbox::new("password");
    let take = format!(
        r#"{STARTED}
        if [ "$1" = --stdin ]; then read -r line; echo "read $line" >>"${{0%/bin/*}}/calls"; fi"#
    );
    sandbox.stand_in("sudo", &take);
    let env = [RUN, &[("SM_PASSWORD", "on")]].concat();
    let taken = sandbox.both_given("mirrors rank", &env, "secret\n");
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
        ["last", "cmd\tsudo systemctl start reflector.service"]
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
    let env = [RUN, &[("SM_PASSWORD", "on")]].concat();
    let locked = sandbox.both_given("mirrors rank", &env, "wrong\n");
    assert_eq!(locked.code, Some(1));
    assert_eq!(locked.events, ["last", "refused"]);

    sandbox.stand_in("faillock", "exit 0");
    let open = sandbox.both_given("mirrors rank", &env, "wrong\n");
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
    let ranked = sandbox.rust("mirrors rank", RUN, "");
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

#[test]
fn the_state_of_the_system_names_the_desktop_of_the_session() {
    let sandbox = Sandbox::new("system-state");
    sandbox.stand_in("pacman", "echo 'pacman 7.1.0-2'");
    let plain = sandbox.both("system state", &[]);
    assert_eq!(plain.code, Some(0));
    assert!(
        plain.out.contains("\npacman\t7.1.0-2\nreboot\t"),
        "{}",
        plain.out
    );
    assert!(plain.out.starts_with("hostname\t"), "{}", plain.out);

    let gnome = [
        ("XDG_CURRENT_DESKTOP", "GNOME"),
        ("XDG_SESSION_TYPE", "wayland"),
    ];
    let without = sandbox.both("system state", &gnome);
    assert!(
        without.out.contains("\ndesktop\tGNOME\nsession\twayland\n"),
        "{}",
        without.out
    );
    sandbox.stand_in("gnome-shell", "echo 'GNOME Shell 49.2'");
    let with = sandbox.both("system state", &gnome);
    assert!(with.out.contains("\ndesktop\tGNOME 49.2\n"), "{}", with.out);
    let other = sandbox.both("system state", &[("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")]);
    assert!(
        other.out.contains("\ndesktop\tubuntu, GNOME\n"),
        "{}",
        other.out
    );

    sandbox.stand_in("pacman", "exit 1");
    assert_eq!(sandbox.both("system state", &[]).events, ["fail\t1"]);
}

#[test]
fn sudo_is_checked_without_a_question() {
    let sandbox = Sandbox::new("system-validate");
    sandbox.stand_in("sudo", "exit 1");
    let asked = sandbox.both("system validate", &[]);
    assert_eq!(asked.code, Some(10));
    assert_eq!(asked.calls, ["sudo --non-interactive --validate"]);
    sandbox.stand_in("sudo", "exit 0");
    assert_eq!(sandbox.both("system validate", &[]).code, Some(0));
}

#[test]
fn the_log_and_the_restart_go_to_systemd() {
    let sandbox = Sandbox::new("system-log");
    sandbox.stand_in("journalctl", r#"echo '{"MESSAGE":"it broke"}'"#);
    sandbox.stand_in("systemctl", "exit 0");
    let errors = sandbox.both("system errors", &[]);
    assert_eq!(errors.out, "{\"MESSAGE\":\"it broke\"}\n");
    let listed = "journalctl --boot --priority=3 --lines=500 --output=json --all --no-pager";
    assert_eq!(errors.calls, [listed]);
    assert_eq!(
        sandbox.both("system reboot", &[]).calls,
        ["systemctl reboot"]
    );
}

#[test]
fn firmware_with_nothing_to_update_is_no_failure() {
    let sandbox = Sandbox::new("firmware");
    sandbox.stand_in("fwupdmgr", "echo '{}'; exit 2");
    let none = sandbox.both("firmware list", &[]);
    assert_eq!((none.code, &*none.out), (Some(0), "{}\n"));
    sandbox.stand_in("fwupdmgr", "exit 1");
    assert_eq!(sandbox.both("firmware list", &[]).events, ["fail\t1"]);

    sandbox.stand_in("sudo", r#"if [ "$2" = update ]; then exit 2; fi"#);
    let quiet = sandbox.both("firmware update", RUN);
    assert_eq!(quiet.code, Some(0));
    let update = "sudo fwupdmgr update --assume-yes --no-reboot-check --no-unreported-check";
    assert_eq!(
        quiet.events,
        [
            "step\trefresh",
            "cmd\tsudo fwupdmgr refresh --force",
            "step\tupdate",
            &format!("cmd\t{update}"),
        ]
    );
    let asking = sandbox.both("firmware update", &[("SM_TERMINAL", "on")]);
    assert_eq!(
        asking.calls[1],
        "sudo fwupdmgr update --no-reboot-check --no-unreported-check"
    );

    sandbox.stand_in("sudo", "exit 1");
    assert_eq!(sandbox.both("firmware update", &[]).code, Some(10));
}

#[test]
fn services_are_listed_per_scope_and_changed_only_as_offered() {
    let sandbox = Sandbox::new("services");
    let answers = r#"case "$*" in
        *show*) printf 'gdm.service\n\n  dbus-broker.service\n' ;;
        *) echo "[\"$*\"]" ;;
    esac"#;
    sandbox.stand_in("systemctl", answers);
    sandbox.stand_in("journalctl", "echo \"$*\"");
    sandbox.stand_in("sudo", "exit 0");
    let system = sandbox.both("services list system", &[]);
    assert_eq!(system.code, Some(0));
    assert!(
        system
            .out
            .ends_with("session\tgdm.service\nsession\tdbus-broker.service\n")
    );
    let user = sandbox.both("services list user", &[]);
    assert_eq!(
        user.out,
        "units\t[\"--user list-units --type=service --all --output=json --no-pager\"]\n\
         files\t[\"--user list-unit-files --type=service --output=json --no-pager\"]\n"
    );
    // A script ends at a missing argument without saying where.
    assert_eq!(sandbox.rust("services list", &[], "").events, ["fail\t1"]);

    let log = sandbox.both("services log user pipewire.service", &[]);
    assert_eq!(
        log.out,
        "--user-unit pipewire.service -n 30 --output=json --all --no-pager\n"
    );
    let log = sandbox.both("services log system sshd.service", &[]);
    assert_eq!(
        log.out,
        "--unit sshd.service -n 30 --output=json --all --no-pager\n"
    );

    let stopped = sandbox.both("services system stop sshd.service", RUN);
    assert_eq!(stopped.calls[1], "sudo systemctl stop -- sshd.service");
    let started = sandbox.both("services user start pipewire.service", &[]);
    assert_eq!(
        started.calls,
        ["systemctl --user start -- pipewire.service"]
    );
    for refused in [
        "services system mask sshd.service",
        "services user edit a.service",
    ] {
        let refused = sandbox.both(refused, &[]);
        assert_eq!(
            (refused.code, &refused.events[..]),
            (Some(1), &["fail\t1".to_string()][..])
        );
        assert!(refused.calls.is_empty(), "{:?}", refused.calls);
    }
}

/// pacman with two orphans and one other package installed.
const ORPHANS: &str = r#"case "$*" in
    -Qdtq) printf 'lib-a\nlib-b\n' ;;
    "-Qi -- lib-a lib-b")
        printf '%s\n' 'Name            : lib-a' 'Description     : Size : none' \
            'Installed Size  : 1.50 MiB' '' 'Name            : lib-b' 'Installed Size  : 12.00 KiB'
        ;;
    -Qq) echo kept ;;
esac"#;

/// The builds of AUR helpers in the sandbox: one of an installed package, one of an installed
/// base, and two that are left over, one of them with a closed folder and a file of two names.
fn builds(sandbox: &Sandbox) -> [PathBuf; 2] {
    sandbox.file("db/local/split-1/desc", "%NAME%\nsplit\n\n%BASE%\nbase\n");
    sandbox.file("home/.cache/paru/clone/kept/PKGBUILD", "kept");
    sandbox.file("home/.cache/paru/clone/base/PKGBUILD", "base");
    sandbox.file("home/.cache/paru/clone/.hidden/PKGBUILD", "hidden");
    sandbox.file("home/.cache/paru/clone/packages.aur", "no folder");
    let old = sandbox.file("home/.cache/paru/clone/old/PKGBUILD", "1234567");
    let old = old.parent().unwrap().to_path_buf();
    std::fs::hard_link(old.join("PKGBUILD"), old.join("again")).unwrap();
    std::os::unix::fs::symlink("PKGBUILD", old.join("link")).unwrap();
    sandbox.file("home/.cache/paru/clone/old/pkg/old/usr/bin/old", "closed");
    let closed = std::fs::Permissions::from_mode(0o000);
    std::fs::set_permissions(old.join("pkg"), closed).unwrap();
    let fixed = std::fs::Permissions::from_mode(0o444);
    std::fs::set_permissions(old.join("PKGBUILD"), fixed).unwrap();
    let gone = sandbox.dir.join("home/.cache/yay/gone");
    std::fs::create_dir_all(&gone).unwrap();
    [old, gone]
}

#[test]
fn the_plan_sizes_orphans_cache_and_builds() {
    let sandbox = Sandbox::new("cleanup-plan");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("pacman", "exit 1");
    sandbox.stand_in("pacman-conf", "exit 0");
    let none = sandbox.both("cleanup plan", &[]);
    assert_eq!((none.code, &*none.out, &*none.err), (Some(0), "", ""));
    assert_eq!(none.calls, ["pacman -Qdtq", "pacman-conf CacheDir"]);
    // A script says `fail` on fd 3 for a list it could not get, and goes on all the same.
    sandbox.stand_in("pacman-conf", "exit 1");
    let unlisted = sandbox.rust("cleanup plan", &[], "");
    assert_eq!((unlisted.code, unlisted.events.len()), (Some(0), 0));
    assert_eq!(sandbox.bash("cleanup plan", &[], "").code, Some(0));

    sandbox.stand_in("pacman", ORPHANS).configured();
    sandbox.file("pkg/a-1.pkg.tar.zst", "123");
    sandbox.file("pkg/a-1.pkg.tar.zst.sig", "1");
    sandbox.file("pkg/b-1.pkg.tar.zst", "12345");
    let candidates = r#"case "$*" in
        *--uninstalled*) printf '%s\n' '==> Candidate packages:' DIR/pkg/b-1.pkg.tar.zst DIR/pkg/a-1.pkg.tar.zst ;;
        *) printf '%s\n' '==> Candidate packages:' DIR/pkg/a-1.pkg.tar.zst DIR/pkg/a-1.pkg.tar.zst.sig '' '==> finished dry run: 1 candidates' ;;
    esac"#;
    sandbox.stand_in("paccache", &candidates.replace("DIR", &dir));
    builds(&sandbox);
    let plan = sandbox.both("cleanup plan", &[]);
    assert_eq!(plan.code, Some(0));
    assert_eq!(
        plan.out,
        format!(
            "orphan\tlib-a\t1.50 MiB\norphan\tlib-b\t12.00 KiB\n\
             cache\t{dir}/pkg/a-1.pkg.tar.zst\t3\ncache\t{dir}/pkg/b-1.pkg.tar.zst\t5\n\
             aur\t{dir}/home/.cache/paru/clone/old\t15\naur\t{dir}/home/.cache/yay/gone\t0\n"
        )
    );
    let listed = format!("paccache --dryrun -vv --nocolor --cachedir={dir}/pkg");
    assert_eq!(
        plan.calls,
        [
            "pacman -Qdtq",
            "pacman -Qi -- lib-a lib-b",
            "pacman-conf CacheDir",
            &format!("{listed} --keep 3"),
            &format!("{listed} --uninstalled --keep 0"),
            "pacman -Qq",
            "pacman-conf DBPath",
        ]
    );
    let elsewhere = format!("{dir}/home/.cache/");
    let moved = sandbox.both("cleanup plan", &[("XDG_CACHE_HOME", &elsewhere)]);
    assert!(
        moved
            .out
            .ends_with(&format!("\naur\t{elsewhere}/yay/gone\t0\n")),
        "{}",
        moved.out
    );
}

#[test]
fn the_plan_ends_where_a_tool_it_needs_fails() {
    let sandbox = Sandbox::new("cleanup-plan-fail");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("pacman-conf", "exit 0");
    sandbox.stand_in("pacman", "echo lib-a; exit 2");
    let unlisted = sandbox.both("cleanup plan", &[]);
    assert_eq!(
        (unlisted.code, &*unlisted.out, &unlisted.events[..]),
        (Some(1), "", &["fail\t2".to_string()][..])
    );

    let broken = r#"if [ "$1" = -Qi ]; then
        printf '%s\n' 'Name            : lib-a' 'Installed Size  : 1.50 MiB'
        exit 3
    fi
    echo lib-a"#;
    sandbox.stand_in("pacman", broken);
    let partial = sandbox.both("cleanup plan", &[]);
    assert_eq!(partial.out, "orphan\tlib-a\t1.50 MiB\n");
    assert_eq!(partial.events, ["fail\t3"]);
    assert_eq!(partial.calls, ["pacman -Qdtq", "pacman -Qi -- lib-a"]);

    sandbox.stand_in("pacman", "exit 1").configured();
    sandbox.file("pkg/a-1.pkg.tar.zst", "123");
    sandbox.stand_in("paccache", "exit 4");
    let unchosen = sandbox.both("cleanup plan", &[]);
    assert_eq!(unchosen.events, ["fail\t4"]);
    assert_eq!(unchosen.calls.len(), 3, "{:?}", unchosen.calls);

    sandbox.stand_in("paccache", &format!("echo {dir}/pkg/gone.pkg.tar.zst"));
    let vanished = sandbox.both("cleanup plan", &[]);
    assert_eq!(
        (vanished.code, &*vanished.out, &vanished.events[..]),
        (Some(1), "", &["fail\t1".to_string()][..])
    );

    sandbox.stand_in("paccache", "exit 0");
    builds(&sandbox);
    sandbox.stand_in("pacman", r#"if [ "$1" = -Qdtq ]; then exit 1; fi"#);
    sandbox.stand_in("pacman-conf", r#"if [ "$1" = DBPath ]; then exit 5; fi"#);
    let unread = sandbox.both("cleanup plan", &[]);
    assert_eq!(unread.events, ["fail\t5"]);
    assert_eq!(unread.out, "");
}

#[test]
fn the_plan_asks_docker_only_while_it_runs_and_may_be_asked() {
    let sandbox = Sandbox::new("cleanup-docker");
    sandbox.stand_in("pacman", "exit 1");
    sandbox.stand_in("pacman-conf", "exit 0");
    let usage = r#"case "$*" in
        --version) echo 'Docker version 29' ;;
        *--verbose*) echo '{"Images":[]}' ;;
        *) printf '%s\n' '{"Type":"Images"}' '{"Type":"Build Cache"}' ;;
    esac"#;
    sandbox.stand_in("docker", usage);
    let unit = |active: &str, socket: &str| {
        let answers = r#"case "$1" in
            cat) echo '[Unit]' ;;
            is-active) ACTIVE ;;
            show) SOCKET ;;
        esac"#;
        let answers = answers.replace("ACTIVE", active).replace("SOCKET", socket);
        sandbox.stand_in("systemctl", &answers);
    };
    let asked = ["pacman -Qdtq", "pacman-conf CacheDir", "docker --version"];
    let with = |more: &[&'static str]| [&asked[..], more].concat();

    sandbox.stand_in("systemctl", "exit 1");
    let none = sandbox.both("cleanup plan", &[]);
    assert_eq!((none.code, &*none.out), (Some(0), ""));
    assert_eq!(none.calls, with(&["systemctl cat docker.service"]));

    unit("exit 3", "exit 9");
    let stopped = sandbox.both("cleanup plan", &[]);
    assert_eq!(stopped.out, "docker\tstopped\n");
    let active = "systemctl is-active --quiet docker.service";
    assert_eq!(
        stopped.calls,
        with(&["systemctl cat docker.service", active])
    );

    unit("exit 0", "echo '/nowhere/docker.sock (Stream)'");
    let denied = sandbox.both("cleanup plan", &[]);
    assert_eq!(denied.out, "docker\tdenied\n");
    let listens = "systemctl show --property=Listen --value docker.socket";
    assert_eq!(denied.calls[5], listens, "{:?}", denied.calls);
    assert_eq!(denied.calls.len(), 6);

    unit("exit 0", "exit 9");
    let unknown = sandbox.both("cleanup plan", &[]);
    assert_eq!(
        (&*unknown.out, &unknown.events[..]),
        ("", &["fail\t9".to_string()][..])
    );

    let socket = sandbox.file("docker.sock", "").display().to_string();
    unit("exit 0", &format!("echo '{socket} (Stream)'"));
    let ready = sandbox.both_at_once("cleanup plan");
    assert_eq!(
        ready.out,
        "docker\tready\ndocker-df\t{\"Type\":\"Images\"}\ndocker-df\t{\"Type\":\"Build Cache\"}\n\
         docker-du\t{\"Images\":[]}\n"
    );
    let df = format!("docker --host unix://{socket} system df");
    assert_eq!(
        ready.calls[..3],
        [
            format!("{df} --format json"),
            format!("{df} --verbose --format json"),
            "docker --version".to_string(),
        ]
    );
    assert_eq!((ready.calls.len(), &*ready.err), (8, ""));

    for failing in ["*--verbose*", "*system*"] {
        let fails = format!(r#"case "$*" in {failing}) exit 1 ;; esac; echo '{{}}'"#);
        sandbox.stand_in("docker", &fails);
        let failed = sandbox.both_at_once("cleanup plan");
        assert_eq!((failed.code, &*failed.out), (Some(0), "docker\tfailed\n"));
    }
}

#[test]
fn the_plan_lists_the_unused_images_of_podman() {
    let sandbox = Sandbox::new("cleanup-podman");
    sandbox.stand_in("pacman", "exit 1");
    sandbox.stand_in("pacman-conf", "exit 0");
    let storage = |images: &str| {
        let answers = r#"case "$1" in
            system) printf '%s\n' '{"Type":"Images"}' '{"Type":"Containers"}' ;;
            images) IMAGES ;;
        esac"#;
        sandbox.stand_in("podman", &answers.replace("IMAGES", images));
    };
    storage(r"printf 'a:b\t123\n<none>:<none>\t456\n'");
    let trace = [("SM_TERMINAL", "off")];
    let ready = sandbox.both("cleanup plan", &trace);
    assert_eq!(
        ready.out,
        "podman\tready\npodman-df\t{\"Type\":\"Images\"}\npodman-df\t{\"Type\":\"Containers\"}\n\
         podman-image\ta:b\t123\npodman-image\t<none>:<none>\t456\n"
    );
    let (images, each) = (
        "podman images --filter containers=false --format",
        r#"{{.Repository}}:{{.Tag}}{{"\t"}}{{.ID}}"#,
    );
    assert_eq!(
        ready.calls[2..],
        [
            "podman --version",
            "podman system df --format {{json .}}",
            &format!("{images} {each}"),
        ]
    );
    assert_eq!(
        ready.events[2..],
        [
            "cmd\tpodman --version",
            "cmd\tpodman system df --format '{{json .}}'",
            &format!("cmd\t{images} '{each}'"),
        ]
    );

    storage("true");
    let unused = sandbox.both("cleanup plan", &[]);
    assert_eq!(
        unused.out,
        "podman\tready\npodman-df\t{\"Type\":\"Images\"}\npodman-df\t{\"Type\":\"Containers\"}\n"
    );

    storage("exit 125");
    let failed = sandbox.both("cleanup plan", &[]);
    assert_eq!((failed.code, &*failed.out), (Some(0), "podman\tfailed\n"));
    sandbox.stand_in("podman", r#"if [ "$1" = system ]; then exit 125; fi"#);
    let failed = sandbox.both("cleanup plan", &[]);
    assert_eq!(&*failed.out, "podman\tfailed\n");
    assert_eq!(failed.calls.len(), 4, "{:?}", failed.calls);
}

#[test]
fn the_clean_up_takes_only_its_parts_and_waits_for_a_build() {
    let sandbox = Sandbox::new("cleanup-parts");
    sandbox.stand_in("pgrep", "echo 4711; exit 0");
    let unknown = sandbox.both("cleanup run orphans everything", &[]);
    assert_eq!(
        (unknown.code, &unknown.events[..]),
        (Some(1), &["fail\t1".to_string()][..])
    );
    assert!(unknown.calls.is_empty(), "{:?}", unknown.calls);

    let building = sandbox.both("cleanup run cache aur", &[]);
    assert_eq!(
        (building.code, &*building.out, &building.events[..]),
        (Some(14), "", &[][..])
    );
    assert_eq!(building.calls, ["pgrep -x makepkg"]);

    sandbox.stand_in("pgrep", "exit 2");
    let unknown = sandbox.both("cleanup run aur", &[]);
    assert_eq!(
        (unknown.code, &unknown.events[..]),
        (Some(1), &["fail\t2".to_string()][..])
    );
}

#[test]
fn the_clean_up_removes_each_part_with_its_tool() {
    let sandbox = Sandbox::new("cleanup-run");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in("pacman", ORPHANS).configured();
    sandbox.file("pkg/a-1.pkg.tar.zst", "123");
    for tool in ["sudo", "flatpak", "podman"] {
        sandbox.stand_in(tool, "exit 0");
    }
    let unit = r#"if [ "$1" = show ]; then echo '/run/docker.sock (Stream)'; fi"#;
    sandbox.stand_in("systemctl", unit);
    let all = "cleanup run podman docker flatpak aur cache orphans";
    let cleaned = |run: &dyn Fn() -> Outcome| {
        let [old, gone] = builds(&sandbox);
        let outcome = run();
        assert!(!old.exists() && !gone.exists(), "{outcome:?}");
        let kept = ["kept", "base", ".hidden", "packages.aur"];
        assert!(kept.iter().all(|k| old.with_file_name(k).exists()));
        outcome
    };
    let script = cleaned(&|| sandbox.bash(all, RUN, ""));
    let program = cleaned(&|| sandbox.rust(all, RUN, ""));
    assert_eq!(program, script);
    assert_eq!(program.code, Some(0));
    let trimmed = format!("sudo paccache --remove --cachedir={dir}/pkg");
    let pruned = "sudo docker --host unix:///run/docker.sock";
    let ran = [
        "pgrep -x makepkg",
        "pacman -Qdtq",
        "step orphans",
        "sudo pacman -Rns --noconfirm -- lib-a lib-b",
        "step cache",
        "pacman-conf CacheDir",
        &format!("{trimmed} --keep 3"),
        &format!("{trimmed} --uninstalled --keep 0"),
        "pacman -Qq",
        "pacman-conf DBPath",
        "step aur",
        "step flatpak",
        "flatpak uninstall --unused --assumeyes --noninteractive",
        "systemctl is-active --quiet docker.service",
        "step docker",
        "systemctl show --property=Listen --value docker.socket",
        &format!("{pruned} image prune --all --force"),
        &format!("{pruned} builder prune --all --force"),
        "podman --version",
        "step podman",
        "podman image prune --all --force",
    ];
    let events = ran.map(|line| match line.strip_prefix("step ") {
        Some(step) => format!("step\t{step}"),
        None => format!("cmd\t{line}"),
    });
    assert_eq!(program.events, events);
    let calls: Vec<&str> = ran
        .into_iter()
        .filter(|l| !l.starts_with("step "))
        .collect();
    assert_eq!(program.calls[1..], calls);

    let asking = sandbox.both(
        "cleanup run orphans flatpak docker podman",
        &[("SM_TERMINAL", "on")],
    );
    assert_eq!(
        asking.calls,
        [
            "pacman -Qdtq",
            "sudo pacman -Rns -- lib-a lib-b",
            "flatpak uninstall --unused",
            "systemctl is-active --quiet docker.service",
            "systemctl show --property=Listen --value docker.socket",
            &format!("{pruned} image prune --all"),
            &format!("{pruned} builder prune --all"),
            "podman --version",
            "podman image prune --all",
        ]
    );

    sandbox.stand_in("sudo", "exit 3");
    let failed = sandbox.both("cleanup run orphans cache", &[]);
    assert_eq!(failed.events, ["step\torphans", "fail\t3"]);
}

#[test]
fn the_clean_up_passes_over_what_is_not_there() {
    let sandbox = Sandbox::new("cleanup-nothing");
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in("pacman", "exit 1");
    sandbox.stand_in("pacman-conf", "exit 0");
    sandbox.stand_in("systemctl", "exit 3");
    let nothing = sandbox.both("cleanup run orphans cache aur docker podman", &[]);
    assert_eq!((nothing.code, &*nothing.err), (Some(0), ""));
    assert_eq!(nothing.events, ["step\tcache"]);
    assert_eq!(
        nothing.calls,
        [
            "pgrep -x makepkg",
            "pacman -Qdtq",
            "pacman-conf CacheDir",
            "systemctl is-active --quiet docker.service",
        ]
    );
    let untaken = sandbox.both("cleanup run", &[]);
    assert_eq!((untaken.code, untaken.calls.len()), (Some(0), 0));
}

#[test]
fn the_repair_removes_only_a_lock_nobody_holds() {
    let sandbox = Sandbox::new("repair-run");
    sandbox.configured().stand_in("sudo", "exit 0");
    let missing = sandbox.both("repair run", &[]);
    assert_eq!(
        (missing.code, &missing.events[..]),
        (Some(1), &["fail\t1".to_string()][..])
    );
    assert_eq!(missing.calls, ["pacman-conf DBPath"]);

    // The database through a link, as a process names the lock where it really lies.
    let lock = sandbox.file("var/db.lck", "");
    std::os::unix::fs::symlink("var", sandbox.dir.join("db")).unwrap();
    let lock = lock.canonicalize().unwrap().display().to_string();
    let held = format!("sudo find /proc/*/fd -maxdepth 1 -lname {lock} -print -quit");
    let upgrade = [
        "step\tkeyring",
        "cmd\tsudo pacman -Sy --needed archlinux-keyring",
        "step\tupgrade",
        "cmd\tsudo pacman -Su",
    ];

    sandbox.stand_in("sudo", r#"if [ "$1" = find ]; then exit 1; fi"#);
    let stale = sandbox.both("repair run", RUN);
    assert_eq!(stale.code, Some(0));
    let removed = format!("sudo rm -f -- {lock}");
    let before = [
        "cmd\tpacman-conf DBPath".to_string(),
        format!("cmd\t{held}"),
        "step\tlock".to_string(),
        format!("cmd\t{removed}"),
    ];
    assert_eq!(stale.events[..4], before);
    assert_eq!(stale.events[4..], upgrade);
    assert_eq!(stale.calls[2..4], [held.clone(), removed]);

    let holder = r#"if [ "$1" = find ]; then echo /proc/1/fd/7; exit 1; fi"#;
    sandbox.stand_in("sudo", holder);
    let running = sandbox.both("repair run", &[]);
    assert_eq!((running.code, &running.events[..]), (Some(10), &[][..]));
    assert_eq!(running.calls, ["pacman-conf DBPath", &held]);

    std::fs::remove_file(sandbox.dir.join("var/db.lck")).unwrap();
    sandbox.stand_in("sudo", "exit 0");
    let free = sandbox.both("repair run", RUN);
    assert_eq!(free.events[1..], upgrade);

    sandbox.stand_in("sudo", "exit 6");
    let failed = sandbox.both("repair run", &[]);
    assert_eq!(failed.events, ["step\tkeyring", "fail\t6"]);
    sandbox.stand_in("pacman-conf", "exit 7");
    assert_eq!(sandbox.both("repair run", &[]).events, ["fail\t7"]);
}

#[test]
fn the_keyring_is_built_beside_the_old_one() {
    let sandbox = Sandbox::new("repair-keyring");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pacman-conf", &format!("echo {dir}/keys/"));
    let elsewhere = sandbox.both("repair keyring", &[]);
    assert_eq!(elsewhere.code, Some(11));
    assert_eq!(elsewhere.calls, ["pacman-conf GPGDir"]);

    sandbox.configured();
    let gpg = format!("{dir}/gnupg");
    let built = [
        format!("sudo rm -rf -- {gpg}.new {gpg}.old"),
        format!("sudo pacman-key --gpgdir {gpg}.new --init"),
        format!("sudo pacman-key --gpgdir {gpg}.new --populate"),
        format!("sudo gpgconf --homedir {gpg}.new --kill all"),
    ];
    let moved = [
        format!("sudo mv -- {gpg}.new {gpg}"),
        format!("sudo rm -rf -- {gpg}.old"),
    ];
    let first = sandbox.both("repair keyring", &[]);
    assert_eq!(first.code, Some(0));
    assert_eq!(first.calls[1..5], built);
    assert_eq!(first.calls[5..], moved);

    std::fs::create_dir(&gpg).unwrap();
    let anew = sandbox.both("repair keyring", &[]);
    assert_eq!(anew.calls[1..5], built);
    assert_eq!(anew.calls[5], format!("sudo mv -- {gpg} {gpg}.old"));
    assert_eq!(anew.calls[6..], moved);

    sandbox.stand_in("sudo", r#"if [ "$1" = pacman-key ]; then exit 8; fi"#);
    let failed = sandbox.both("repair keyring", &[]);
    assert_eq!(failed.events, ["fail\t8"]);
    assert_eq!(failed.calls.len(), 3, "{:?}", failed.calls);
}

#[test]
fn altered_files_name_their_package_for_a_reinstall() {
    let sandbox = Sandbox::new("repair-files");
    let report = |lines: &[&str]| {
        let said: Vec<String> = lines
            .iter()
            .map(|line| match line.strip_prefix("! ") {
                Some(line) => format!("echo '{line}' >&2"),
                None => format!("echo '{line}'"),
            })
            .collect();
        sandbox.stand_in("sudo", &format!("{}\nexit 1", said.join("\n")));
    };
    sandbox.stand_in("pacman", "printf '%s\\n' zsh bash gawk");
    report(&[
        "! warning: bash: /usr/bin/bash (Size mismatch)",
        "bash: 100 total files, 1 altered file",
        "! warning: yay: /usr/bin/yay (No such file or directory)",
        "! warning: zsh: /usr/bin/zsh (Modification time mismatch)",
        "! backup file: zsh: /etc/zsh/zshenv (Size mismatch)",
        "! warning: gawk: /usr/bin/gawk (SHA256 checksum mismatch)",
        "! warning: bash: /usr/bin/sh (Symlink path mismatch)",
        "one: 1 total file, 0 altered files",
    ]);
    let altered = sandbox.both("repair files", &[]);
    assert_eq!(altered.code, Some(0));
    assert_eq!(
        altered.out,
        "warning: bash: /usr/bin/bash (Size mismatch)\n\
         warning: yay: /usr/bin/yay (No such file or directory)\n\
         warning: zsh: /usr/bin/zsh (Modification time mismatch)\n\
         warning: gawk: /usr/bin/gawk (SHA256 checksum mismatch)\n\
         warning: bash: /usr/bin/sh (Symlink path mismatch)\n\
         foreign, not reinstalled: yay\n"
    );
    assert_eq!(
        altered.events,
        ["step\tcheck", "found\tbash", "found\tgawk"]
    );
    assert_eq!(altered.calls, ["sudo pacman -Qkk", "pacman -Qqn"]);

    sandbox.stand_in("pacman", "exit 9");
    assert_eq!(
        sandbox.both("repair files", &[]).events,
        ["step\tcheck", "fail\t9"]
    );

    report(&[
        "! warning: zsh: /usr/bin/zsh (Permissions mismatch)",
        "zsh: 2 total files, 0 altered files",
    ]);
    let intact = sandbox.both("repair files", &[]);
    assert_eq!(
        intact.out,
        "warning: zsh: /usr/bin/zsh (Permissions mismatch)\n"
    );
    assert_eq!(intact.calls, ["sudo pacman -Qkk"]);

    report(&["! error: failed to initialize alpm library"]);
    let unchecked = sandbox.both("repair files", &[]);
    assert_eq!((unchecked.code, &*unchecked.out), (Some(12), ""));
    assert_eq!(unchecked.err, "error: failed to initialize alpm library\n");
}

#[test]
fn packages_are_reinstalled_only_on_a_system_up_to_date() {
    let sandbox = Sandbox::new("repair-reinstall");
    sandbox.stand_in("sudo", "exit 0");
    for pending in [
        "echo 'linux 6.1 -> 6.2'",
        "echo 'bash 5 -> 6 [ignored]'; echo 'linux 6.1 -> 6.2'; exit 2",
    ] {
        sandbox.stand_in("pacman", pending);
        let behind = sandbox.both("repair reinstall bash gawk", &[]);
        assert_eq!(behind.code, Some(13), "{pending}");
        assert_eq!(behind.calls, ["pacman -Qu"]);
    }
    // A check that fails counts as one that found nothing.
    for current in ["exit 1", "echo 'bash 5 -> 6 [ignored]'", "exit 2"] {
        sandbox.stand_in("pacman", current);
        let reinstalled = sandbox.both("repair reinstall bash gawk", &[]);
        assert_eq!(reinstalled.code, Some(0), "{current}");
        assert_eq!(
            reinstalled.calls,
            ["pacman -Qu", "sudo pacman -S -- bash gawk"]
        );
    }
    sandbox.stand_in("sudo", "exit 1");
    assert_eq!(
        sandbox.both("repair reinstall bash", &[]).events,
        ["fail\t1"]
    );
}

/// Where snapper keeps the root of this machine, so a snapshot comes before a change.
fn snapshots() -> bool {
    Path::new("/etc/snapper/configs/root").exists()
}

#[test]
fn configuration_updates_are_listed_and_compared() {
    let sandbox = Sandbox::new("pacnew-list");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("pacdiff", "printf '%s\\n' /etc/a.pacnew /etc/b.pacsave");
    let listed = sandbox.both("pacnew list", &[]);
    assert_eq!(
        (listed.code, &*listed.out),
        (Some(0), "/etc/a.pacnew\n/etc/b.pacsave\n")
    );
    assert_eq!(listed.calls, ["pacdiff --output"]);
    sandbox.stand_in("pacdiff", "exit 3");
    assert_eq!(sandbox.both("pacnew list", &[]).events, ["fail\t3"]);

    sandbox.stand_in("diff", r#"/usr/bin/diff "$@""#);
    let gone = sandbox.both(&format!("pacnew diff {dir}/etc/gone.pacnew"), &[]);
    assert_eq!((gone.code, gone.calls.len()), (Some(10), 0));
    // A script ends at a missing argument without saying where.
    assert_eq!(sandbox.rust("pacnew diff", &[], "").events, ["fail\t1"]);

    sandbox.file("etc/a.conf", "one\n");
    sandbox.file("etc/a.conf.pacnew", "one\ntwo\n");
    let differs = sandbox.both(&format!("pacnew diff {dir}/etc/a.conf.pacnew"), &[]);
    assert_eq!(differs.code, Some(0));
    assert!(
        differs.out.starts_with(&format!("--- {dir}/etc/a.conf\t")),
        "{}",
        differs.out
    );
    assert!(
        differs.out.ends_with("\n@@ -1 +1,2 @@\n one\n+two\n"),
        "{}",
        differs.out
    );
    let compared = format!("diff --unified --new-file -- {dir}/etc/a.conf {dir}/etc/a.conf.pacnew");
    assert_eq!(differs.calls, [compared]);

    sandbox.file("etc/a.conf", "one\ntwo\n");
    let same = sandbox.both(&format!("pacnew diff {dir}/etc/a.conf.pacnew"), &[]);
    assert_eq!((same.code, &*same.out), (Some(0), ""));

    // The configuration of a .pacsave is gone, and the file after its last ending of pacman.
    sandbox.file("etc/b.pacnew.pacsave", "kept\n");
    let saved = sandbox.both(&format!("pacnew diff {dir}/etc/b.pacnew.pacsave"), &[]);
    assert_eq!(saved.code, Some(0));
    assert!(
        saved.out.ends_with("\n@@ -0,0 +1 @@\n+kept\n"),
        "{}",
        saved.out
    );
    assert_eq!(
        saved.calls,
        [format!(
            "diff --unified --new-file -- {dir}/etc/b.pacnew {dir}/etc/b.pacnew.pacsave"
        )]
    );

    sandbox.stand_in("diff", "echo partly; exit 2");
    let unread = sandbox.both(&format!("pacnew diff {dir}/etc/a.conf.pacnew"), &[]);
    assert_eq!(
        (unread.code, &*unread.out, unread.events.len()),
        (Some(10), "partly\n", 0)
    );
}

#[test]
fn a_configuration_update_is_taken_or_dropped_only_while_pacdiff_lists_it() {
    let sandbox = Sandbox::new("pacnew-take");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in(
        "pacdiff",
        "printf '%s\\n' /etc/pacman.conf.pacnew /etc/b.pacsave",
    );
    for unlisted in [
        "take /etc/other.pacnew",
        "keep /etc/other.pacnew",
        "merge /etc/other.pacnew",
        "take /etc/pacman.conf",
        "keep /etc/b",
        "take /etc/pacman.conf.pacnew.",
    ] {
        let unlisted = sandbox.both(&format!("pacnew {unlisted}"), RUN);
        assert_eq!(unlisted.code, Some(11));
        assert_eq!(
            unlisted.calls,
            ["systemd-inhibit --list", "pacdiff --output"]
        );
        assert_eq!(unlisted.events, ["cmd\tpacdiff --output"]);
    }

    let moved = "sudo mv -f -- /etc/pacman.conf.pacnew /etc/pacman.conf";
    let taken = sandbox.both("pacnew take /etc/pacman.conf.pacnew", RUN);
    assert_eq!(taken.code, Some(0));
    assert_eq!(taken.calls[1..], ["pacdiff --output", moved]);
    assert_eq!(
        taken.events,
        ["cmd\tpacdiff --output", &format!("cmd\t{moved}")]
    );
    let kept = sandbox.both("pacnew keep /etc/b.pacsave", RUN);
    assert_eq!(kept.code, Some(0));
    let removed = "sudo rm -f -- /etc/b.pacsave";
    assert_eq!(kept.calls[1..], ["pacdiff --output", removed]);
    assert_eq!(
        kept.events,
        ["cmd\tpacdiff --output", &format!("cmd\t{removed}")]
    );

    sandbox.stand_in("sudo", "exit 4");
    for failing in ["take /etc/pacman.conf.pacnew", "keep /etc/b.pacsave"] {
        let failed = sandbox.both(&format!("pacnew {failing}"), &[]);
        assert_eq!(
            (failed.code, &failed.events[..]),
            (Some(1), &["fail\t4".to_string()][..])
        );
    }
    sandbox.stand_in("pacdiff", "echo /etc/b.pacsave; exit 5");
    for unknown in ["take", "keep", "merge"] {
        let unknown = sandbox.both(&format!("pacnew {unknown} /etc/b.pacsave"), &[]);
        assert_eq!(unknown.events, ["fail\t5"]);
        assert_eq!(unknown.calls, ["pacdiff --output"]);
    }
}

#[test]
fn an_account_database_is_never_replaced() {
    let sandbox = Sandbox::new("pacnew-accounts");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("snapper", "exit 0");
    let files = [
        "/etc/passwd",
        "/etc/group",
        "/etc/shadow",
        "/etc/gshadow",
        "/etc/sudoers",
    ];
    for file in files {
        sandbox.stand_in("pacdiff", &format!("echo {file}.pacnew"));
        let refused = sandbox.both(&format!("pacnew take {file}.pacnew"), &[]);
        assert_eq!((refused.code, &*refused.out), (Some(14), ""), "{file}");
        assert_eq!(refused.calls, ["pacdiff --output"], "{file}");
        assert!(refused.events.is_empty(), "{file}: {:?}", refused.events);
    }
    // The new version of one may still go.
    let dropped = sandbox.both("pacnew keep /etc/sudoers.pacnew", &[]);
    assert_eq!(dropped.calls[1], "sudo rm -f -- /etc/sudoers.pacnew");
}

#[test]
fn a_snapshot_holds_the_configuration_before_it_changes() {
    let sandbox = Sandbox::new("pacnew-snapshot");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pacdiff", "echo /etc/pacman.conf.pacnew");
    let moved = "sudo mv -f -- /etc/pacman.conf.pacnew /etc/pacman.conf";
    let without = sandbox.both("pacnew take /etc/pacman.conf.pacnew", &[]);
    assert_eq!(without.calls, ["pacdiff --output", moved]);
    assert!(without.events.is_empty(), "{:?}", without.events);

    sandbox.stand_in("snapper", "exit 0");
    let with = sandbox.both("pacnew take /etc/pacman.conf.pacnew", &[]);
    assert_eq!(with.code, Some(0));
    let snapshot = "sudo snapper -c root create --cleanup-algorithm number --description \
                    system-manager: /etc/pacman.conf";
    if !snapshots() {
        assert_eq!(with.calls, ["pacdiff --output", moved]);
        return;
    }
    assert_eq!(with.calls, ["pacdiff --output", snapshot, moved]);
    assert_eq!(with.events, ["step\tsnapshot"]);
    let traced = sandbox.both("pacnew take /etc/pacman.conf.pacnew", RUN);
    assert_eq!(
        traced.events[1..3],
        [
            "step\tsnapshot",
            "cmd\tsudo snapper -c root create --cleanup-algorithm number --description \
             'system-manager: /etc/pacman.conf'"
        ]
    );

    sandbox.stand_in("sudo", r#"if [ "$1" = snapper ]; then exit 6; fi"#);
    let failed = sandbox.both("pacnew take /etc/pacman.conf.pacnew", &[]);
    assert_eq!(failed.events, ["step\tsnapshot", "fail\t6"]);
    assert_eq!(failed.calls, ["pacdiff --output", snapshot]);
}

/// sudo for a merge in the sandbox: it copies, moves and removes there and nowhere else, and
/// tells a mode and an owner no file of the sandbox has.
const AS_ROOT: &str = r#"inside() { case "${!#}" in "${0%/bin/*}"/*) ;; *) exit 9 ;; esac; }
case "$1" in
    test) [ -e "$3" ] ;;
    stat) echo '640 0 3' ;;
    install) inside "$@"; /usr/bin/cp -- "${@: -2:1}" "${!#}" ;;
    mv) inside "$@"; /usr/bin/mv -f -- "$4" "$5" ;;
    rm) inside "$@"; /usr/bin/rm -f -- "$4" ;;
esac"#;

/// A diff tool that notes the language it runs in, then does `body` with the copies.
fn diff_tool(sandbox: &Sandbox, tool: &str, body: &str) {
    let noted = r#"echo "LC_ALL=${LC_ALL-unset}" >>"${0%/bin/*}/calls""#;
    sandbox.stand_in(tool, &format!("{noted}\n{body}"));
}

#[test]
fn a_merge_goes_into_the_configuration_with_its_owner_and_mode() {
    let sandbox = Sandbox::new("pacnew-merge");
    let dir = sandbox.dir.display().to_string();
    let (target, file) = (
        format!("{dir}/etc/a.conf"),
        format!("{dir}/etc/a.conf.pacnew"),
    );
    let merge = format!("pacnew merge {file}");
    sandbox.stand_in("sudo", AS_ROOT);
    sandbox.stand_in("pacdiff", &format!("echo {file}"));
    let pending = || {
        sandbox.file("etc/a.conf", "current\n");
        sandbox.file("etc/a.conf.pacnew", "new\n");
    };
    let untouched = [
        ("etc/a.conf".to_string(), "current\n".to_string()),
        ("etc/a.conf.pacnew".to_string(), "new\n".to_string()),
    ];
    let (work, own) = (
        format!("{dir}/tmp/tmp.*"),
        format!(
            "-o {} -g {}",
            rustix::process::geteuid().as_raw(),
            rustix::process::getegid().as_raw()
        ),
    );
    let copied = [
        "pacdiff --output".to_string(),
        format!("sudo test -e {target}"),
        format!("sudo install -m 0600 {own} -- {target} {work}/current"),
        format!("sudo install -m 0600 {own} -- {file} {work}/new"),
    ];

    sandbox.file("etc/a.conf.pacnew", "new\n");
    let gone = sandbox.both(&merge, &[]);
    assert_eq!(gone.code, Some(10));
    assert_eq!(gone.calls, copied[..2]);

    pending();
    let no_tool = sandbox.both(&merge, &[]);
    assert_eq!((no_tool.code, &no_tool.events[..]), (Some(15), &[][..]));
    assert_eq!(no_tool.calls, copied);
    assert_eq!(sandbox.tree(), untouched);

    // Only this user enters the folder of the copies.
    let entered = r#"/usr/bin/stat -c 'folder %a' "${1%/*}" >>"${0%/bin/*}/calls""#;
    diff_tool(&sandbox, "meld", entered);
    let meld = [("SM_DIFF", "meld")];
    let unmerged = sandbox.both(&merge, &meld);
    assert_eq!((unmerged.code, &unmerged.events[..]), (Some(12), &[][..]));
    assert_eq!(unmerged.calls[..4], copied);
    assert_eq!(
        unmerged.calls[4..],
        [
            &*format!("meld {work}/current {work}/new"),
            "LC_ALL=unset",
            "folder 700"
        ]
    );
    assert_eq!(sandbox.tree(), untouched);

    // The tool saves on the left what the right holds too.
    diff_tool(&sandbox, "meld", r#"/usr/bin/cat "$2" >>"$1""#);
    let env = [RUN, &meld].concat();
    let merged = sandbox.both_of(&merge, &[], &env, &pending);
    assert_eq!(merged.code, Some(0));
    let written = [
        format!("meld {work}/current {work}/new"),
        "LC_ALL=unset".to_string(),
        format!("sudo stat -L -c %a %u %g -- {target}"),
        format!("sudo install -m 640 -o 0 -g 3 -- {work}/current {target}.sm-new"),
        format!("sudo mv -f -- {target}.sm-new {target}"),
        format!("sudo rm -f -- {file}"),
    ];
    assert_eq!(merged.calls[1..5], copied);
    assert_eq!(merged.calls[5..], written);
    assert_eq!(
        sandbox.tree(),
        [("etc/a.conf".to_string(), "current\nnew\n".to_string())]
    );
    let traced: Vec<String> = [&copied[..], &written[..1], &written[2..]]
        .concat()
        .iter()
        .map(|call| format!("cmd\t{}", call.replace("%a %u %g", "'%a %u %g'")))
        .collect();
    assert_eq!(merged.events, traced);

    diff_tool(&sandbox, "kdiff3", r#"echo merged >"$4""#);
    let kdiff3 = sandbox.both_of(&merge, &[], &[("SM_DIFF", "kdiff3")], &pending);
    assert_eq!(kdiff3.code, Some(0));
    assert_eq!(
        kdiff3.calls[4..6],
        [
            format!("kdiff3 {work}/current {work}/new -o {work}/current"),
            "LC_ALL=unset".to_string()
        ]
    );
    assert_eq!(
        sandbox.tree(),
        [("etc/a.conf".to_string(), "merged\n".to_string())]
    );

    sandbox.stand_in(
        "sudo",
        &format!("{AS_ROOT}\nif [ \"$1\" = stat ]; then exit 7; fi"),
    );
    let unknown = sandbox.both_of(&merge, &[], &[("SM_DIFF", "kdiff3")], &pending);
    assert_eq!(unknown.events, ["fail\t7"]);
    assert_eq!(sandbox.tree(), untouched);
}

#[test]
fn vim_merges_on_the_terminal_of_the_run() {
    let sandbox = Sandbox::new("pacnew-vim");
    let dir = sandbox.dir.display().to_string();
    let file = format!("{dir}/etc/a.conf.pacnew");
    let merge = format!("pacnew merge {file}");
    sandbox.stand_in("sudo", AS_ROOT);
    sandbox.stand_in("pacdiff", &format!("echo {file}"));
    let pending = || {
        sandbox.file("etc/a.conf", "current\n");
        sandbox.file("etc/a.conf.pacnew", "new\n");
    };
    let vim = [("SM_DIFF", "vim")];
    diff_tool(&sandbox, "vim", r#"echo merged >>"$2""#);
    let merged = sandbox.both_of(&merge, &[], &vim, &pending);
    assert_eq!(merged.code, Some(0));
    assert_eq!(merged.events, ["terminal\ton", "terminal\toff"]);
    assert_eq!(
        merged.calls[4..6],
        [
            format!("vim -d {dir}/tmp/tmp.*/current {dir}/tmp/tmp.*/new"),
            "LC_ALL=unset".to_string()
        ]
    );
    assert_eq!(
        sandbox.tree(),
        [("etc/a.conf".to_string(), "current\nmerged\n".to_string())]
    );

    diff_tool(&sandbox, "vim", r#"echo merged >>"$2"; exit 3"#);
    let failed = sandbox.both_of(&merge, &[], &vim, &pending);
    assert_eq!(failed.code, Some(1));
    assert_eq!(failed.events, ["terminal\ton", "terminal\toff", "fail\t3"]);
    assert_eq!(failed.calls.len(), 6, "{:?}", failed.calls);
    assert_eq!(sandbox.tree().len(), 2);

    diff_tool(&sandbox, "meld", "exit 4");
    let failed = sandbox.both_of(&merge, &[], &[("SM_DIFF", "meld")], &pending);
    assert_eq!(failed.events, ["fail\t4"]);
    assert_eq!(sandbox.tree().len(), 2);

    // A tool that took the copy away merged nothing that could go in.
    diff_tool(&sandbox, "meld", r#"/usr/bin/rm "$1""#);
    let removed = sandbox.both_of(&merge, &[], &[("SM_DIFF", "meld")], &pending);
    assert_eq!(removed.events, ["fail\t1"]);
    assert_eq!(sandbox.tree().len(), 2);
}

#[test]
fn sudoers_goes_in_only_where_it_parses() {
    let sandbox = Sandbox::new("pacnew-sudoers");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in(
        "sudo",
        &format!("{AS_ROOT}\nif [ \"$1\" = visudo ]; then exit 1; fi"),
    );
    diff_tool(&sandbox, "meld", r#"echo broken >>"$1""#);
    let meld = [("SM_DIFF", "meld")];
    for name in ["etc/sudoers", "etc/sudoers.d/admins"] {
        let file = format!("{dir}/{name}.pacnew");
        sandbox.stand_in("pacdiff", &format!("echo {file}"));
        let pending = || {
            sandbox.file(name, "current\n");
            sandbox.file(&format!("{name}.pacnew"), "new\n");
        };
        let invalid = sandbox.both_of(&format!("pacnew merge {file}"), &[], &meld, &pending);
        assert_eq!((invalid.code, &*invalid.out), (Some(13), ""), "{name}");
        assert_eq!(
            invalid.calls[6..],
            [format!(
                "sudo visudo --check --file {dir}/tmp/tmp.*/current"
            )],
            "{name}"
        );
        assert_eq!(sandbox.tree().len(), 2, "{name}");
        sandbox.restore(&[]);
    }

    sandbox.stand_in(
        "sudo",
        &format!("{AS_ROOT}\nif [ \"$1\" = visudo ]; then echo parsed; fi"),
    );
    let file = format!("{dir}/etc/sudoers.d/admins.pacnew");
    let pending = || {
        sandbox.file("etc/sudoers.d/admins", "current\n");
        sandbox.file("etc/sudoers.d/admins.pacnew", "new\n");
    };
    let valid = sandbox.both_of(&format!("pacnew merge {file}"), &[], &meld, &pending);
    assert_eq!((valid.code, &*valid.out), (Some(0), ""));
    assert_eq!(valid.calls.len(), 11, "{:?}", valid.calls);
    assert_eq!(
        sandbox.tree(),
        [(
            "etc/sudoers.d/admins".to_string(),
            "current\nbroken\n".to_string()
        )]
    );
}

#[test]
fn a_merge_takes_its_snapshot_only_once_something_changes() {
    let sandbox = Sandbox::new("pacnew-merge-snapshot");
    let dir = sandbox.dir.display().to_string();
    let (target, file) = (
        format!("{dir}/etc/a.conf"),
        format!("{dir}/etc/a.conf.pacnew"),
    );
    sandbox.stand_in("sudo", AS_ROOT);
    sandbox.stand_in("snapper", "exit 0");
    sandbox.stand_in("pacdiff", &format!("echo {file}"));
    let pending = || {
        sandbox.file("etc/a.conf", "current\n");
        sandbox.file("etc/a.conf.pacnew", "new\n");
    };
    let meld = [("SM_DIFF", "meld")];
    diff_tool(&sandbox, "meld", "");
    let unmerged = sandbox.both_of(&format!("pacnew merge {file}"), &[], &meld, &pending);
    assert_eq!((unmerged.code, &unmerged.events[..]), (Some(12), &[][..]));

    diff_tool(&sandbox, "meld", r#"echo merged >>"$1""#);
    let merged = sandbox.both_of(&format!("pacnew merge {file}"), &[], &meld, &pending);
    assert_eq!(merged.code, Some(0));
    if !snapshots() {
        assert_eq!((merged.calls.len(), merged.events.len()), (10, 0));
        return;
    }
    assert_eq!(merged.events, ["step\tsnapshot"]);
    let snapshot = "sudo snapper -c root create --cleanup-algorithm number --description";
    assert_eq!(
        merged.calls[6..8],
        [
            format!("{snapshot} system-manager: {target}"),
            format!("sudo stat -L -c %a %u %g -- {target}")
        ]
    );
}

#[test]
fn a_merge_that_a_signal_ends_leaves_no_copy_behind() {
    let sandbox = Sandbox::new("pacnew-merge-signal");
    let dir = sandbox.dir.display().to_string();
    let file = format!("{dir}/etc/shadow.pacnew");
    sandbox.stand_in("sudo", AS_ROOT);
    sandbox.stand_in("pacdiff", &format!("echo {file}"));
    let pending = || {
        sandbox.file("etc/shadow", "current\n");
        sandbox.file("etc/shadow.pacnew", "new\n");
    };
    let untouched = [
        ("etc/shadow".to_string(), "current\n".to_string()),
        ("etc/shadow.pacnew".to_string(), "new\n".to_string()),
    ];
    // The interrupt of a terminal reaches the tool too, a request to end only the operation.
    for ended in [
        r#"kill -INT "$PPID"; /usr/bin/sleep 0.3; kill -INT $$"#,
        r#"kill -TERM "$PPID"; /usr/bin/sleep 0.3"#,
    ] {
        sandbox.stand_in("meld", ended);
        let stopped = sandbox.both_of(
            &format!("pacnew merge {file}"),
            &[],
            &[("SM_DIFF", "meld")],
            &pending,
        );
        assert_eq!((stopped.code, &*stopped.out), (None, ""), "{ended}");
        assert_eq!(stopped.calls.len(), 5, "{:?}", stopped.calls);
        assert_eq!(sandbox.tree(), untouched, "{ended}");
    }
}

const SERVICE: &str = "home/.config/systemd/user/system-manager-notify.service";
const TIMER: &str = "home/.config/systemd/user/system-manager-notify.timer";
const WANTS: &str = "home/.config/systemd/user/timers.target.wants/system-manager-notify.timer";
const ENTRY: &str = "home/.local/share/applications/system-manager.desktop";
const THEME: &str = "home/.local/share/icons/hicolor";
const ICON: &str = "home/.local/share/icons/hicolor/scalable/apps/system-manager.svg";
const SYMBOLIC: &str = "home/.local/share/icons/hicolor/symbolic/apps/system-manager-symbolic.svg";

/// What `desktop apply` lays out for a program, announcing every so often.
fn laid_out(program: &str, every: &str) -> Vec<(String, String)> {
    let about = "[Unit]\nDescription=Announce system updates\n";
    let service =
        format!("{about}\n[Service]\nType=oneshot\nExecStart=\"{program}\" notify --new\n");
    let timer = format!(
        "{about}\n[Timer]\nOnStartupSec=2min\nOnUnitActiveSec={every}\n\n[Install]\n\
         WantedBy=timers.target\n"
    );
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=System Manager\nIcon=system-manager\n\
         Exec=\"{program}\" --window\nTerminal=false\nCategories=System;\n\
         StartupWMClass=system-manager\n"
    );
    let icon = include_str!("../scripts/data/desktop-icon.svg");
    let symbolic = include_str!("../scripts/data/desktop-icon-symbolic.svg");
    [
        (SERVICE, &*service),
        (TIMER, &*timer),
        (WANTS, "-> ../system-manager-notify.timer"),
        (ENTRY, &*entry),
        (ICON, icon),
        (SYMBOLIC, symbolic),
    ]
    .map(|(name, held)| (name.to_string(), held.to_string()))
    .to_vec()
}

/// Sets the time a file of the sandbox was changed to long ago, and tells whether it still is.
fn aged(sandbox: &Sandbox, name: &str, set: bool) -> bool {
    let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let file = std::fs::File::open(sandbox.dir.join(name)).unwrap();
    if set {
        file.set_modified(long_ago).unwrap();
    }
    file.metadata().unwrap().modified().unwrap() == long_ago
}

fn systemctl(calls: &[&str]) -> Vec<String> {
    let user = |call: &&str| format!("systemctl --user {call}");
    calls.iter().map(user).collect()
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
    let first = sandbox.both_of("desktop apply", &hourly, &[], &fresh);
    assert_eq!((first.code, &*first.out), (Some(0), ""));
    assert_eq!(
        first.calls,
        systemctl(&["show-environment", reload, known, start])
    );
    let installed = laid_out(program, "1h");
    assert_eq!(sandbox.tree(), installed);

    // A start that changes nothing touches nothing.
    aged(&sandbox, THEME, true);
    let again = sandbox.both_of("desktop apply", &hourly, &[], &|| ());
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
    let renewed = sandbox.both_of("desktop apply", &hourly, &[], &stale);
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
    let weekly = [program, "on", "weekly", "off"];
    let slower = sandbox.both_of("desktop apply", &weekly, &[], &other);
    assert_eq!(
        slower.calls,
        systemctl(&["show-environment", reload, known, start])
    );
    assert_eq!(sandbox.tree(), laid_out(program, "1w"));
    assert!(aged(&sandbox, THEME, false));
    let daily = [program, "on", "daily", "off"];
    sandbox.both_of("desktop apply", &daily, &[], &other);
    assert_eq!(sandbox.tree()[1], laid_out(program, "1d")[1]);

    let off = [program, "off", "off", "off"];
    let removed = sandbox.both_of("desktop apply", &off, &[], &other);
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
    sandbox.both_of("desktop apply", &off, &[], &drawn);
    assert_eq!(sandbox.tree(), []);
    assert!(aged(&sandbox, THEME, false));
    let one = || {
        sandbox.restore(&installed[5..]);
        aged(&sandbox, THEME, true);
    };
    let nothing = sandbox.both_of("desktop apply", &off, &[], &one);
    assert_eq!((nothing.calls.len(), sandbox.tree().len()), (0, 0));
    assert!(!aged(&sandbox, THEME, false));

    let entry_only = [program, "on", "off", "off"];
    let kept = sandbox.both_of("desktop apply", &entry_only, &[], &fresh);
    assert_eq!(kept.calls.len(), 0, "{:?}", kept.calls);
    assert_eq!(sandbox.tree(), installed[3..]);
    let timer_only = [program, "off", "hourly", "off"];
    sandbox.both_of("desktop apply", &timer_only, &[], &fresh);
    assert_eq!(sandbox.tree(), installed[..3]);
}

#[test]
fn the_timer_waits_for_a_service_manager_that_reads_it() {
    let sandbox = Sandbox::new("desktop-manager");
    let program = "/opt/system-manager";
    let timer = "system-manager-notify.timer";
    let known = &*format!("cat {timer}");
    let installed = laid_out(program, "1h");
    let fresh = || sandbox.restore(&[]);
    let there = || sandbox.restore(&installed);
    let (on, off) = (
        [program, "on", "hourly", "off"],
        [program, "on", "off", "off"],
    );

    // In an installer's chroot no service manager answers.
    sandbox.stand_in("systemctl", "exit 1");
    let alone = sandbox.both_of("desktop apply", &on, &[], &fresh);
    assert_eq!(alone.code, Some(0));
    assert_eq!(alone.calls, systemctl(&["show-environment"]));
    assert_eq!(sandbox.tree(), installed);
    let alone = sandbox.both_of("desktop apply", &off, &[], &there);
    assert_eq!(
        alone.calls,
        systemctl(&["show-environment", "show-environment"])
    );
    assert_eq!(sandbox.tree(), installed[3..]);

    // A throwaway configuration lies where the manager does not look.
    sandbox.stand_in("systemctl", r#"if [ "$2" = cat ]; then exit 1; fi"#);
    let unread = sandbox.both_of("desktop apply", &on, &[], &fresh);
    assert_eq!(
        unread.calls,
        systemctl(&["show-environment", "daemon-reload", known])
    );
    let unread = sandbox.both_of("desktop apply", &off, &[], &there);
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

    for (failing, state, args) in [
        ("daemon-reload", &fresh as &dyn Fn(), on),
        ("start", &there, on),
        ("stop", &there, off),
        ("daemon-reload", &there, off),
    ] {
        let fails = format!(r#"if [ "$2" = {failing} ]; then exit 5; fi"#);
        sandbox.stand_in("systemctl", &fails);
        let failed = sandbox.both_of("desktop apply", &args, &[], state);
        assert_eq!(
            (failed.code, &failed.events[..]),
            (Some(1), &["fail\t5".to_string()][..]),
            "{failing}"
        );
        let last = failed.calls.last().unwrap();
        assert!(
            last.starts_with(&format!("systemctl --user {failing}")),
            "{last}"
        );
    }
}

#[test]
fn the_menu_entry_takes_no_program_it_could_not_quote() {
    let sandbox = Sandbox::new("desktop-refused");
    sandbox.stand_in("systemctl", "exit 0");
    for unusable in ["/opt/a\"b", "/opt/a\\b", "/opt/a`b", "/opt/a$b", "/opt/a%b"] {
        let args = [unusable, "on", "hourly", "on"];
        let refused = sandbox.both_of("desktop apply", &args, &[], &|| ());
        assert_eq!((refused.code, &*refused.out), (Some(10), ""), "{unusable}");
        assert!(refused.calls.is_empty() && refused.events.is_empty());
    }
    let args = ["/opt/system-manager", "on", "monthly", "off"];
    let unknown = sandbox.both_of("desktop apply", &args, &[], &|| ());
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
    let moved = sandbox.both_of("desktop apply", &args, &env, &|| sandbox.restore(&[]));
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

/// The folder of the update indicator among the data of the sandbox's user.
const EXTENSION: &str = "home/.local/share/gnome-shell/extensions/arch-update@RaphaelRochet";

/// Whether a package installed the update indicator on this machine.
fn packaged() -> bool {
    Path::new("/usr/share/gnome-shell/extensions/arch-update@RaphaelRochet/metadata.json").is_file()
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
    if !packaged() {
        let missing = sandbox.both_of("desktop apply", &args, &[], &|| ());
        assert_eq!(
            (missing.code, &missing.events[..]),
            (Some(1), &["fail\t1".to_string()][..])
        );
        assert!(missing.calls.is_empty(), "{:?}", missing.calls);
    }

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
    let direct: Vec<String> = commands
        .iter()
        .flat_map(|(key, arguments)| {
            let value = format!("'\"{program}\" {arguments}'");
            [
                format!("{} {value}", schema("set", key)),
                schema("get", key),
            ]
        })
        .collect();

    // In an installer's chroot no session bus answers.
    let private = sandbox.both_of("desktop apply", &args, &[], &|| ());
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
    let session = sandbox.both_of("desktop apply", &args, &bus, &|| ());
    assert_eq!(session.calls, direct);
    let empty = [("DBUS_SESSION_BUS_ADDRESS", "")];
    assert_eq!(
        sandbox
            .both_of("desktop apply", &args, &empty, &|| ())
            .calls,
        through
    );
    let _socket = std::os::unix::net::UnixListener::bind(sandbox.dir.join("runtime/bus")).unwrap();
    assert_eq!(
        sandbox.both_of("desktop apply", &args, &[], &|| ()).calls,
        direct
    );

    // GSettings prints a string that holds a single quote in double ones.
    let quoted = ["/opt/it's/system-manager", "off", "off", "on"];
    let single = sandbox.both_of("desktop apply", &quoted, &[], &|| ());
    assert_eq!(single.code, Some(0));
    assert_eq!(
        single.calls[4],
        format!(
            "{} {}",
            schema("set", "package-manager"),
            r#""\"/opt/it's/system-manager\" --window""#
        )
    );

    let other = GSETTINGS.replace(r#"/usr/bin/cat "$kept/$5""#, "echo \"'other'\"");
    sandbox.stand_in("gsettings", &other);
    let unset = sandbox.both_of("desktop apply", &args, &[], &|| ());
    assert_eq!((unset.code, &unset.events[..]), (Some(13), &[][..]));
    assert_eq!(unset.calls, direct[..2]);
    sandbox.stand_in("gsettings", r#"if [ "$3" = get ]; then exit 1; fi"#);
    let unread = sandbox.both_of("desktop apply", &args, &[], &|| ());
    assert_eq!((unread.code, unread.calls.len()), (Some(13), 2));
    sandbox.stand_in("gsettings", "exit 2");
    let failed = sandbox.both_of("desktop apply", &args, &[], &|| ());
    assert_eq!(failed.events, ["fail\t2"]);
    assert_eq!(failed.calls, direct[..1]);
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

fn closed(id: &str) -> String {
    format!(
        "busctl --user --timeout=5s call org.freedesktop.Notifications \
         /org/freedesktop/Notifications org.freedesktop.Notifications CloseNotification u {id}"
    )
}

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
        sandbox.both_of("desktop notify", &args, &[], &|| ())
    };

    sandbox.stand_in("timeout", "echo 17 >&4; echo open");
    let opened = notify("Update");
    assert_eq!(
        (opened.code, &*opened.out),
        (Some(0), "shown\tbus1 :1.42 17\nchosen\topen\n")
    );
    assert_eq!(
        opened.calls,
        [ASKED[0], ASKED[1], &sent("--action=open=Update ")]
    );
    assert_eq!(notify("").calls[2], sent(""));

    sandbox.stand_in("timeout", "echo ' 18 ' >&4; exit 124");
    let standing = notify("Update");
    assert_eq!(
        (standing.code, &*standing.out),
        (Some(0), "shown\tbus1 :1.42 18\nstanding\n")
    );

    // Each line of what the desktop answers is a choice, the last also without its end.
    sandbox.stand_in("timeout", r"printf 'open\n  spaced\t\n\nlast'");
    let several = notify("Update");
    assert_eq!(
        several.out,
        "chosen\topen\nchosen\tspaced\nchosen\t\nchosen\tlast\n"
    );
    sandbox.stand_in("timeout", r"printf 'open\n \t'");
    assert_eq!(notify("Update").out, "chosen\topen\n");
    sandbox.stand_in("timeout", "exit 0");
    assert_eq!(notify("Update").out, "");

    for no_id in ["echo soon >&4", "echo 1a >&4", "echo >&4"] {
        sandbox.stand_in("timeout", &format!("{no_id}; echo open"));
        assert_eq!(notify("Update").out, "chosen\topen\n", "{no_id}");
    }

    sandbox.stand_in("timeout", "echo 19 >&4; echo open; exit 1");
    let failed = notify("Update");
    assert_eq!(
        (failed.code, &*failed.out, &failed.events[..]),
        (
            Some(1),
            "shown\tbus1 :1.42 19\n",
            &["fail\t1".to_string()][..]
        )
    );

    // Without a server to name, the id names nothing.
    sandbox.stand_in("timeout", "echo 17 >&4; echo open");
    sandbox.stand_in(
        "busctl",
        r#"case "$*" in *GetNameOwner*) exit 1 ;; esac; echo 's "bus1"'"#,
    );
    let unnamed = notify("Update");
    assert_eq!((unnamed.code, &*unnamed.out), (Some(0), "chosen\topen\n"));
    assert_eq!(unnamed.calls.len(), 3, "{:?}", unnamed.calls);
    sandbox.stand_in("busctl", "exit 1");
    assert_eq!(notify("Update").calls.len(), 2);
}

#[test]
fn a_notification_takes_the_place_of_the_one_standing() {
    let sandbox = Sandbox::new("desktop-replace");
    sandbox.stand_in("busctl", SERVER);
    sandbox.stand_in("timeout", "echo 17 >&4; exit 124");
    let notify = |handle: &str| {
        let args = ["Title", "Text", "", "5", handle];
        sandbox.both_of("desktop notify", &args, &[], &|| ())
    };
    let sent = "timeout 5 notify-send --app-name=System Manager \
                --icon=/usr/share/pixmaps/archlinux-logo.svg \
                --hint=string:desktop-entry:system-manager --wait --id-fd=4 -- Title Text";

    let replaced = notify("bus1 :1.42 16");
    assert_eq!(replaced.out, "shown\tbus1 :1.42 17\nstanding\n");
    assert_eq!(
        replaced.calls,
        [ASKED[0], ASKED[1], &closed("16"), ASKED[0], ASKED[1], sent]
    );
    // An id names a notification only for the server that gave it.
    for gone in ["bus1 :1.7 16", "bus0 :1.42 16", "16"] {
        let fresh = notify(gone);
        assert_eq!(fresh.calls, [ASKED[0], ASKED[1], ASKED[0], ASKED[1], sent]);
    }
    assert_eq!(notify("").calls, [ASKED[0], ASKED[1], sent]);

    // The specification answers the close of one already gone with an error.
    let refuses =
        format!("{SERVER}\ncase \"$*\" in *CloseNotification*) echo gone; exit 1 ;; esac");
    sandbox.stand_in("busctl", &refuses);
    let after = notify("bus1 :1.42 16");
    assert_eq!(
        (after.code, &*after.out),
        (Some(0), "gone\nshown\tbus1 :1.42 17\nstanding\n")
    );
    assert_eq!(after.calls.len(), 6);
}

#[test]
fn a_notification_tells_its_handle_while_it_still_waits() {
    use std::io::{BufRead, Read};
    let sandbox = Sandbox::new("desktop-shown");
    sandbox.stand_in("busctl", SERVER);
    let waits = r#"echo 17 >&4
        for _ in {1..100}; do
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
    assert_eq!(handle, "shown\tbus1 :1.42 17\n");
    sandbox.file("seen", "");
    let mut chosen = String::new();
    out.read_to_string(&mut chosen).unwrap();
    assert_eq!(chosen, "chosen\tseen\n");
    assert_eq!(shown.wait().unwrap().code(), Some(0));
}

#[test]
fn a_standing_notification_is_closed_where_its_server_still_runs() {
    let sandbox = Sandbox::new("desktop-close");
    sandbox.stand_in("busctl", SERVER);
    let close = |handle: &[&str]| sandbox.both_of("desktop close", handle, &[], &|| ());
    let standing = close(&["bus1 :1.42 16"]);
    assert_eq!((standing.code, &*standing.out), (Some(0), ""));
    assert_eq!(standing.calls, [ASKED[0], ASKED[1], &closed("16")]);
    assert_eq!(close(&["bus1 :1.7 16"]).calls, ASKED);
    for none in [&[""][..], &[]] {
        let none = close(none);
        assert_eq!(
            (none.code, none.calls.len(), none.events.len()),
            (Some(0), 0, 0)
        );
    }

    sandbox.stand_in("busctl", r#"case "$*" in *GetId) exit 1 ;; esac"#);
    let unreached = close(&["bus1 :1.42 16"]);
    assert_eq!((unreached.code, unreached.calls.len()), (Some(0), 1));
    let refuses = format!("{SERVER}\ncase \"$*\" in *CloseNotification*) exit 1 ;; esac");
    sandbox.stand_in("busctl", &refuses);
    let failed = close(&["bus1 :1.42 16"]);
    assert_eq!(
        (failed.code, &failed.events[..]),
        (Some(1), &["fail\t1".to_string()][..])
    );
}

#[test]
fn the_manager_opens_as_a_unit_of_its_own() {
    let sandbox = Sandbox::new("desktop-open");
    sandbox.stand_in("systemd-run", "exit 0");
    let args = ["/opt/my tools/system-manager", "upgrade"];
    let opened = sandbox.both_of("desktop open", &args, &[], &|| ());
    assert_eq!(opened.code, Some(0));
    assert_eq!(
        opened.calls,
        ["systemd-run --user --collect --quiet -- /opt/my tools/system-manager upgrade"]
    );
    sandbox.stand_in("systemd-run", "exit 3");
    assert_eq!(
        sandbox.both("desktop open /opt/sm", &[]).events,
        ["fail\t3"]
    );
}

#[test]
fn the_extension_comes_and_goes_through_the_running_shell() {
    let sandbox = Sandbox::new("desktop-extension");
    let dir = sandbox.dir.display().to_string();
    let traced = [("SM_TERMINAL", "off")];
    let install = "busctl --user --timeout=300s call org.gnome.Shell /org/gnome/Shell \
                   org.gnome.Shell.Extensions InstallRemoteExtension s arch-update@RaphaelRochet";
    sandbox.stand_in("busctl", r#"echo 's "successful"'"#);
    let installed = sandbox.both("desktop extension-install", &traced);
    assert_eq!((installed.code, &*installed.out), (Some(0), ""));
    assert_eq!(installed.calls, [install]);
    assert_eq!(installed.events, [format!("cmd\t{install}")]);
    for refused in [
        r#"echo 's "cancelled"'"#,
        r#"echo 's "successful"'; exit 1"#,
        "exit 1",
    ] {
        sandbox.stand_in("busctl", refused);
        let refused = sandbox.both("desktop extension-install", &[]);
        assert_eq!((refused.code, refused.events.len()), (Some(11), 0));
    }

    for tool in ["gsettings", "gnome-extensions"] {
        sandbox.stand_in(tool, "exit 0");
    }
    if !packaged() {
        let absent = sandbox.both("desktop extension-remove", &[]);
        assert_eq!((absent.code, absent.calls.len()), (Some(0), 0));
    }
    sandbox.file(&format!("{EXTENSION}/metadata.json"), "{}");
    let removed = sandbox.both("desktop extension-remove", &traced);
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
    let named = sandbox.both("desktop extension-remove", &[("XDG_DATA_HOME", &data)]);
    assert_eq!(
        named.calls[0],
        ran[0].replace("share/gnome-shell", "share//gnome-shell")
    );

    sandbox.stand_in(
        "gnome-extensions",
        r#"if [ "$1" = disable ]; then exit 4; fi"#,
    );
    let failed = sandbox.both("desktop extension-remove", &[]);
    assert_eq!(failed.events, ["fail\t4"]);
    assert_eq!(failed.calls, ran[..2]);
    sandbox.stand_in("gsettings", "exit 5");
    let failed = sandbox.both("desktop extension-remove", &[]);
    assert_eq!(
        (&failed.events[..], failed.calls.len()),
        (&["fail\t5".to_string()][..], 1)
    );
}
