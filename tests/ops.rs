//! Operations as the program runs them, out of reach of the system: every program that would
//! change it is a stand-in that notes how it was called. Until the scripts are gone, each
//! operation runs as its script too, and both must do the same.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

const PROGRAM: &str = env!("CARGO_BIN_EXE_system-manager");

/// Programs of the system that only read, or write where they are told, which a script calls.
const TOOLS: &[&str] = &[
    "awk", "cat", "cmp", "date", "find", "flock", "grep", "install", "mkdir", "mktemp", "rm",
    "sed", "sort", "stat", "tail", "tr",
];

struct Sandbox {
    dir: PathBuf,
}

#[derive(Debug, PartialEq)]
struct Outcome {
    code: Option<i32>,
    out: String,
    /// What it wrote to fd 3, without the lines that differ by nature.
    events: Vec<String>,
    /// The stand-ins as they were called, in order.
    calls: Vec<String>,
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let dir = std::env::temp_dir().join(format!("sm-ops-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["bin", "runtime", "home"] {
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

    /// Runs `command` with fd 3 for its events and `given` on fd 4 and 5.
    fn run(&self, command: &[String], env: &[(&str, &str)], given: &str) -> Outcome {
        let (events, calls, password) =
            (self.path("events"), self.path("calls"), self.path("given"));
        for file in [&events, &calls] {
            std::fs::write(file, "").unwrap();
        }
        std::fs::write(&password, given).unwrap();
        let wrap = format!(r#"exec "$@" 3>>'{events}' 4<'{password}' 5<'{password}'"#);
        let out = Command::new("/usr/bin/bash")
            .args(["-c", &wrap, "_"])
            .args(command)
            .env_clear()
            .env("PATH", self.path("bin"))
            .env("HOME", self.path("home"))
            .env("XDG_RUNTIME_DIR", self.path("runtime"))
            .envs([("LC_ALL", "C.UTF-8"), ("SM_AUR", ""), ("SM_FLATPAK", "off")])
            .env("SUDO_PROMPT", "[sudo] password (system-manager): ")
            .envs(env.iter().copied())
            .output()
            .unwrap();
        let lines = |file: &str| -> Vec<String> {
            let text = std::fs::read_to_string(file).unwrap();
            text.lines().map(str::to_string).collect()
        };
        let events = lines(&events)
            .into_iter()
            .filter(|line| !line.is_empty())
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
            events,
            calls: lines(&calls),
        }
    }

    fn rust(&self, op: &str, env: &[(&str, &str)], given: &str) -> Outcome {
        let mut command = vec![PROGRAM.to_string(), "op".to_string()];
        command.extend(op.split(' ').map(str::to_string));
        self.run(&command, env, given)
    }

    fn bash(&self, op: &str, env: &[(&str, &str)], given: &str) -> Outcome {
        let (area, rest) = op.split_once(' ').unwrap();
        let script = format!("{}/scripts/{area}.sh", env!("CARGO_MANIFEST_DIR"));
        let mut command = vec!["/usr/bin/bash".to_string(), "--noprofile".to_string()];
        command.extend(["--norc".to_string(), script]);
        command.extend(rest.split(' ').map(str::to_string));
        self.run(&command, env, given)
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
}

impl Drop for Sandbox {
    fn drop(&mut self) {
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
