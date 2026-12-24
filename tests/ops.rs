//! Operations as the program runs them, out of reach of the system: every program that would
//! change it is a stand-in that notes how it was called.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

const PROGRAM: &str = env!("CARGO_BIN_EXE_system-manager");

struct Sandbox {
    dir: PathBuf,
    /// Where its commands run, for one that works in the folder it is started in.
    cwd: Option<PathBuf>,
    /// Whether an operation has something to read on its stdin.
    input: bool,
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

/// Whether a pair is a field of what the interface gives an operation, named small, and not a
/// variable of its environment.
fn given_by_the_interface(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
}

/// What the interface gives an operation, by the pairs that name a field. `terminal` says that
/// a page shows it, with verbose output where on.
fn given_as(env: &[(&str, &str)]) -> String {
    let mut given = serde_json::Map::new();
    for (name, value) in env.iter().filter(|(name, _)| given_by_the_interface(name)) {
        let on = Value::from(*value == "on");
        match *name {
            "terminal" => {
                given.insert("shown".into(), true.into());
                given.insert("verbose".into(), on);
            }
            "flatpak" | "password" => drop(given.insert(name.to_string(), on)),
            _ => drop(given.insert(name.to_string(), Value::from(*value))),
        }
    }
    Value::from(given).to_string()
}

/// An event in a line, its text as in a call. Of a failure only the code: where it was is a
/// line of the source, which moves with every change.
fn event(told: &Value) -> String {
    if let Some(name) = told.as_str() {
        return name.to_lowercase();
    }
    let (name, held) = told.as_object().unwrap().iter().next().unwrap();
    match name.as_str() {
        "Step" => format!("step\t{}", held.as_str().unwrap()),
        "Program" => format!("cmd\t{}", settled(held.as_str().unwrap())),
        "Found" => format!("found\t{}", settled(held.as_str().unwrap())),
        "Terminal" => format!("terminal\t{}", if held == true { "on" } else { "off" }),
        "Failed" => format!("fail\t{}", held["code"]),
        _ => panic!("no event: {told}"),
    }
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let dir = std::env::temp_dir().join(format!("sm-ops-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["bin", "runtime", "home", "tmp"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let sandbox = Sandbox {
            dir,
            cwd: None,
            input: false,
        };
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
            .env("LC_ALL", "C.UTF-8")
            .env("SUDO_PROMPT", "[sudo] password (system-manager): ")
            .envs(
                env.iter()
                    .copied()
                    .filter(|(name, _)| !given_by_the_interface(name)),
            )
            .env("SM_GIVEN", given_as(env));
        if let Some(cwd) = &self.cwd {
            wrapped.current_dir(cwd);
        }
        if self.input {
            wrapped.stdin(std::fs::File::open(&password).unwrap());
        }
        wrapped
    }

    fn run(&self, command: &[String], env: &[(&str, &str)], given: &str) -> Outcome {
        let out = self.command(command, env, given).output().unwrap();
        let text = |file: &str| std::fs::read_to_string(self.path(file)).unwrap();
        Outcome {
            code: out.status.code(),
            out: String::from_utf8_lossy(&out.stdout).into_owned(),
            err: String::from_utf8_lossy(&out.stderr).into_owned(),
            events: told(&text("events")).iter().map(event).collect(),
            calls: text("calls").lines().map(settled).collect(),
        }
    }

    /// The operation as the program runs it.
    fn op(&self, op: &str, env: &[(&str, &str)]) -> Outcome {
        self.op_given(op, env, "")
    }

    /// As `op`, with `given` to read where a password is asked for.
    fn op_given(&self, op: &str, env: &[(&str, &str)], given: &str) -> Outcome {
        self.run(&as_program(op), env, given)
    }

    /// As `op`, for an operation that starts programs at once, whichever comes first.
    fn op_at_once(&self, op: &str, env: &[(&str, &str)]) -> Outcome {
        let mut outcome = self.op(op, env);
        outcome.calls.sort();
        outcome.events.sort();
        outcome
    }

    /// As `op`, with arguments after those of `op` that may hold a space or nothing.
    fn op_of(&self, op: &str, args: &[&str], env: &[(&str, &str)]) -> Outcome {
        let mut command = as_program(op);
        command.extend(args.iter().map(|arg| arg.to_string()));
        self.run(&command, env, "")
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

/// What a query answered: the value of each line.
fn told(out: &str) -> Vec<Value> {
    let value = |line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{line}: {e}"));
    out.lines().map(value).collect()
}

/// An operation as the program runs it.
fn as_program(op: &str) -> Vec<String> {
    let words = [PROGRAM, "op"].into_iter().chain(op.split(' '));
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
const RUN: &[(&str, &str)] = &[("holds", "Test"), ("terminal", "off")];

/// No event and no call.
const NONE: [&str; 0] = [];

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
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("sudo", "exit 3");
    let list = sandbox.path("list");
    std::fs::write(&list, "Server = https://example.org/$repo\n").unwrap();
    let failed = sandbox.op(&format!("mirrors save {list}"), &[]);
    assert_eq!(failed.out, "");
    assert_eq!(
        failed.calls,
        [&*format!(
            "sudo install -m 644 -T -- {dir}/list /etc/pacman.d/mirrorlist.new"
        )]
    );
    assert_eq!(failed.code, Some(1));
    assert_eq!(failed.events, ["fail\t3"]);
    assert_eq!(failed.calls.len(), 1);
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
fn an_interrupt_leaves_the_end_to_the_program_that_runs() {
    let sandbox = Sandbox::new("interrupt");
    let dir = sandbox.dir.display().to_string();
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
            &*format!("sudo install -m 644 -T -- {dir}/list /etc/pacman.d/mirrorlist.new"),
            "sudo mv -f -- /etc/pacman.d/mirrorlist.new /etc/pacman.d/mirrorlist"
        ]
    );
    assert_eq!(finished.out, "");
    assert_eq!(finished.events, NONE);
    assert_eq!(finished.code, Some(0));
    assert_eq!(finished.calls.len(), 2, "{:?}", finished.calls);
    // One that dies of it takes the operation with it.
    sandbox.stand_in(
        "sudo",
        r#"kill -INT "$PPID"; /usr/bin/sleep 0.2; kill -INT $$"#,
    );
    let interrupted = sandbox.op(&format!("mirrors save {list}"), &[]);
    assert_eq!(
        interrupted.calls,
        [&*format!(
            "sudo install -m 644 -T -- {dir}/list /etc/pacman.d/mirrorlist.new"
        )]
    );
    assert_eq!(interrupted.out, "");
    assert_eq!(interrupted.events, NONE);
    assert_eq!(interrupted.code, None);
    assert_eq!(interrupted.calls.len(), 1, "{:?}", interrupted.calls);
}

#[test]
fn an_interrupt_leaves_the_renewal_of_the_time_stamp_running() {
    let mut renewal = std::process::Command::new(env!("CARGO_BIN_EXE_system-manager"))
        .args(["sudo-renew", &std::process::id().to_string(), "60"])
        .stdin(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = rustix::process::Pid::from_child(&renewal);
    for signal in [rustix::process::Signal::INT, rustix::process::Signal::QUIT] {
        // Its start takes a moment, in which either would end it.
        std::thread::sleep(std::time::Duration::from_millis(300));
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
fn an_interrupt_that_ends_a_program_always_ends_the_operation() {
    // All laid out first: a stand-in still open for writing in a process just started is busy.
    let laid_out = |at| {
        let sandbox = Sandbox::new(&format!("interrupt-at-once-{at}"));
        sandbox.configured();
        sandbox.file("db/db.lck", "");
        sandbox.stand_in("sudo", r#"exec /usr/bin/kill -INT "$PPID" $$"#);
        sandbox
    };
    let sandboxes: Vec<Sandbox> = (0..48).map(laid_out).collect();
    // Lost where the operation is faster than its own handler, so many run at once.
    let interrupted = |sandbox: &Sandbox| {
        let ran = |_| sandbox.op("repair run", &[]);
        let went_on = |ran: &Outcome| ran.code.is_some();
        (0..8).map(ran).filter(went_on).collect::<Vec<_>>()
    };
    let went_on: Vec<Outcome> = std::thread::scope(|scope| {
        let start = |sandbox| scope.spawn(move || interrupted(sandbox));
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
    // bash ignores it, a program it gives way to does not.
    let quit = r#"kill -QUIT "$PPID"
(/usr/bin/sleep 0.2; kill -QUIT $$) &
exec /usr/bin/sleep 5"#;
    sandbox.stand_in("git", quit);
    let ran = sandbox.op("packages pkgbuild foo", &with(&env, &[]));
    assert_eq!(ran.code, Some(131));
    assert_eq!(sandbox.tree(), []);
}

/// The end of a pipe nobody reads.
fn unread() -> std::io::PipeWriter {
    std::io::pipe().unwrap().1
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
fn an_interrupt_does_not_reach_the_inhibitor() {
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
}

/// Waits for the inhibitor, for which nobody else waits, to have looked.
const LOOKED: &str = r#"for _ in {1..40}; do
    if /usr/bin/grep -qx looked "${0%/bin/*}/calls"; then exit 0; fi
    /usr/bin/sleep 0.05
done"#;

/// What a stand-in notes about how it was started.
const STARTED: &str = r#"
read -r _ ignored < <(/usr/bin/grep SigIgn /proc/self/status)
if (( 0x$ignored & 1 )); then echo "hangup ignored" >>"${0%/bin/*}/calls"; fi
if [ -n "${SM_GIVEN:-}" ]; then echo "password flag passed on" >>"${0%/bin/*}/calls"; fi
"#;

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
fn sudo_is_checked_without_a_question() {
    let sandbox = Sandbox::new("system-validate");
    sandbox.stand_in("sudo", "exit 1");
    let asked = sandbox.op("system validate", &[]);
    assert_eq!(asked.out, "");
    assert_eq!(asked.events, NONE);
    assert_eq!(asked.code, Some(10));
    assert_eq!(asked.calls, ["sudo --non-interactive --validate"]);
    sandbox.stand_in("sudo", "exit 0");
    let valid = sandbox.op("system validate", &[]);
    assert_eq!(valid.out, "");
    assert_eq!(valid.events, NONE);
    assert_eq!(valid.calls, ["sudo --non-interactive --validate"]);
    assert_eq!(valid.code, Some(0));
}

/// sudo that prints the question it is given as it stands, takes `right` and refuses anything
/// else in words of its own.
const ASKS: &str = r#"for word; do
    if [ "$word" = --non-interactive ]; then exit 0; fi
    if [[ $word == --prompt=* ]]; then prompt="${word#--prompt=}"; fi
done
while printf %s "$prompt" && read -r word; do
    if [ "$word" = right ]; then exit 0; fi
    echo Wrong, again.
done
exit 1"#;

#[test]
fn sudo_that_refused_a_password_takes_the_next() {
    let sandbox = Sandbox::new("system-password");
    sandbox.stand_in("sudo", ASKS);
    sandbox.stand_in("id", "echo someone");
    sandbox.stand_in("faillock", "exit 1");
    let held = [("password", "on")];
    let question = "[sudo] password (system-manager): \n";
    let asked_twice = format!("{question}Wrong, again.\n{question}");
    let locked = ["id -un", "faillock --user someone"];
    let given = [
        "sudo --stdin --prompt=[sudo] password (system-manager): ",
        " --validate",
    ];
    let checked = ["sudo --non-interactive --validate"];

    let taken = sandbox.op_given("system validate", &held, "wrong\nright\n");
    assert_eq!((taken.code, &*taken.out), (Some(0), &*asked_twice));
    assert_eq!(taken.events, ["settled"]);
    assert_eq!(taken.calls, [&locked[..], &given, &checked].concat());

    // Without another one sudo took none, and the check goes on without a question.
    let refused = sandbox.op_given("system validate", &held, "wrong\n");
    assert_eq!((refused.code, &*refused.out), (Some(0), &*asked_twice));
    assert_eq!(refused.events, ["refused"]);
    assert_eq!(
        refused.calls,
        [&locked[..], &given, &locked, &checked].concat()
    );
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
        "kind": "pid # broke",
    });
    assert_eq!(told(&errors.out), [json!([entry])]);
    let listed = "journalctl --boot --priority=3 --lines=500 --output=json --all --no-pager";
    assert_eq!(errors.calls, [listed]);
    let reboot = sandbox.op("system reboot", &[]);
    assert_eq!((reboot.code, &*reboot.out), (Some(0), ""));
    assert_eq!(reboot.events, NONE);
    assert_eq!(reboot.calls, ["systemctl reboot"]);
}

#[test]
fn firmware_with_nothing_to_update_is_no_failure() {
    let sandbox = Sandbox::new("firmware");
    sandbox.stand_in("fwupdmgr", "echo '{}'; exit 2");
    let none = sandbox.op("firmware list", &[]);
    assert_eq!(none.events, NONE);
    assert_eq!(
        none.calls,
        ["fwupdmgr get-updates --json --no-metadata-check --no-remote-check"]
    );
    assert_eq!((none.code, told(&none.out)), (Some(0), vec![json!([])]));
    sandbox.stand_in("fwupdmgr", "exit 2");
    let silent = sandbox.op("firmware list", &[]);
    assert_eq!((silent.code, told(&silent.out)), (Some(0), vec![json!([])]));
    // A device is listed with its first release, one without a release is not.
    let devices = r#"{"Devices":[
        {"Name":"UEFI","Version":"1.0","Releases":[
            {"Version":"1.2","Summary":"Fixes"},{"Version":"1.1","Summary":"Older"}]},
        {"Name":"SSD","Version":"3"}]}"#;
    sandbox.stand_in("fwupdmgr", &format!("echo '{devices}'"));
    let listed = sandbox.op("firmware list", &[]);
    let update = json!({"device": "UEFI", "current": "1.0", "new": "1.2", "summary": "Fixes"});
    assert_eq!(
        (listed.code, told(&listed.out)),
        (Some(0), vec![json!([update])])
    );
    assert_eq!(listed.events, NONE);
    sandbox.stand_in("fwupdmgr", "echo 'no json'");
    let unread = sandbox.op("firmware list", &[]);
    assert_eq!((unread.code, &*unread.out), (Some(1), ""));
    assert_eq!(unread.events, ["fail\t1"]);
    assert!(unread.err.starts_with("fwupdmgr: "), "{}", unread.err);
    sandbox.stand_in("fwupdmgr", "exit 1");
    let unlisted = sandbox.op("firmware list", &[]);
    assert_eq!((unlisted.code, &*unlisted.out), (Some(1), ""));
    assert_eq!(
        unlisted.calls,
        ["fwupdmgr get-updates --json --no-metadata-check --no-remote-check"]
    );
    assert_eq!(unlisted.events, ["fail\t1"]);

    sandbox.stand_in("sudo", r#"if [ "$2" = update ]; then exit 2; fi"#);
    let quiet = sandbox.op("firmware update", RUN);
    assert_eq!(quiet.out, "");
    assert_eq!(
        quiet.calls,
        [
            "systemd-inhibit --list",
            "sudo fwupdmgr refresh --force",
            "sudo fwupdmgr update --assume-yes --no-reboot-check --no-unreported-check"
        ]
    );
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
    let asking = sandbox.op("firmware update", &[("terminal", "on")]);
    assert_eq!((asking.code, &*asking.out), (Some(0), ""));
    assert_eq!(asking.events, ["step\trefresh", "step\tupdate"]);
    assert_eq!(
        asking.calls,
        [
            "sudo fwupdmgr refresh --force",
            "sudo fwupdmgr update --no-reboot-check --no-unreported-check"
        ]
    );
    assert_eq!(
        asking.calls[1],
        "sudo fwupdmgr update --no-reboot-check --no-unreported-check"
    );

    sandbox.stand_in("sudo", "exit 1");
    let refused = sandbox.op("firmware update", &[]);
    assert_eq!(refused.out, "");
    assert_eq!(refused.events, ["step\trefresh"]);
    assert_eq!(refused.calls, ["sudo fwupdmgr refresh --force"]);
    assert_eq!(refused.code, Some(10));
}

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
    let logged =
        |message: &str| json!([{"time": 7, "ident": "unit", "message": message, "kind": message}]);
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

/// What a plan of the clean-up answers, with nothing in a part that `parts` does not name.
fn planned(parts: Value) -> Vec<Value> {
    let mut plan = json!({"orphans": [], "cache": [], "aur": [], "docker": null, "podman": null});
    for (part, found) in parts.as_object().unwrap() {
        assert!(plan.get(part).is_some(), "{part}");
        plan[part] = found.clone();
    }
    vec![plan]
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
    let none = sandbox.op("cleanup plan", &[]);
    assert_eq!(none.events, NONE);
    assert_eq!((none.code, &*none.err), (Some(0), ""));
    assert_eq!(told(&none.out), planned(json!({})));
    assert_eq!(none.calls, ["pacman -Qdtq", "pacman-conf CacheDir"]);
    // A list it could not get is none, and no failure.
    sandbox.stand_in("pacman-conf", "exit 1");
    let unlisted = sandbox.op("cleanup plan", &[]);
    assert_eq!(told(&unlisted.out), planned(json!({})));
    assert_eq!(unlisted.events, NONE);
    assert_eq!(unlisted.calls, ["pacman -Qdtq", "pacman-conf CacheDir"]);
    assert_eq!((unlisted.code, unlisted.events.len()), (Some(0), 0));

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
    let plan = sandbox.op("cleanup plan", &[]);
    assert_eq!(plan.events, NONE);
    assert_eq!(plan.code, Some(0));
    // No mode closes a folder to root, who sizes what is in it too.
    let old = if rustix::process::geteuid().is_root() {
        21
    } else {
        15
    };
    // 1.50 MiB and 12.00 KiB as bytes.
    let sized = |cache: &str| {
        planned(json!({
            "orphans": [["lib-a", 1572864], ["lib-b", 12288]],
            "cache": [
                [format!("{dir}/pkg/a-1.pkg.tar.zst"), 3],
                [format!("{dir}/pkg/b-1.pkg.tar.zst"), 5],
            ],
            "aur": [[format!("{cache}paru/clone/old"), old], [format!("{cache}yay/gone"), 0]],
        }))
    };
    assert_eq!(told(&plan.out), sized(&format!("{dir}/home/.cache/")));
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
    let moved = sandbox.op("cleanup plan", &[("XDG_CACHE_HOME", &elsewhere)]);
    assert_eq!(told(&moved.out), sized(&format!("{elsewhere}/")));
    assert_eq!(moved.code, Some(0));
    assert_eq!(moved.events, NONE);
    assert_eq!(
        moved.calls,
        [
            "pacman -Qdtq",
            "pacman -Qi -- lib-a lib-b",
            "pacman-conf CacheDir",
            &*format!("paccache --dryrun -vv --nocolor --cachedir={dir}/pkg --keep 3"),
            &*format!(
                "paccache --dryrun -vv --nocolor --cachedir={dir}/pkg --uninstalled --keep 0"
            ),
            "pacman -Qq",
            "pacman-conf DBPath"
        ]
    );
}

#[test]
fn the_plan_ends_where_a_tool_it_needs_fails() {
    let sandbox = Sandbox::new("cleanup-plan-fail");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("pacman-conf", "exit 0");
    sandbox.stand_in("pacman", "echo lib-a; exit 2");
    let unlisted = sandbox.op("cleanup plan", &[]);
    assert_eq!(unlisted.calls, ["pacman -Qdtq"]);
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
    let partial = sandbox.op("cleanup plan", &[]);
    assert_eq!(partial.code, Some(1));
    assert_eq!(partial.out, "");
    assert_eq!(partial.events, ["fail\t3"]);
    assert_eq!(partial.calls, ["pacman -Qdtq", "pacman -Qi -- lib-a"]);

    sandbox.stand_in("pacman", "exit 1").configured();
    sandbox.file("pkg/a-1.pkg.tar.zst", "123");
    sandbox.stand_in("paccache", "exit 4");
    let unchosen = sandbox.op("cleanup plan", &[]);
    assert_eq!(
        unchosen.calls,
        [
            "pacman -Qdtq",
            "pacman-conf CacheDir",
            &*format!("paccache --dryrun -vv --nocolor --cachedir={dir}/pkg --keep 3")
        ]
    );
    assert_eq!((unchosen.code, &*unchosen.out), (Some(1), ""));
    assert_eq!(unchosen.events, ["fail\t4"]);
    assert_eq!(unchosen.calls.len(), 3, "{:?}", unchosen.calls);

    sandbox.stand_in("paccache", &format!("echo {dir}/pkg/gone.pkg.tar.zst"));
    let vanished = sandbox.op("cleanup plan", &[]);
    assert_eq!(
        vanished.calls,
        [
            "pacman -Qdtq",
            "pacman-conf CacheDir",
            &*format!("paccache --dryrun -vv --nocolor --cachedir={dir}/pkg --keep 3"),
            &*format!(
                "paccache --dryrun -vv --nocolor --cachedir={dir}/pkg --uninstalled --keep 0"
            )
        ]
    );
    assert_eq!(
        (vanished.code, &*vanished.out, &vanished.events[..]),
        (Some(1), "", &["fail\t1".to_string()][..])
    );

    sandbox.stand_in("paccache", "exit 0");
    builds(&sandbox);
    sandbox.stand_in("pacman", r#"if [ "$1" = -Qdtq ]; then exit 1; fi"#);
    sandbox.stand_in("pacman-conf", r#"if [ "$1" = DBPath ]; then exit 5; fi"#);
    let unread = sandbox.op("cleanup plan", &[]);
    assert_eq!(unread.code, Some(1));
    assert_eq!(
        unread.calls,
        [
            "pacman -Qdtq",
            "pacman-conf CacheDir",
            "pacman -Qq",
            "pacman-conf DBPath"
        ]
    );
    assert_eq!(unread.events, ["fail\t5"]);
    assert_eq!(unread.out, "");
}

#[test]
fn the_plan_asks_docker_only_while_it_runs_and_may_be_asked() {
    let sandbox = Sandbox::new("cleanup-docker");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("pacman", "exit 1");
    sandbox.stand_in("pacman-conf", "exit 0");
    let usage = r#"case "$*" in
        --version) echo 'Docker version 29' ;;
        *--verbose*) printf '%s' '{"Images":[' \
            '{"Repository":"a","Tag":"b","ID":"sha256:1","Containers":"0"},' \
            '{"Repository":"used","Tag":"1","ID":"sha256:2","Containers":"2"},' \
            '{"Repository":"<none>","Tag":"<none>","ID":"sha256:0123456789abcdef","Containers":"0"},' \
            '{"Repository":"untagged","Tag":"<none>","ID":"sha256:3","Containers":"0"}]}' ;;
        *) printf '%s\n' '{"Type":"Images","Reclaimable":"1.5GB (50%)"}' \
            '{"Type":"Containers","Reclaimable":"7MB (1%)"}' \
            '{"Type":"Build Cache","Reclaimable":"500MB"}' ;;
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
    let none = sandbox.op("cleanup plan", &[]);
    assert_eq!(none.events, NONE);
    assert_eq!((none.code, told(&none.out)), (Some(0), planned(json!({}))));
    assert_eq!(none.calls, with(&["systemctl cat docker.service"]));

    unit("exit 3", "exit 9");
    let stopped = sandbox.op("cleanup plan", &[]);
    assert_eq!(stopped.code, Some(0));
    assert_eq!(stopped.events, NONE);
    assert_eq!(told(&stopped.out), planned(json!({"docker": "Stopped"})));
    let active = "systemctl is-active --quiet docker.service";
    assert_eq!(
        stopped.calls,
        with(&["systemctl cat docker.service", active])
    );

    unit("exit 0", "echo '/nowhere/docker.sock (Stream)'");
    let denied = sandbox.op("cleanup plan", &[]);
    assert_eq!(
        denied.calls,
        [
            "pacman -Qdtq",
            "pacman-conf CacheDir",
            "docker --version",
            "systemctl cat docker.service",
            "systemctl is-active --quiet docker.service",
            "systemctl show --property=Listen --value docker.socket"
        ]
    );
    assert_eq!(denied.code, Some(0));
    assert_eq!(denied.events, NONE);
    assert_eq!(told(&denied.out), planned(json!({"docker": "Denied"})));
    let listens = "systemctl show --property=Listen --value docker.socket";
    assert_eq!(denied.calls[5], listens, "{:?}", denied.calls);
    assert_eq!(denied.calls.len(), 6);

    unit("exit 0", "exit 9");
    let unknown = sandbox.op("cleanup plan", &[]);
    assert_eq!(unknown.code, Some(1));
    assert_eq!(
        unknown.calls,
        [
            "pacman -Qdtq",
            "pacman-conf CacheDir",
            "docker --version",
            "systemctl cat docker.service",
            "systemctl is-active --quiet docker.service",
            "systemctl show --property=Listen --value docker.socket"
        ]
    );
    assert_eq!(
        (&*unknown.out, &unknown.events[..]),
        ("", &["fail\t9".to_string()][..])
    );

    let socket = sandbox.file("docker.sock", "").display().to_string();
    unit("exit 0", &format!("echo '{socket} (Stream)'"));
    let ready = sandbox.op_at_once("cleanup plan", &[]);
    assert_eq!(ready.code, Some(0));
    assert_eq!(ready.events, NONE);
    assert_eq!(
        ready.calls,
        [
            &*format!("docker --host unix://{dir}/docker.sock system df --format json"),
            &*format!("docker --host unix://{dir}/docker.sock system df --verbose --format json"),
            "docker --version",
            "pacman -Qdtq",
            "pacman-conf CacheDir",
            "systemctl cat docker.service",
            "systemctl is-active --quiet docker.service",
            "systemctl show --property=Listen --value docker.socket"
        ]
    );
    // The images no container uses, and what the images and the build cache free.
    let unused = json!({"unused": ["a:b", "0123456789ab", "untagged"], "bytes": 2000000000});
    assert_eq!(
        told(&ready.out),
        planned(json!({"docker": {"Ready": unused}}))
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

    // An answer that cannot be read is as good as none.
    for failing in ["*--verbose*", "*system*", "*never*"] {
        let fails = format!(r#"case "$*" in {failing}) exit 1 ;; esac; echo '{{}}'"#);
        sandbox.stand_in("docker", &fails);
        let failed = sandbox.op_at_once("cleanup plan", &[]);
        assert_eq!(failed.events, NONE);
        assert_eq!(
            failed.calls,
            [
                &*format!("docker --host unix://{dir}/docker.sock system df --format json"),
                &*format!(
                    "docker --host unix://{dir}/docker.sock system df --verbose --format json"
                ),
                "docker --version",
                "pacman -Qdtq",
                "pacman-conf CacheDir",
                "systemctl cat docker.service",
                "systemctl is-active --quiet docker.service",
                "systemctl show --property=Listen --value docker.socket"
            ]
        );
        assert_eq!(
            (failed.code, told(&failed.out)),
            (Some(0), planned(json!({"docker": "Failed"})))
        );
    }
}

#[test]
fn the_plan_lists_the_unused_images_of_podman() {
    let sandbox = Sandbox::new("cleanup-podman");
    sandbox.stand_in("pacman", "exit 1");
    sandbox.stand_in("pacman-conf", "exit 0");
    let storage = |images: &str| {
        let answers = r#"case "$1" in
            system) printf '%s\n' '{"Type":"Images","RawReclaimable":100}' \
                '{"Type":"Containers","RawReclaimable":7}' ;;
            images) IMAGES ;;
        esac"#;
        sandbox.stand_in("podman", &answers.replace("IMAGES", images));
    };
    storage(r"printf 'a:b\t123\n<none>:<none>\t456\n'");
    let trace = [("terminal", "off")];
    let ready = sandbox.op("cleanup plan", &trace);
    assert_eq!(ready.code, Some(0));
    assert_eq!(
        ready.events,
        [
            "cmd\tpacman -Qdtq",
            "cmd\tpacman-conf CacheDir",
            "cmd\tdocker --version",
            "cmd\tpodman --version",
            "cmd\tpodman system df --format '{{json .}}'",
            "cmd\tpodman images --filter containers=false --format '{{.Repository}}:{{.Tag}}{{\"\\t\"}}{{.ID}}'"
        ]
    );
    assert_eq!(
        ready.calls,
        [
            "pacman -Qdtq",
            "pacman-conf CacheDir",
            "podman --version",
            "podman system df --format {{json .}}",
            "podman images --filter containers=false --format {{.Repository}}:{{.Tag}}{{\"\\t\"}}{{.ID}}"
        ]
    );
    let found =
        |unused: Value| planned(json!({"podman": {"Ready": {"unused": unused, "bytes": 100}}}));
    assert_eq!(told(&ready.out), found(json!(["a:b", "456"])));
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
        ready.events[3..],
        [
            "cmd\tpodman --version",
            "cmd\tpodman system df --format '{{json .}}'",
            &format!("cmd\t{images} '{each}'"),
        ]
    );

    storage("true");
    let unused = sandbox.op("cleanup plan", &[]);
    assert_eq!(unused.code, Some(0));
    assert_eq!(unused.events, NONE);
    assert_eq!(
        unused.calls,
        [
            "pacman -Qdtq",
            "pacman-conf CacheDir",
            "podman --version",
            "podman system df --format {{json .}}",
            "podman images --filter containers=false --format {{.Repository}}:{{.Tag}}{{\"\\t\"}}{{.ID}}"
        ]
    );
    assert_eq!(told(&unused.out), found(json!([])));

    storage("exit 125");
    let failed = sandbox.op("cleanup plan", &[]);
    assert_eq!(failed.events, NONE);
    assert_eq!(
        failed.calls,
        [
            "pacman -Qdtq",
            "pacman-conf CacheDir",
            "podman --version",
            "podman system df --format {{json .}}",
            "podman images --filter containers=false --format {{.Repository}}:{{.Tag}}{{\"\\t\"}}{{.ID}}"
        ]
    );
    let unasked = planned(json!({"podman": "Failed"}));
    assert_eq!((failed.code, told(&failed.out)), (Some(0), unasked.clone()));
    sandbox.stand_in("podman", r#"if [ "$1" = system ]; then exit 125; fi"#);
    let failed = sandbox.op("cleanup plan", &[]);
    assert_eq!(
        failed.calls,
        [
            "pacman -Qdtq",
            "pacman-conf CacheDir",
            "podman --version",
            "podman system df --format {{json .}}"
        ]
    );
    assert_eq!(failed.code, Some(0));
    assert_eq!(failed.events, NONE);
    assert_eq!(told(&failed.out), unasked);
    assert_eq!(failed.calls.len(), 4, "{:?}", failed.calls);
}

#[test]
fn the_clean_up_takes_only_its_parts_and_waits_for_a_build() {
    let sandbox = Sandbox::new("cleanup-parts");
    sandbox.stand_in("pgrep", "echo 4711; exit 0");
    let unknown = sandbox.op("cleanup run orphans everything", &[]);
    assert_eq!(unknown.out, "");
    assert_eq!(
        (unknown.code, &unknown.events[..]),
        (Some(1), &["fail\t1".to_string()][..])
    );
    assert!(unknown.calls.is_empty(), "{:?}", unknown.calls);

    let building = sandbox.op("cleanup run cache aur", &[]);
    assert_eq!(
        (building.code, &*building.out, &building.events[..]),
        (Some(14), "", &[][..])
    );
    assert_eq!(building.calls, ["pgrep -x makepkg"]);

    sandbox.stand_in("pgrep", "exit 2");
    let unknown = sandbox.op("cleanup run aur", &[]);
    assert_eq!(unknown.out, "");
    assert_eq!(unknown.calls, ["pgrep -x makepkg"]);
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
    let [old, gone] = builds(&sandbox);
    let program = sandbox.op(all, RUN);
    assert_eq!(program.out, "");
    assert!(!old.exists() && !gone.exists(), "{program:?}");
    let kept = ["kept", "base", ".hidden", "packages.aur"];
    assert!(kept.iter().all(|k| old.with_file_name(k).exists()));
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
    assert_eq!(program.calls[0], "systemd-inhibit --list");

    let asking = sandbox.op(
        "cleanup run orphans flatpak docker podman",
        &[("terminal", "on")],
    );
    assert_eq!((asking.code, &*asking.out), (Some(0), ""));
    assert_eq!(
        asking.events,
        [
            "step\torphans",
            "step\tflatpak",
            "step\tdocker",
            "step\tpodman"
        ]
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
    let failed = sandbox.op("cleanup run orphans cache", &[]);
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
    assert_eq!(
        failed.calls,
        [
            "pacman -Qdtq",
            "sudo pacman -Rns --noconfirm -- lib-a lib-b"
        ]
    );
    assert_eq!(failed.events, ["step\torphans", "fail\t3"]);
}

#[test]
fn the_clean_up_passes_over_what_is_not_there() {
    let sandbox = Sandbox::new("cleanup-nothing");
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in("pacman", "exit 1");
    sandbox.stand_in("pacman-conf", "exit 0");
    sandbox.stand_in("systemctl", "exit 3");
    let nothing = sandbox.op("cleanup run orphans cache aur docker podman", &[]);
    assert_eq!(nothing.out, "");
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
    let untaken = sandbox.op("cleanup run", &[]);
    assert_eq!(untaken.out, "");
    assert_eq!(untaken.events, NONE);
    assert_eq!(untaken.calls, NONE);
    assert_eq!((untaken.code, untaken.calls.len()), (Some(0), 0));
}

#[test]
fn the_repair_removes_only_a_lock_nobody_holds() {
    let sandbox = Sandbox::new("repair-run");
    let dir = sandbox.dir.display().to_string();
    sandbox.configured().stand_in("sudo", "exit 0");
    let missing = sandbox.op("repair run", &[]);
    assert_eq!(missing.out, "");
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
    let stale = sandbox.op("repair run", RUN);
    assert_eq!(stale.out, "");
    assert_eq!(
        stale.events,
        [
            "cmd\tpacman-conf DBPath",
            &*format!("cmd\tsudo find /proc/*/fd -maxdepth 1 -lname {dir}/var/db.lck -print -quit"),
            "step\tlock",
            &*format!("cmd\tsudo rm -f -- {dir}/var/db.lck"),
            "step\tkeyring",
            "cmd\tsudo pacman -Sy --needed archlinux-keyring",
            "step\tupgrade",
            "cmd\tsudo pacman -Su"
        ]
    );
    assert_eq!(
        stale.calls,
        [
            "systemd-inhibit --list",
            "pacman-conf DBPath",
            &*format!("sudo find /proc/*/fd -maxdepth 1 -lname {dir}/var/db.lck -print -quit"),
            &*format!("sudo rm -f -- {dir}/var/db.lck"),
            "sudo pacman -Sy --needed archlinux-keyring",
            "sudo pacman -Su"
        ]
    );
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
    let running = sandbox.op("repair run", &[]);
    assert_eq!(running.out, "");
    assert_eq!((running.code, &running.events[..]), (Some(10), &[][..]));
    assert_eq!(running.calls, ["pacman-conf DBPath", &held]);

    std::fs::remove_file(sandbox.dir.join("var/db.lck")).unwrap();
    sandbox.stand_in("sudo", "exit 0");
    let free = sandbox.op("repair run", RUN);
    assert_eq!((free.code, &*free.out), (Some(0), ""));
    assert_eq!(
        free.events,
        [
            "cmd\tpacman-conf DBPath",
            "step\tkeyring",
            "cmd\tsudo pacman -Sy --needed archlinux-keyring",
            "step\tupgrade",
            "cmd\tsudo pacman -Su"
        ]
    );
    assert_eq!(
        free.calls,
        [
            "systemd-inhibit --list",
            "pacman-conf DBPath",
            "sudo pacman -Sy --needed archlinux-keyring",
            "sudo pacman -Su"
        ]
    );
    assert_eq!(free.events[1..], upgrade);

    sandbox.stand_in("sudo", "exit 6");
    let failed = sandbox.op("repair run", &[]);
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
    assert_eq!(
        failed.calls,
        [
            "pacman-conf DBPath",
            "sudo pacman -Sy --needed archlinux-keyring"
        ]
    );
    assert_eq!(failed.events, ["step\tkeyring", "fail\t6"]);
    sandbox.stand_in("pacman-conf", "exit 7");
    let unknown = sandbox.op("repair run", &[]);
    assert_eq!((unknown.code, &*unknown.out), (Some(1), ""));
    assert_eq!(unknown.calls, ["pacman-conf DBPath"]);
    assert_eq!(unknown.events, ["fail\t7"]);
}

#[test]
fn the_keyring_is_built_beside_the_old_one() {
    let sandbox = Sandbox::new("repair-keyring");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pacman-conf", &format!("echo {dir}/keys/"));
    let elsewhere = sandbox.op("repair keyring", &[]);
    assert_eq!(elsewhere.out, "");
    assert_eq!(elsewhere.events, NONE);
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
    let first = sandbox.op("repair keyring", &[]);
    assert_eq!(first.out, "");
    assert_eq!(first.events, NONE);
    assert_eq!(
        first.calls,
        [
            "pacman-conf GPGDir",
            &*format!("sudo rm -rf -- {dir}/gnupg.new {dir}/gnupg.old"),
            &*format!("sudo pacman-key --gpgdir {dir}/gnupg.new --init"),
            &*format!("sudo pacman-key --gpgdir {dir}/gnupg.new --populate"),
            &*format!("sudo gpgconf --homedir {dir}/gnupg.new --kill all"),
            &*format!("sudo mv -- {dir}/gnupg.new {dir}/gnupg"),
            &*format!("sudo rm -rf -- {dir}/gnupg.old")
        ]
    );
    assert_eq!(first.code, Some(0));
    assert_eq!(first.calls[1..5], built);
    assert_eq!(first.calls[5..], moved);

    std::fs::create_dir(&gpg).unwrap();
    let anew = sandbox.op("repair keyring", &[]);
    assert_eq!((anew.code, &*anew.out), (Some(0), ""));
    assert_eq!(anew.events, NONE);
    assert_eq!(
        anew.calls,
        [
            "pacman-conf GPGDir",
            &*format!("sudo rm -rf -- {dir}/gnupg.new {dir}/gnupg.old"),
            &*format!("sudo pacman-key --gpgdir {dir}/gnupg.new --init"),
            &*format!("sudo pacman-key --gpgdir {dir}/gnupg.new --populate"),
            &*format!("sudo gpgconf --homedir {dir}/gnupg.new --kill all"),
            &*format!("sudo mv -- {dir}/gnupg {dir}/gnupg.old"),
            &*format!("sudo mv -- {dir}/gnupg.new {dir}/gnupg"),
            &*format!("sudo rm -rf -- {dir}/gnupg.old")
        ]
    );
    assert_eq!(anew.calls[1..5], built);
    assert_eq!(anew.calls[5], format!("sudo mv -- {gpg} {gpg}.old"));
    assert_eq!(anew.calls[6..], moved);

    sandbox.stand_in("sudo", r#"if [ "$1" = pacman-key ]; then exit 8; fi"#);
    let failed = sandbox.op("repair keyring", &[]);
    assert_eq!(
        failed.calls,
        [
            "pacman-conf GPGDir",
            &*format!("sudo rm -rf -- {dir}/gnupg.new {dir}/gnupg.old"),
            &*format!("sudo pacman-key --gpgdir {dir}/gnupg.new --init")
        ]
    );
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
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
    let altered = sandbox.op("repair files", &[]);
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
    let unlisted = sandbox.op("repair files", &[]);
    assert_eq!(unlisted.code, Some(1));
    assert_eq!(
        unlisted.out,
        "warning: bash: /usr/bin/bash (Size mismatch)\n\
         warning: yay: /usr/bin/yay (No such file or directory)\n\
         warning: zsh: /usr/bin/zsh (Modification time mismatch)\n\
         warning: gawk: /usr/bin/gawk (SHA256 checksum mismatch)\n\
         warning: bash: /usr/bin/sh (Symlink path mismatch)\n"
    );
    assert_eq!(unlisted.calls, ["sudo pacman -Qkk", "pacman -Qqn"]);
    assert_eq!(unlisted.events, ["step\tcheck", "fail\t9"]);

    report(&[
        "! warning: zsh: /usr/bin/zsh (Permissions mismatch)",
        "zsh: 2 total files, 0 altered files",
    ]);
    let intact = sandbox.op("repair files", &[]);
    assert_eq!(intact.code, Some(0));
    assert_eq!(intact.events, ["step\tcheck"]);
    assert_eq!(
        intact.out,
        "warning: zsh: /usr/bin/zsh (Permissions mismatch)\n"
    );
    assert_eq!(intact.calls, ["sudo pacman -Qkk"]);

    report(&["! error: failed to initialize alpm library"]);
    let unchecked = sandbox.op("repair files", &[]);
    assert_eq!(unchecked.events, ["step\tcheck"]);
    assert_eq!(unchecked.calls, ["sudo pacman -Qkk"]);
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
        let behind = sandbox.op("repair reinstall bash gawk", &[]);
        assert_eq!(behind.out, "");
        assert_eq!(behind.events, NONE);
        assert_eq!(behind.code, Some(13), "{pending}");
        assert_eq!(behind.calls, ["pacman -Qu"]);
    }
    // A check that fails counts as one that found nothing.
    for current in ["exit 1", "echo 'bash 5 -> 6 [ignored]'", "exit 2"] {
        sandbox.stand_in("pacman", current);
        let reinstalled = sandbox.op("repair reinstall bash gawk", &[]);
        assert_eq!(reinstalled.out, "");
        assert_eq!(reinstalled.events, NONE);
        assert_eq!(reinstalled.code, Some(0), "{current}");
        assert_eq!(
            reinstalled.calls,
            ["pacman -Qu", "sudo pacman -S -- bash gawk"]
        );
    }
    sandbox.stand_in("sudo", "exit 1");
    let failed = sandbox.op("repair reinstall bash", &[]);
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
    assert_eq!(failed.calls, ["pacman -Qu", "sudo pacman -S -- bash"]);
    assert_eq!(failed.events, ["fail\t1"]);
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
    let listed = sandbox.op("pacnew list", &[]);
    assert_eq!(listed.events, NONE);
    assert_eq!(
        (listed.code, told(&listed.out)),
        (Some(0), vec![json!(["/etc/a.pacnew", "/etc/b.pacsave"])])
    );
    assert_eq!(listed.calls, ["pacdiff --output"]);
    sandbox.stand_in("pacdiff", "exit 0");
    let none = sandbox.op("pacnew list", &[]);
    assert_eq!((none.code, told(&none.out)), (Some(0), vec![json!([])]));
    sandbox.stand_in("pacdiff", "exit 3");
    let failed = sandbox.op("pacnew list", &[]);
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
    assert_eq!(failed.calls, ["pacdiff --output"]);
    assert_eq!(failed.events, ["fail\t3"]);

    sandbox.stand_in("diff", r#"/usr/bin/diff "$@""#);
    let gone = sandbox.op(&format!("pacnew diff {dir}/etc/gone.pacnew"), &[]);
    assert_eq!(gone.out, "");
    assert_eq!(gone.events, NONE);
    assert_eq!(gone.calls, NONE);
    assert_eq!((gone.code, gone.calls.len()), (Some(10), 0));
    let unasked = sandbox.op("pacnew diff", &[]);
    assert_eq!((unasked.code, &*unasked.out), (Some(1), ""));
    assert_eq!(unasked.calls, NONE);
    assert_eq!(unasked.events, ["fail\t1"]);

    sandbox.file("etc/a.conf", "one\n");
    sandbox.file("etc/a.conf.pacnew", "one\ntwo\n");
    let differs = sandbox.op(&format!("pacnew diff {dir}/etc/a.conf.pacnew"), &[]);
    assert_eq!(differs.events, NONE);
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
    let same = sandbox.op(&format!("pacnew diff {dir}/etc/a.conf.pacnew"), &[]);
    assert_eq!(same.events, NONE);
    assert_eq!(
        same.calls,
        [&*format!(
            "diff --unified --new-file -- {dir}/etc/a.conf {dir}/etc/a.conf.pacnew"
        )]
    );
    assert_eq!((same.code, &*same.out), (Some(0), ""));

    // The configuration of a .pacsave is gone, and the file after its last ending of pacman.
    sandbox.file("etc/b.pacnew.pacsave", "kept\n");
    let saved = sandbox.op(&format!("pacnew diff {dir}/etc/b.pacnew.pacsave"), &[]);
    assert_eq!(saved.events, NONE);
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
    let unread = sandbox.op(&format!("pacnew diff {dir}/etc/a.conf.pacnew"), &[]);
    assert_eq!(unread.events, NONE);
    assert_eq!(
        unread.calls,
        [&*format!(
            "diff --unified --new-file -- {dir}/etc/a.conf {dir}/etc/a.conf.pacnew"
        )]
    );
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
        let unlisted = sandbox.op(&format!("pacnew {unlisted}"), RUN);
        assert_eq!(unlisted.out, "");
        assert_eq!(unlisted.code, Some(11));
        assert_eq!(
            unlisted.calls,
            ["systemd-inhibit --list", "pacdiff --output"]
        );
        assert_eq!(unlisted.events, ["cmd\tpacdiff --output"]);
    }

    let moved = "sudo mv -f -- /etc/pacman.conf.pacnew /etc/pacman.conf";
    let taken = sandbox.op("pacnew take /etc/pacman.conf.pacnew", RUN);
    assert_eq!(taken.out, "");
    assert_eq!(
        taken.calls,
        [
            "systemd-inhibit --list",
            "pacdiff --output",
            "sudo mv -f -- /etc/pacman.conf.pacnew /etc/pacman.conf"
        ]
    );
    assert_eq!(taken.code, Some(0));
    assert_eq!(taken.calls[1..], ["pacdiff --output", moved]);
    assert_eq!(
        taken.events,
        ["cmd\tpacdiff --output", &format!("cmd\t{moved}")]
    );
    let kept = sandbox.op("pacnew keep /etc/b.pacsave", RUN);
    assert_eq!(kept.out, "");
    assert_eq!(
        kept.calls,
        [
            "systemd-inhibit --list",
            "pacdiff --output",
            "sudo rm -f -- /etc/b.pacsave"
        ]
    );
    assert_eq!(kept.code, Some(0));
    let removed = "sudo rm -f -- /etc/b.pacsave";
    assert_eq!(kept.calls[1..], ["pacdiff --output", removed]);
    assert_eq!(
        kept.events,
        ["cmd\tpacdiff --output", &format!("cmd\t{removed}")]
    );

    sandbox.stand_in("sudo", "exit 4");
    for (failing, change) in [
        ("take /etc/pacman.conf.pacnew", moved),
        ("keep /etc/b.pacsave", removed),
    ] {
        let failed = sandbox.op(&format!("pacnew {failing}"), &[]);
        assert_eq!(failed.out, "");
        assert_eq!(failed.calls, ["pacdiff --output", change]);
        assert_eq!(
            (failed.code, &failed.events[..]),
            (Some(1), &["fail\t4".to_string()][..])
        );
    }
    sandbox.stand_in("pacdiff", "echo /etc/b.pacsave; exit 5");
    for unknown in ["take", "keep", "merge"] {
        let unknown = sandbox.op(&format!("pacnew {unknown} /etc/b.pacsave"), &[]);
        assert_eq!((unknown.code, &*unknown.out), (Some(1), ""));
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
        let refused = sandbox.op(&format!("pacnew take {file}.pacnew"), &[]);
        assert_eq!((refused.code, &*refused.out), (Some(14), ""), "{file}");
        assert_eq!(refused.calls, ["pacdiff --output"], "{file}");
        assert!(refused.events.is_empty(), "{file}: {:?}", refused.events);
    }
    // The new version of one may still go.
    let dropped = sandbox.op("pacnew keep /etc/sudoers.pacnew", &[]);
    assert_eq!((dropped.code, &*dropped.out), (Some(0), ""));
    assert_eq!(dropped.events, NONE);
    assert_eq!(
        dropped.calls,
        ["pacdiff --output", "sudo rm -f -- /etc/sudoers.pacnew"]
    );
    assert_eq!(dropped.calls[1], "sudo rm -f -- /etc/sudoers.pacnew");
}

#[test]
fn a_snapshot_holds_the_configuration_before_it_changes() {
    let sandbox = Sandbox::new("pacnew-snapshot");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pacdiff", "echo /etc/pacman.conf.pacnew");
    let moved = "sudo mv -f -- /etc/pacman.conf.pacnew /etc/pacman.conf";
    let without = sandbox.op("pacnew take /etc/pacman.conf.pacnew", &[]);
    assert_eq!((without.code, &*without.out), (Some(0), ""));
    assert_eq!(without.calls, ["pacdiff --output", moved]);
    assert!(without.events.is_empty(), "{:?}", without.events);

    sandbox.stand_in("snapper", "exit 0");
    let with = sandbox.op("pacnew take /etc/pacman.conf.pacnew", &[]);
    assert_eq!(with.out, "");
    assert_eq!(with.code, Some(0));
    let snapshot = "sudo snapper -c root create --cleanup-algorithm number --description \
                    system-manager: /etc/pacman.conf";
    if !snapshots() {
        assert_eq!(with.calls, ["pacdiff --output", moved]);
        return;
    }
    assert_eq!(with.calls, ["pacdiff --output", snapshot, moved]);
    assert_eq!(with.events, ["step\tsnapshot"]);
    let traced = sandbox.op("pacnew take /etc/pacman.conf.pacnew", RUN);
    assert_eq!((traced.code, &*traced.out), (Some(0), ""));
    assert_eq!(
        traced.events,
        [
            "cmd\tpacdiff --output",
            "step\tsnapshot",
            "cmd\tsudo snapper -c root create --cleanup-algorithm number --description 'system-manager: /etc/pacman.conf'",
            "cmd\tsudo mv -f -- /etc/pacman.conf.pacnew /etc/pacman.conf"
        ]
    );
    assert_eq!(
        traced.calls,
        [
            "systemd-inhibit --list",
            "pacdiff --output",
            "sudo snapper -c root create --cleanup-algorithm number --description system-manager: /etc/pacman.conf",
            "sudo mv -f -- /etc/pacman.conf.pacnew /etc/pacman.conf"
        ]
    );
    assert_eq!(
        traced.events[1..3],
        [
            "step\tsnapshot",
            "cmd\tsudo snapper -c root create --cleanup-algorithm number --description \
             'system-manager: /etc/pacman.conf'"
        ]
    );

    sandbox.stand_in("sudo", r#"if [ "$1" = snapper ]; then exit 6; fi"#);
    let failed = sandbox.op("pacnew take /etc/pacman.conf.pacnew", &[]);
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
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

/// The owner a copy for this user is installed with, as install takes it.
fn owner() -> String {
    let (user, group) = (rustix::process::geteuid(), rustix::process::getegid());
    format!("-o {} -g {}", user.as_raw(), group.as_raw())
}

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
    let (work, own) = (format!("{dir}/tmp/tmp.*"), owner());
    let copied = [
        "pacdiff --output".to_string(),
        format!("sudo test -e {target}"),
        format!("sudo install -m 0600 {own} -- {target} {work}/current"),
        format!("sudo install -m 0600 {own} -- {file} {work}/new"),
    ];

    sandbox.file("etc/a.conf.pacnew", "new\n");
    let gone = sandbox.op(&merge, &[]);
    assert_eq!(gone.out, "");
    assert_eq!(gone.events, NONE);
    assert_eq!(gone.code, Some(10));
    assert_eq!(gone.calls, copied[..2]);

    pending();
    let no_tool = sandbox.op(&merge, &[]);
    assert_eq!(no_tool.out, "");
    assert_eq!((no_tool.code, &no_tool.events[..]), (Some(15), &[][..]));
    assert_eq!(no_tool.calls, copied);
    assert_eq!(sandbox.tree(), untouched);

    // Only this user enters the folder of the copies.
    let entered = r#"/usr/bin/stat -c 'folder %a' "${1%/*}" >>"${0%/bin/*}/calls""#;
    diff_tool(&sandbox, "meld", entered);
    let meld = [("diff", "meld")];
    let unmerged = sandbox.op(&merge, &meld);
    assert_eq!(unmerged.out, "");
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
    pending();
    let merged = sandbox.op_of(&merge, &[], &env);
    assert_eq!(merged.out, "");
    assert_eq!(merged.calls[0], "systemd-inhibit --list");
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
    pending();
    let kdiff3 = sandbox.op_of(&merge, &[], &[("diff", "kdiff3")]);
    assert_eq!(kdiff3.out, "");
    assert_eq!(kdiff3.events, NONE);
    assert_eq!(kdiff3.calls[..4], copied);
    assert_eq!(kdiff3.calls[6..], written[2..]);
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
    pending();
    let unknown = sandbox.op_of(&merge, &[], &[("diff", "kdiff3")]);
    assert_eq!((unknown.code, &*unknown.out), (Some(1), ""));
    assert_eq!(unknown.calls[..6], kdiff3.calls[..6]);
    assert_eq!(unknown.calls[6..], written[2..3]);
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
    let vim = [("diff", "vim")];
    let own = owner();
    diff_tool(&sandbox, "vim", r#"echo merged >>"$2""#);
    pending();
    let merged = sandbox.op_of(&merge, &[], &vim);
    assert_eq!(merged.out, "");
    assert_eq!(
        merged.calls,
        [
            "pacdiff --output",
            &*format!("sudo test -e {dir}/etc/a.conf"),
            &*format!("sudo install -m 0600 {own} -- {dir}/etc/a.conf {dir}/tmp/tmp.*/current"),
            &*format!("sudo install -m 0600 {own} -- {dir}/etc/a.conf.pacnew {dir}/tmp/tmp.*/new"),
            &*format!("vim -d {dir}/tmp/tmp.*/current {dir}/tmp/tmp.*/new"),
            "LC_ALL=unset",
            &*format!("sudo stat -L -c %a %u %g -- {dir}/etc/a.conf"),
            &*format!(
                "sudo install -m 640 -o 0 -g 3 -- {dir}/tmp/tmp.*/current {dir}/etc/a.conf.sm-new"
            ),
            &*format!("sudo mv -f -- {dir}/etc/a.conf.sm-new {dir}/etc/a.conf"),
            &*format!("sudo rm -f -- {dir}/etc/a.conf.pacnew")
        ]
    );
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
    pending();
    let failed = sandbox.op_of(&merge, &[], &vim);
    assert_eq!(failed.out, "");
    assert_eq!(failed.code, Some(1));
    assert_eq!(failed.events, ["terminal\ton", "terminal\toff", "fail\t3"]);
    assert_eq!(failed.calls, merged.calls[..6]);
    assert_eq!(sandbox.tree().len(), 2);

    diff_tool(&sandbox, "meld", "exit 4");
    pending();
    let failed = sandbox.op_of(&merge, &[], &[("diff", "meld")]);
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
    assert_eq!(
        failed.calls,
        [
            "pacdiff --output",
            &*format!("sudo test -e {dir}/etc/a.conf"),
            &*format!("sudo install -m 0600 {own} -- {dir}/etc/a.conf {dir}/tmp/tmp.*/current"),
            &*format!("sudo install -m 0600 {own} -- {dir}/etc/a.conf.pacnew {dir}/tmp/tmp.*/new"),
            &*format!("meld {dir}/tmp/tmp.*/current {dir}/tmp/tmp.*/new"),
            "LC_ALL=unset"
        ]
    );
    assert_eq!(failed.events, ["fail\t4"]);
    assert_eq!(sandbox.tree().len(), 2);

    // A tool that took the copy away merged nothing that could go in.
    diff_tool(&sandbox, "meld", r#"/usr/bin/rm "$1""#);
    pending();
    let removed = sandbox.op_of(&merge, &[], &[("diff", "meld")]);
    assert_eq!((removed.code, &*removed.out), (Some(1), ""));
    assert_eq!(
        removed.calls,
        [
            "pacdiff --output",
            &*format!("sudo test -e {dir}/etc/a.conf"),
            &*format!("sudo install -m 0600 {own} -- {dir}/etc/a.conf {dir}/tmp/tmp.*/current"),
            &*format!("sudo install -m 0600 {own} -- {dir}/etc/a.conf.pacnew {dir}/tmp/tmp.*/new"),
            &*format!("meld {dir}/tmp/tmp.*/current {dir}/tmp/tmp.*/new"),
            "LC_ALL=unset",
            &*format!("sudo stat -L -c %a %u %g -- {dir}/etc/a.conf"),
            &*format!(
                "sudo install -m 640 -o 0 -g 3 -- {dir}/tmp/tmp.*/current {dir}/etc/a.conf.sm-new"
            )
        ]
    );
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
    let (meld, own) = ([("diff", "meld")], owner());
    for name in ["etc/sudoers", "etc/sudoers.d/admins"] {
        let file = format!("{dir}/{name}.pacnew");
        sandbox.stand_in("pacdiff", &format!("echo {file}"));
        let pending = || {
            sandbox.file(name, "current\n");
            sandbox.file(&format!("{name}.pacnew"), "new\n");
        };
        pending();
        let invalid = sandbox.op_of(&format!("pacnew merge {file}"), &[], &meld);
        assert_eq!(invalid.events, NONE);
        let (target, work) = (format!("{dir}/{name}"), format!("{dir}/tmp/tmp.*"));
        assert_eq!(
            invalid.calls[..6],
            [
                "pacdiff --output",
                &*format!("sudo test -e {target}"),
                &*format!("sudo install -m 0600 {own} -- {target} {work}/current"),
                &*format!("sudo install -m 0600 {own} -- {file} {work}/new"),
                &*format!("meld {work}/current {work}/new"),
                "LC_ALL=unset"
            ],
            "{name}"
        );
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
    pending();
    let valid = sandbox.op_of(&format!("pacnew merge {file}"), &[], &meld);
    assert_eq!(valid.events, NONE);
    assert_eq!((valid.code, &*valid.out), (Some(0), ""));
    let (target, work) = (
        format!("{dir}/etc/sudoers.d/admins"),
        format!("{dir}/tmp/tmp.*"),
    );
    assert_eq!(
        valid.calls,
        [
            "pacdiff --output",
            &*format!("sudo test -e {target}"),
            &*format!("sudo install -m 0600 {own} -- {target} {work}/current"),
            &*format!("sudo install -m 0600 {own} -- {file} {work}/new"),
            &*format!("meld {work}/current {work}/new"),
            "LC_ALL=unset",
            &*format!("sudo visudo --check --file {work}/current"),
            &*format!("sudo stat -L -c %a %u %g -- {target}"),
            &*format!("sudo install -m 640 -o 0 -g 3 -- {work}/current {target}.sm-new"),
            &*format!("sudo mv -f -- {target}.sm-new {target}"),
            &*format!("sudo rm -f -- {file}")
        ]
    );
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
    let (meld, own) = ([("diff", "meld")], owner());
    diff_tool(&sandbox, "meld", "");
    pending();
    let unmerged = sandbox.op_of(&format!("pacnew merge {file}"), &[], &meld);
    assert_eq!(unmerged.out, "");
    assert_eq!(
        unmerged.calls,
        [
            "pacdiff --output",
            &*format!("sudo test -e {dir}/etc/a.conf"),
            &*format!("sudo install -m 0600 {own} -- {dir}/etc/a.conf {dir}/tmp/tmp.*/current"),
            &*format!("sudo install -m 0600 {own} -- {dir}/etc/a.conf.pacnew {dir}/tmp/tmp.*/new"),
            &*format!("meld {dir}/tmp/tmp.*/current {dir}/tmp/tmp.*/new"),
            "LC_ALL=unset"
        ]
    );
    assert_eq!((unmerged.code, &unmerged.events[..]), (Some(12), &[][..]));
    assert_eq!(sandbox.tree().len(), 2);

    diff_tool(&sandbox, "meld", r#"echo merged >>"$1""#);
    pending();
    let merged = sandbox.op_of(&format!("pacnew merge {file}"), &[], &meld);
    assert_eq!(merged.out, "");
    assert_eq!(merged.calls[..6], unmerged.calls);
    let written = [
        format!("sudo stat -L -c %a %u %g -- {target}"),
        format!("sudo install -m 640 -o 0 -g 3 -- {dir}/tmp/tmp.*/current {target}.sm-new"),
        format!("sudo mv -f -- {target}.sm-new {target}"),
        format!("sudo rm -f -- {file}"),
    ];
    assert_eq!(merged.calls[merged.calls.len() - 4..], written);
    assert_eq!(
        sandbox.tree(),
        [("etc/a.conf".to_string(), "current\nmerged\n".to_string())]
    );
    assert_eq!(merged.code, Some(0));
    if !snapshots() {
        assert_eq!((merged.calls.len(), merged.events.len()), (10, 0));
        return;
    }
    assert_eq!(merged.events, ["step\tsnapshot"]);
    assert_eq!(merged.calls.len(), 11);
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
        pending();
        let stopped = sandbox.op_of(&format!("pacnew merge {file}"), &[], &[("diff", "meld")]);
        assert_eq!(stopped.events, NONE);
        assert_eq!((stopped.code, &*stopped.out), (None, ""), "{ended}");
        let (target, work, own) = (
            format!("{dir}/etc/shadow"),
            format!("{dir}/tmp/tmp.*"),
            owner(),
        );
        assert_eq!(
            stopped.calls,
            [
                "pacdiff --output",
                &*format!("sudo test -e {target}"),
                &*format!("sudo install -m 0600 {own} -- {target} {work}/current"),
                &*format!("sudo install -m 0600 {own} -- {file} {work}/new"),
                &*format!("meld {work}/current {work}/new")
            ],
            "{ended}"
        );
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
    let icon = include_str!("../assets/icons/desktop-icon.svg");
    let symbolic = include_str!("../assets/icons/desktop-icon-symbolic.svg");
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
    fresh();
    let first = sandbox.op_of("desktop apply", &hourly, &[]);
    assert_eq!(first.events, NONE);
    assert_eq!((first.code, &*first.out), (Some(0), ""));
    assert_eq!(
        first.calls,
        systemctl(&["show-environment", reload, known, start])
    );
    let installed = laid_out(program, "1h");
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
    let weekly = [program, "on", "weekly", "off"];
    other();
    let slower = sandbox.op_of("desktop apply", &weekly, &[]);
    assert_eq!((slower.code, &*slower.out), (Some(0), ""));
    assert_eq!(slower.events, NONE);
    assert_eq!(
        slower.calls,
        systemctl(&["show-environment", reload, known, start])
    );
    assert_eq!(sandbox.tree(), laid_out(program, "1w"));
    assert!(aged(&sandbox, THEME, false));
    let daily = [program, "on", "daily", "off"];
    other();
    let slowest = sandbox.op_of("desktop apply", &daily, &[]);
    assert_eq!((slowest.code, &*slowest.out), (Some(0), ""));
    assert_eq!(slowest.events, NONE);
    assert_eq!(
        slowest.calls,
        [
            "systemctl --user show-environment",
            "systemctl --user daemon-reload",
            "systemctl --user cat system-manager-notify.timer",
            "systemctl --user start system-manager-notify.timer"
        ]
    );
    assert_eq!(sandbox.tree(), laid_out(program, "1d"));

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
    assert_eq!(kept.calls.len(), 0, "{:?}", kept.calls);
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
    let installed = laid_out(program, "1h");
    let fresh = || sandbox.restore(&[]);
    let there = || sandbox.restore(&installed);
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
        let missing = sandbox.op_of("desktop apply", &args, &[]);
        assert_eq!(missing.out, "");
        assert_eq!(sandbox.tree(), []);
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
    assert_eq!(session.calls, direct);
    let empty = [("DBUS_SESSION_BUS_ADDRESS", "")];
    let unnamed = sandbox.op_of("desktop apply", &args, &empty);
    assert_eq!((unnamed.code, &*unnamed.out), (Some(0), ""));
    assert_eq!(unnamed.events, NONE);
    assert_eq!(unnamed.calls, through);
    assert_eq!(sandbox.tree(), files);
    let _socket = std::os::unix::net::UnixListener::bind(sandbox.dir.join("runtime/bus")).unwrap();
    let found = sandbox.op_of("desktop apply", &args, &[]);
    assert_eq!((found.code, &*found.out), (Some(0), ""));
    assert_eq!(found.events, NONE);
    assert_eq!(found.calls, direct);
    assert_eq!(sandbox.tree(), files);

    // GSettings prints a string that holds a single quote in double ones.
    let quoted = ["/opt/it's/system-manager", "off", "off", "on"];
    let single = sandbox.op_of("desktop apply", &quoted, &[]);
    assert_eq!(single.out, "");
    assert_eq!(single.events, NONE);
    assert_eq!(single.code, Some(0));
    let doubled: Vec<String> = commands
        .iter()
        .flat_map(|(key, arguments)| {
            let value = format!(r#""\"/opt/it's/system-manager\" {arguments}""#);
            [
                format!("{} {value}", schema("set", key)),
                schema("get", key),
            ]
        })
        .collect();
    assert_eq!(single.calls, doubled);
    assert_eq!(sandbox.tree(), files);

    let other = GSETTINGS.replace(r#"/usr/bin/cat "$kept/$5""#, "echo \"'other'\"");
    sandbox.stand_in("gsettings", &other);
    let unset = sandbox.op_of("desktop apply", &args, &[]);
    assert_eq!(unset.out, "");
    assert_eq!((unset.code, &unset.events[..]), (Some(13), &[][..]));
    assert_eq!(unset.calls, direct[..2]);
    assert_eq!(sandbox.tree(), files);
    sandbox.stand_in("gsettings", r#"if [ "$3" = get ]; then exit 1; fi"#);
    let unread = sandbox.op_of("desktop apply", &args, &[]);
    assert_eq!(unread.out, "");
    assert_eq!(unread.events, NONE);
    assert_eq!((unread.code, &unread.calls[..]), (Some(13), &direct[..2]));
    assert_eq!(sandbox.tree(), files);
    sandbox.stand_in("gsettings", "exit 2");
    let failed = sandbox.op_of("desktop apply", &args, &[]);
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
    assert_eq!(failed.events, ["fail\t2"]);
    assert_eq!(failed.calls, direct[..1]);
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
        let outcome = sandbox.op_of("desktop notify", &args, &[]);
        assert_eq!(sandbox.tree(), []);
        outcome
    };
    let button = sent("--action=open=Update ");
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
    assert_eq!(after.calls, replaced.calls);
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
    assert_eq!(failed.calls, standing.calls);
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
    if !packaged() {
        let absent = sandbox.op("desktop extension-remove", &[]);
        assert_eq!(absent.out, "");
        assert_eq!(absent.events, NONE);
        assert_eq!(absent.calls, NONE);
        assert_eq!((absent.code, absent.calls.len()), (Some(0), 0));
    }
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

/// The programs of an operation named on fd 3, without a run around it.
const TRACED: &[(&str, &str)] = &[("terminal", "off")];

/// What comes before the arguments of every request that leaves the machine.
const FETCH: &str =
    "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60";

#[test]
fn the_installed_packages_come_as_three_lists() {
    let sandbox = Sandbox::new("packages-installed");
    let lists = |all: &str, explicit: &str, foreign: &str| {
        let answers = r#"case "$1" in
            -Q) ALL ;;
            -Qqe) EXPLICIT ;;
            -Qqm) FOREIGN ;;
        esac"#;
        let answers = answers.replace("ALL", all).replace("EXPLICIT", explicit);
        sandbox.stand_in("pacman", &answers.replace("FOREIGN", foreign));
        sandbox.op_at_once("packages installed", &[])
    };
    // By name, whatever the order pacman lists them in.
    let all = r"printf '%s\n' 'b 2:1.0-3' 'a 1.0-1' 'c d e'";
    let packages = |explicit: &str, foreign: &[&str]| {
        let package = |name: &str, version: &str| {
            json!({
                "name": name,
                "version": version,
                "explicit": name == explicit,
                "foreign": foreign.contains(&name),
            })
        };
        vec![json!([
            package("a", "1.0-1"),
            package("b", "2:1.0-3"),
            package("c", "d e"),
        ])]
    };
    let listed = lists(all, "echo a", "echo b; echo c");
    assert_eq!((listed.code, &*listed.err), (Some(0), ""));
    assert_eq!(told(&listed.out), packages("a", &["b", "c"]));
    assert_eq!(listed.calls, ["pacman -Q", "pacman -Qqe", "pacman -Qqm"]);
    assert_eq!(listed.events, NONE);

    // pacman ends with 1 when a list is empty.
    let alone = lists(all, "exit 1", "exit 1");
    assert_eq!((alone.code, told(&alone.out)), (Some(0), packages("", &[])));
    assert_eq!(
        (&alone.calls, &alone.events),
        (&listed.calls, &listed.events)
    );
    let none = lists("true", "exit 1", "exit 1");
    assert_eq!((none.code, told(&none.out)), (Some(0), vec![json!([])]));
    assert_eq!((&none.calls, &none.events), (&listed.calls, &listed.events));

    let failed = lists("echo 'a 1-1'; exit 3", "echo a", "echo b");
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
    assert_eq!(failed.events, ["fail\t3"]);
    assert_eq!(failed.calls, ["pacman -Q", "pacman -Qqm"]);

    let failed = lists(all, "echo a; exit 2", "echo b");
    assert_eq!(failed.out, "");
    assert_eq!(failed.events, ["fail\t2"]);
    assert_eq!((failed.code, &failed.calls), (Some(1), &listed.calls));

    let failed = lists(all, "echo a", "echo b; exit 4");
    assert_eq!(failed.out, "");
    assert_eq!(failed.events, ["fail\t4"]);
    assert_eq!((failed.code, &failed.calls), (Some(1), &listed.calls));
}

#[test]
fn a_search_that_finds_nothing_is_no_failure() {
    let sandbox = Sandbox::new("packages-search");
    let matches = "echo 'core/foo 1.0-1'; echo '    Foo'; echo '    for all'
        echo 'extra/bar 2:3-4 (group) [installed: 2:3-3]'; echo '    Bar'";
    sandbox.stand_in("pacman", matches);
    let found = sandbox.op_of("packages search", &["^fo+ bar$"], TRACED);
    assert_eq!(sandbox.tree(), []);
    let package = |repo: &str, name: &str, version: &str, description: &str| {
        json!({
            "repo": repo,
            "name": name,
            "version": version,
            "description": description,
            "installed": name == "bar",
        })
    };
    let listed = json!([
        package("core", "foo", "1.0-1", "Foo for all"),
        package("extra", "bar", "2:3-4", "Bar"),
    ]);
    assert_eq!((found.code, told(&found.out)), (Some(0), vec![listed]));
    assert_eq!(found.calls, ["pacman -Ss -- ^fo+ bar$"]);
    assert_eq!(found.events, ["cmd\tpacman -Ss -- '^fo+ bar$'"]);

    sandbox.stand_in("pacman", "exit 1");
    let nothing = sandbox.op("packages search foo", &[]);
    assert_eq!(nothing.events, NONE);
    assert_eq!(nothing.calls, ["pacman -Ss -- foo"]);
    assert_eq!(
        (nothing.code, told(&nothing.out), nothing.events.len()),
        (Some(0), vec![json!([])], 0)
    );
    sandbox.stand_in("pacman", "exit 2");
    let failed = sandbox.op("packages search foo", &[]);
    assert_eq!(failed.out, "");
    assert_eq!(failed.calls, ["pacman -Ss -- foo"]);
    assert_eq!(
        (failed.code, &failed.events[..]),
        (Some(1), &["fail\t2".to_string()][..])
    );

    let unasked = sandbox.op("packages search", &[]);
    assert_eq!((unasked.code, &*unasked.out), (Some(1), ""));
    assert_eq!(unasked.calls, NONE);
    assert_eq!(
        (unasked.calls.len(), &unasked.events[..]),
        (0, &["fail\t1".to_string()][..])
    );
}

#[test]
fn the_aur_is_asked_a_hundred_names_at_a_time() {
    let sandbox = Sandbox::new("packages-aur");
    let rpc = "https://aur.archlinux.org/rpc/";
    // An answer with one package, named after the last field of the request.
    let answers = r#"asked="${@: -2:1}"
        printf '{"type":"multiinfo","results":[{"Name":"%s","PackageBase":"base","Version":"1-1"}]}' "${asked#*=}""#;
    sandbox.stand_in("curl", answers);
    let package = |name: &str| {
        json!({
            "Name": name,
            "PackageBase": "base",
            "Version": "1-1",
            "Description": null,
            "URL": null,
            "NumVotes": 0,
            "Popularity": 0.0,
            "OutOfDate": null,
            "Maintainer": null,
            "LastModified": 0,
            "Depends": null,
            "MakeDepends": null,
            "CheckDepends": null,
        })
    };
    let found = sandbox.op_of("packages aur-search", &["foo bar"], TRACED);
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        (found.code, told(&found.out)),
        (Some(0), vec![json!([package("foo bar")])])
    );
    let search = "-G --data-urlencode v=5 --data-urlencode type=search \
                  --data-urlencode by=name-desc --data-urlencode";
    assert_eq!(found.calls, [format!("{FETCH} {search} arg=foo bar {rpc}")]);
    assert_eq!(
        found.events,
        [format!("cmd\t{FETCH} {search} 'arg=foo bar' {rpc}")]
    );

    let names: Vec<String> = (0..201).map(|n| format!("p{n}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let asked = sandbox.op_of("packages aur-info", &names, &[]);
    assert_eq!(asked.events, NONE);
    assert_eq!(
        asked.calls,
        [
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 -G --data-urlencode v=5 --data-urlencode type=info --data-urlencode arg[]=p0 --data-urlencode arg[]=p1 --data-urlencode arg[]=p2 --data-urlencode arg[]=p3 --data-urlencode arg[]=p4 --data-urlencode arg[]=p5 --data-urlencode arg[]=p6 --data-urlencode arg[]=p7 --data-urlencode arg[]=p8 --data-urlencode arg[]=p9 --data-urlencode arg[]=p10 --data-urlencode arg[]=p11 --data-urlencode arg[]=p12 --data-urlencode arg[]=p13 --data-urlencode arg[]=p14 --data-urlencode arg[]=p15 --data-urlencode arg[]=p16 --data-urlencode arg[]=p17 --data-urlencode arg[]=p18 --data-urlencode arg[]=p19 --data-urlencode arg[]=p20 --data-urlencode arg[]=p21 --data-urlencode arg[]=p22 --data-urlencode arg[]=p23 --data-urlencode arg[]=p24 --data-urlencode arg[]=p25 --data-urlencode arg[]=p26 --data-urlencode arg[]=p27 --data-urlencode arg[]=p28 --data-urlencode arg[]=p29 --data-urlencode arg[]=p30 --data-urlencode arg[]=p31 --data-urlencode arg[]=p32 --data-urlencode arg[]=p33 --data-urlencode arg[]=p34 --data-urlencode arg[]=p35 --data-urlencode arg[]=p36 --data-urlencode arg[]=p37 --data-urlencode arg[]=p38 --data-urlencode arg[]=p39 --data-urlencode arg[]=p40 --data-urlencode arg[]=p41 --data-urlencode arg[]=p42 --data-urlencode arg[]=p43 --data-urlencode arg[]=p44 --data-urlencode arg[]=p45 --data-urlencode arg[]=p46 --data-urlencode arg[]=p47 --data-urlencode arg[]=p48 --data-urlencode arg[]=p49 --data-urlencode arg[]=p50 --data-urlencode arg[]=p51 --data-urlencode arg[]=p52 --data-urlencode arg[]=p53 --data-urlencode arg[]=p54 --data-urlencode arg[]=p55 --data-urlencode arg[]=p56 --data-urlencode arg[]=p57 --data-urlencode arg[]=p58 --data-urlencode arg[]=p59 --data-urlencode arg[]=p60 --data-urlencode arg[]=p61 --data-urlencode arg[]=p62 --data-urlencode arg[]=p63 --data-urlencode arg[]=p64 --data-urlencode arg[]=p65 --data-urlencode arg[]=p66 --data-urlencode arg[]=p67 --data-urlencode arg[]=p68 --data-urlencode arg[]=p69 --data-urlencode arg[]=p70 --data-urlencode arg[]=p71 --data-urlencode arg[]=p72 --data-urlencode arg[]=p73 --data-urlencode arg[]=p74 --data-urlencode arg[]=p75 --data-urlencode arg[]=p76 --data-urlencode arg[]=p77 --data-urlencode arg[]=p78 --data-urlencode arg[]=p79 --data-urlencode arg[]=p80 --data-urlencode arg[]=p81 --data-urlencode arg[]=p82 --data-urlencode arg[]=p83 --data-urlencode arg[]=p84 --data-urlencode arg[]=p85 --data-urlencode arg[]=p86 --data-urlencode arg[]=p87 --data-urlencode arg[]=p88 --data-urlencode arg[]=p89 --data-urlencode arg[]=p90 --data-urlencode arg[]=p91 --data-urlencode arg[]=p92 --data-urlencode arg[]=p93 --data-urlencode arg[]=p94 --data-urlencode arg[]=p95 --data-urlencode arg[]=p96 --data-urlencode arg[]=p97 --data-urlencode arg[]=p98 --data-urlencode arg[]=p99 https://aur.archlinux.org/rpc/",
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 -G --data-urlencode v=5 --data-urlencode type=info --data-urlencode arg[]=p100 --data-urlencode arg[]=p101 --data-urlencode arg[]=p102 --data-urlencode arg[]=p103 --data-urlencode arg[]=p104 --data-urlencode arg[]=p105 --data-urlencode arg[]=p106 --data-urlencode arg[]=p107 --data-urlencode arg[]=p108 --data-urlencode arg[]=p109 --data-urlencode arg[]=p110 --data-urlencode arg[]=p111 --data-urlencode arg[]=p112 --data-urlencode arg[]=p113 --data-urlencode arg[]=p114 --data-urlencode arg[]=p115 --data-urlencode arg[]=p116 --data-urlencode arg[]=p117 --data-urlencode arg[]=p118 --data-urlencode arg[]=p119 --data-urlencode arg[]=p120 --data-urlencode arg[]=p121 --data-urlencode arg[]=p122 --data-urlencode arg[]=p123 --data-urlencode arg[]=p124 --data-urlencode arg[]=p125 --data-urlencode arg[]=p126 --data-urlencode arg[]=p127 --data-urlencode arg[]=p128 --data-urlencode arg[]=p129 --data-urlencode arg[]=p130 --data-urlencode arg[]=p131 --data-urlencode arg[]=p132 --data-urlencode arg[]=p133 --data-urlencode arg[]=p134 --data-urlencode arg[]=p135 --data-urlencode arg[]=p136 --data-urlencode arg[]=p137 --data-urlencode arg[]=p138 --data-urlencode arg[]=p139 --data-urlencode arg[]=p140 --data-urlencode arg[]=p141 --data-urlencode arg[]=p142 --data-urlencode arg[]=p143 --data-urlencode arg[]=p144 --data-urlencode arg[]=p145 --data-urlencode arg[]=p146 --data-urlencode arg[]=p147 --data-urlencode arg[]=p148 --data-urlencode arg[]=p149 --data-urlencode arg[]=p150 --data-urlencode arg[]=p151 --data-urlencode arg[]=p152 --data-urlencode arg[]=p153 --data-urlencode arg[]=p154 --data-urlencode arg[]=p155 --data-urlencode arg[]=p156 --data-urlencode arg[]=p157 --data-urlencode arg[]=p158 --data-urlencode arg[]=p159 --data-urlencode arg[]=p160 --data-urlencode arg[]=p161 --data-urlencode arg[]=p162 --data-urlencode arg[]=p163 --data-urlencode arg[]=p164 --data-urlencode arg[]=p165 --data-urlencode arg[]=p166 --data-urlencode arg[]=p167 --data-urlencode arg[]=p168 --data-urlencode arg[]=p169 --data-urlencode arg[]=p170 --data-urlencode arg[]=p171 --data-urlencode arg[]=p172 --data-urlencode arg[]=p173 --data-urlencode arg[]=p174 --data-urlencode arg[]=p175 --data-urlencode arg[]=p176 --data-urlencode arg[]=p177 --data-urlencode arg[]=p178 --data-urlencode arg[]=p179 --data-urlencode arg[]=p180 --data-urlencode arg[]=p181 --data-urlencode arg[]=p182 --data-urlencode arg[]=p183 --data-urlencode arg[]=p184 --data-urlencode arg[]=p185 --data-urlencode arg[]=p186 --data-urlencode arg[]=p187 --data-urlencode arg[]=p188 --data-urlencode arg[]=p189 --data-urlencode arg[]=p190 --data-urlencode arg[]=p191 --data-urlencode arg[]=p192 --data-urlencode arg[]=p193 --data-urlencode arg[]=p194 --data-urlencode arg[]=p195 --data-urlencode arg[]=p196 --data-urlencode arg[]=p197 --data-urlencode arg[]=p198 --data-urlencode arg[]=p199 https://aur.archlinux.org/rpc/",
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 -G --data-urlencode v=5 --data-urlencode type=info --data-urlencode arg[]=p200 https://aur.archlinux.org/rpc/"
        ]
    );
    assert_eq!(sandbox.tree(), []);
    // The packages of every answer, in the order asked.
    let each = json!([package("p99"), package("p199"), package("p200")]);
    assert_eq!((asked.code, told(&asked.out)), (Some(0), vec![each]));
    let info = "-G --data-urlencode v=5 --data-urlencode type=info --data-urlencode";
    let names_in = |call: &String| call.matches(" --data-urlencode arg[]=").count();
    assert_eq!(
        asked.calls.iter().map(names_in).collect::<Vec<_>>(),
        [100, 100, 1]
    );
    assert!(
        asked.calls[0].starts_with(&format!(
            "{FETCH} {info} arg[]=p0 --data-urlencode arg[]=p1 "
        )),
        "{}",
        asked.calls[0]
    );
    assert!(
        asked.calls[1].ends_with(&format!(" --data-urlencode arg[]=p199 {rpc}")),
        "{}",
        asked.calls[1]
    );
    assert_eq!(asked.calls[2], format!("{FETCH} {info} arg[]=p200 {rpc}"));
    let one = sandbox.op_of("packages aur-info", &["a b"], TRACED);
    assert_eq!(
        (one.code, told(&one.out)),
        (Some(0), vec![json!([package("a b")])])
    );
    assert_eq!(
        one.calls,
        [
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 -G --data-urlencode v=5 --data-urlencode type=info --data-urlencode arg[]=a b https://aur.archlinux.org/rpc/"
        ]
    );
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        one.events,
        [format!("cmd\t{FETCH} {info} 'arg[]=a b' {rpc}")]
    );
    let nothing = sandbox.op("packages aur-info", &[]);
    assert_eq!(nothing.events, NONE);
    assert_eq!(nothing.calls, NONE);
    assert_eq!(
        (nothing.code, told(&nothing.out), nothing.calls.len()),
        (Some(0), vec![json!([])], 0)
    );

    // An answer that is an error, or none, fails with what it says.
    for (answer, says) in [
        (
            r#"{"type":"error","error":"Too many package results."}"#,
            "AUR: Too many package results.\n",
        ),
        ("<html>", "AUR: expected value at line 1 column 1\n"),
    ] {
        sandbox.stand_in("curl", &format!("printf '%s' '{answer}'"));
        let refused = sandbox.op("packages aur-search f", &[]);
        assert_eq!((refused.code, &*refused.out), (Some(1), ""), "{answer}");
        assert_eq!(refused.events, ["fail\t1"], "{answer}");
        assert_eq!(refused.err, says);
    }

    // A request that fails ends it, and the rest is not asked.
    let refused = r#"case "$*" in *'arg[]=p100 '*) echo offline >&2; exit 6 ;; esac; printf x"#;
    sandbox.stand_in("curl", refused);
    let broken = sandbox.op_of("packages aur-info", &names, &[]);
    assert_eq!(broken.events, NONE);
    assert_eq!(
        broken.calls,
        [
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 -G --data-urlencode v=5 --data-urlencode type=info --data-urlencode arg[]=p0 --data-urlencode arg[]=p1 --data-urlencode arg[]=p2 --data-urlencode arg[]=p3 --data-urlencode arg[]=p4 --data-urlencode arg[]=p5 --data-urlencode arg[]=p6 --data-urlencode arg[]=p7 --data-urlencode arg[]=p8 --data-urlencode arg[]=p9 --data-urlencode arg[]=p10 --data-urlencode arg[]=p11 --data-urlencode arg[]=p12 --data-urlencode arg[]=p13 --data-urlencode arg[]=p14 --data-urlencode arg[]=p15 --data-urlencode arg[]=p16 --data-urlencode arg[]=p17 --data-urlencode arg[]=p18 --data-urlencode arg[]=p19 --data-urlencode arg[]=p20 --data-urlencode arg[]=p21 --data-urlencode arg[]=p22 --data-urlencode arg[]=p23 --data-urlencode arg[]=p24 --data-urlencode arg[]=p25 --data-urlencode arg[]=p26 --data-urlencode arg[]=p27 --data-urlencode arg[]=p28 --data-urlencode arg[]=p29 --data-urlencode arg[]=p30 --data-urlencode arg[]=p31 --data-urlencode arg[]=p32 --data-urlencode arg[]=p33 --data-urlencode arg[]=p34 --data-urlencode arg[]=p35 --data-urlencode arg[]=p36 --data-urlencode arg[]=p37 --data-urlencode arg[]=p38 --data-urlencode arg[]=p39 --data-urlencode arg[]=p40 --data-urlencode arg[]=p41 --data-urlencode arg[]=p42 --data-urlencode arg[]=p43 --data-urlencode arg[]=p44 --data-urlencode arg[]=p45 --data-urlencode arg[]=p46 --data-urlencode arg[]=p47 --data-urlencode arg[]=p48 --data-urlencode arg[]=p49 --data-urlencode arg[]=p50 --data-urlencode arg[]=p51 --data-urlencode arg[]=p52 --data-urlencode arg[]=p53 --data-urlencode arg[]=p54 --data-urlencode arg[]=p55 --data-urlencode arg[]=p56 --data-urlencode arg[]=p57 --data-urlencode arg[]=p58 --data-urlencode arg[]=p59 --data-urlencode arg[]=p60 --data-urlencode arg[]=p61 --data-urlencode arg[]=p62 --data-urlencode arg[]=p63 --data-urlencode arg[]=p64 --data-urlencode arg[]=p65 --data-urlencode arg[]=p66 --data-urlencode arg[]=p67 --data-urlencode arg[]=p68 --data-urlencode arg[]=p69 --data-urlencode arg[]=p70 --data-urlencode arg[]=p71 --data-urlencode arg[]=p72 --data-urlencode arg[]=p73 --data-urlencode arg[]=p74 --data-urlencode arg[]=p75 --data-urlencode arg[]=p76 --data-urlencode arg[]=p77 --data-urlencode arg[]=p78 --data-urlencode arg[]=p79 --data-urlencode arg[]=p80 --data-urlencode arg[]=p81 --data-urlencode arg[]=p82 --data-urlencode arg[]=p83 --data-urlencode arg[]=p84 --data-urlencode arg[]=p85 --data-urlencode arg[]=p86 --data-urlencode arg[]=p87 --data-urlencode arg[]=p88 --data-urlencode arg[]=p89 --data-urlencode arg[]=p90 --data-urlencode arg[]=p91 --data-urlencode arg[]=p92 --data-urlencode arg[]=p93 --data-urlencode arg[]=p94 --data-urlencode arg[]=p95 --data-urlencode arg[]=p96 --data-urlencode arg[]=p97 --data-urlencode arg[]=p98 --data-urlencode arg[]=p99 https://aur.archlinux.org/rpc/",
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 -G --data-urlencode v=5 --data-urlencode type=info --data-urlencode arg[]=p100 --data-urlencode arg[]=p101 --data-urlencode arg[]=p102 --data-urlencode arg[]=p103 --data-urlencode arg[]=p104 --data-urlencode arg[]=p105 --data-urlencode arg[]=p106 --data-urlencode arg[]=p107 --data-urlencode arg[]=p108 --data-urlencode arg[]=p109 --data-urlencode arg[]=p110 --data-urlencode arg[]=p111 --data-urlencode arg[]=p112 --data-urlencode arg[]=p113 --data-urlencode arg[]=p114 --data-urlencode arg[]=p115 --data-urlencode arg[]=p116 --data-urlencode arg[]=p117 --data-urlencode arg[]=p118 --data-urlencode arg[]=p119 --data-urlencode arg[]=p120 --data-urlencode arg[]=p121 --data-urlencode arg[]=p122 --data-urlencode arg[]=p123 --data-urlencode arg[]=p124 --data-urlencode arg[]=p125 --data-urlencode arg[]=p126 --data-urlencode arg[]=p127 --data-urlencode arg[]=p128 --data-urlencode arg[]=p129 --data-urlencode arg[]=p130 --data-urlencode arg[]=p131 --data-urlencode arg[]=p132 --data-urlencode arg[]=p133 --data-urlencode arg[]=p134 --data-urlencode arg[]=p135 --data-urlencode arg[]=p136 --data-urlencode arg[]=p137 --data-urlencode arg[]=p138 --data-urlencode arg[]=p139 --data-urlencode arg[]=p140 --data-urlencode arg[]=p141 --data-urlencode arg[]=p142 --data-urlencode arg[]=p143 --data-urlencode arg[]=p144 --data-urlencode arg[]=p145 --data-urlencode arg[]=p146 --data-urlencode arg[]=p147 --data-urlencode arg[]=p148 --data-urlencode arg[]=p149 --data-urlencode arg[]=p150 --data-urlencode arg[]=p151 --data-urlencode arg[]=p152 --data-urlencode arg[]=p153 --data-urlencode arg[]=p154 --data-urlencode arg[]=p155 --data-urlencode arg[]=p156 --data-urlencode arg[]=p157 --data-urlencode arg[]=p158 --data-urlencode arg[]=p159 --data-urlencode arg[]=p160 --data-urlencode arg[]=p161 --data-urlencode arg[]=p162 --data-urlencode arg[]=p163 --data-urlencode arg[]=p164 --data-urlencode arg[]=p165 --data-urlencode arg[]=p166 --data-urlencode arg[]=p167 --data-urlencode arg[]=p168 --data-urlencode arg[]=p169 --data-urlencode arg[]=p170 --data-urlencode arg[]=p171 --data-urlencode arg[]=p172 --data-urlencode arg[]=p173 --data-urlencode arg[]=p174 --data-urlencode arg[]=p175 --data-urlencode arg[]=p176 --data-urlencode arg[]=p177 --data-urlencode arg[]=p178 --data-urlencode arg[]=p179 --data-urlencode arg[]=p180 --data-urlencode arg[]=p181 --data-urlencode arg[]=p182 --data-urlencode arg[]=p183 --data-urlencode arg[]=p184 --data-urlencode arg[]=p185 --data-urlencode arg[]=p186 --data-urlencode arg[]=p187 --data-urlencode arg[]=p188 --data-urlencode arg[]=p189 --data-urlencode arg[]=p190 --data-urlencode arg[]=p191 --data-urlencode arg[]=p192 --data-urlencode arg[]=p193 --data-urlencode arg[]=p194 --data-urlencode arg[]=p195 --data-urlencode arg[]=p196 --data-urlencode arg[]=p197 --data-urlencode arg[]=p198 --data-urlencode arg[]=p199 https://aur.archlinux.org/rpc/"
        ]
    );
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        (broken.code, &*broken.out, broken.calls.len()),
        (Some(10), "", 2)
    );
    assert_eq!(broken.events.len(), 0);
    sandbox.stand_in("curl", "printf partial; exit 22");
    let unreachable = sandbox.op("packages aur-search foo", &[]);
    assert_eq!(unreachable.events, NONE);
    assert_eq!(
        unreachable.calls,
        [
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 -G --data-urlencode v=5 --data-urlencode type=search --data-urlencode by=name-desc --data-urlencode arg=foo https://aur.archlinux.org/rpc/"
        ]
    );
    assert_eq!((unreachable.code, &*unreachable.out), (Some(10), ""));
}

#[test]
fn the_details_of_a_package_are_of_that_package_only() {
    let sandbox = Sandbox::new("packages-info");
    let answers = r#"case "$1 $3" in
        "-Si core/foo") echo 'Repository      : core' ;;
        "-Qq foo") echo foo ;;
        "-Qq sh") echo bash ;;
        "-Qq half") echo half ;;
        "-Qi foo") printf '%s\n' 'Name            : foo' 'Depends On      : glibc' \
            '                  bash' 'Licenses        : None' ;;
        *) echo "error: package '$3' was not found" >&2; exit 1 ;;
    esac"#;
    sandbox.stand_in("pacman", answers);
    let sync = sandbox.op("packages info sync core/foo", TRACED);
    assert_eq!(
        (sync.code, told(&sync.out)),
        (Some(0), vec![json!([["Repository", "core"]])])
    );
    assert_eq!(sync.calls, ["pacman -Si -- core/foo"]);
    assert_eq!(sync.events, ["cmd\tpacman -Si -- core/foo"]);
    let gone = sandbox.op("packages info sync core/gone", &[]);
    assert_eq!(gone.out, "");
    assert_eq!(gone.events, NONE);
    assert_eq!(gone.calls, ["pacman -Si -- core/gone"]);
    assert_eq!((gone.code, gone.events.len()), (Some(11), 0));

    let local = sandbox.op("packages info local foo", &[]);
    assert_eq!(local.events, NONE);
    let details = json!([
        ["Name", "foo"],
        ["Depends On", "glibc bash"],
        ["Licenses", "None"]
    ]);
    assert_eq!((local.code, told(&local.out)), (Some(0), vec![details]));
    assert_eq!(local.calls, ["pacman -Qq -- foo", "pacman -Qi -- foo"]);
    // A package that provides the name is another.
    let provided = sandbox.op("packages info local sh", &[]);
    assert_eq!(provided.events, NONE);
    assert_eq!((provided.code, &*provided.out), (Some(11), ""));
    assert_eq!(provided.calls, ["pacman -Qq -- sh"]);
    let missing = sandbox.op("packages info local gone", &[]);
    assert_eq!(missing.out, "");
    assert_eq!(missing.events, NONE);
    assert_eq!(missing.calls, ["pacman -Qq -- gone"]);
    assert_eq!((missing.code, &*missing.err), (Some(11), ""));
    let unread = sandbox.op("packages info local half", &[]);
    assert_eq!(unread.out, "");
    assert_eq!(unread.events, NONE);
    assert_eq!(unread.code, Some(11));
    assert_eq!(unread.calls, ["pacman -Qq -- half", "pacman -Qi -- half"]);
}

/// What `packages versions` answers, from a line for each version, with `cache` or `archive`
/// and where it lies between tabs, and the line `failed`, a tab and `archive` where the archive
/// was out of reach.
fn versions(lines: &str) -> Vec<Value> {
    let (mut versions, mut unreachable) = (Vec::new(), false);
    for line in lines.lines() {
        match line.split('\t').collect::<Vec<_>>()[..] {
            ["failed", "archive"] => unreachable = true,
            [version, place @ ("cache" | "archive"), location] => versions.push(json!({
                "version": version,
                "location": location,
                "cached": place == "cache",
            })),
            _ => panic!("{line}"),
        }
    }
    vec![json!({"versions": versions, "unreachable": unreachable})]
}

/// pacsort as it is called, in an order that does not depend on the one of its input.
const SORTED: &str = "LC_ALL=C /usr/bin/sort --reverse";

#[test]
fn the_versions_of_a_package_come_from_the_cache_and_the_archive() {
    let sandbox = Sandbox::new("packages-versions");
    let dir = sandbox.dir.display().to_string();
    sandbox.configured().stand_in("pacsort", SORTED);
    for file in [
        "foo-1.0-1-x86_64.pkg.tar.zst",
        "foo-1.0-1-x86_64.pkg.tar.zst.sig",
        "foo-0.7-1-any.pkg.tar.zst.sig",
        "foo-1.0-1-any.pkg.tar.xz",
        "foo-2:1.1-1-x86_64.pkg.tar.zst",
        "foo-bar-3.0-1-any.pkg.tar.zst",
        "foo-0.9-any.pkg.tar.zst",
        "foo-0.8-1-x86_64.pkg.tar",
        "foobar-1-1-any.pkg.tar.zst",
        "bar-1-1-any.pkg.tar.zst",
    ] {
        sandbox.file(&format!("pkg/{file}"), "");
    }
    let page = |status: &str, code: &str| {
        let lines = [
            r#"<a href="../">../</a>"#,
            r#"<a href="foo-1.0-1-x86_64.pkg.tar.zst">a</a><a href="foo-1.0-1-x86_64.pkg.tar.zst.sig">b</a>"#,
            r#"<a href="foo-1%3A0.9-2-x86_64.pkg.tar.zst">c</a> <a href="foo-1.2%2Bgit-1-any.pkg.tar.xz">d</a>"#,
            r#"<a href="foo-bar-3.0-1-any.pkg.tar.zst">e</a> <a href="foo-7-1-any.pkg.tar.Z">f</a>"#,
        ];
        let lines: Vec<String> = lines.iter().map(|line| format!("'{line}'")).collect();
        let body = format!(
            "printf '%s\\n' {}; printf '\\n{status}'; exit {code}",
            lines.join(" ")
        );
        sandbox.stand_in("curl", &body);
    };
    let archive = "https://archive.archlinux.org/packages/f/foo/";
    let cached = format!(
        "2:1.1-1\tcache\t{dir}/pkg/foo-2:1.1-1-x86_64.pkg.tar.zst\n\
         1.0-1\tcache\t{dir}/pkg/foo-1.0-1-any.pkg.tar.xz\n"
    );

    page("200", "0");
    let both = sandbox.op("packages versions foo", TRACED);
    assert_eq!(both.code, Some(0));
    assert_eq!(
        told(&both.out),
        versions(&format!(
            "2:1.1-1\tcache\t{dir}/pkg/foo-2:1.1-1-x86_64.pkg.tar.zst\n\
             1:0.9-2\tarchive\t{archive}foo-1%3A0.9-2-x86_64.pkg.tar.zst\n\
             1.2+git-1\tarchive\t{archive}foo-1.2%2Bgit-1-any.pkg.tar.xz\n\
             1.0-1\tcache\t{dir}/pkg/foo-1.0-1-any.pkg.tar.xz\n"
        ))
    );
    assert_eq!(
        both.calls,
        [
            "pacman-conf CacheDir".to_string(),
            format!("{FETCH} --write-out \\n%{{http_code}} {archive}"),
            "pacsort --reverse --separator \t --key 1".to_string(),
        ]
    );
    assert_eq!(
        both.events,
        [
            "cmd\tpacman-conf CacheDir".to_string(),
            format!("cmd\t{FETCH} --write-out '\\n%{{http_code}}' {archive}"),
            "cmd\tpacsort --reverse --separator $'\\t' --key 1".to_string(),
        ]
    );

    // Not found means the package was never in an official repository.
    page("404", "22");
    let never = sandbox.op("packages versions foo", &[]);
    assert_eq!(never.events, NONE);
    assert_eq!(
        never.calls,
        [
            "pacman-conf CacheDir",
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 --write-out \\n\
     %{http_code} https://archive.archlinux.org/packages/f/foo/",
            "pacsort --reverse --separator \t --key 1"
        ]
    );
    assert_eq!((never.code, told(&never.out)), (Some(0), versions(&cached)));
    for (status, code) in [("500", "22"), ("000", "6"), ("404", "7")] {
        page(status, code);
        let unreachable = sandbox.op("packages versions foo", &[]);
        assert_eq!(unreachable.events, NONE);
        assert_eq!(
            unreachable.calls,
            [
                "pacman-conf CacheDir",
                "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 --write-out \\n\
     %{http_code} https://archive.archlinux.org/packages/f/foo/",
                "pacsort --reverse --separator \t --key 1"
            ]
        );
        assert_eq!(unreachable.code, Some(0), "{status}");
        assert_eq!(
            told(&unreachable.out),
            versions(&format!("failed\tarchive\n{cached}")),
            "{status}"
        );
    }

    page("404", "22");
    let unknown = sandbox.op("packages versions fo", &[]);
    assert_eq!(
        unknown.calls,
        [
            "pacman-conf CacheDir",
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 --write-out \\n\
     %{http_code} https://archive.archlinux.org/packages/f/fo/"
        ]
    );
    assert_eq!(unknown.events, NONE);
    assert_eq!((unknown.code, told(&unknown.out)), (Some(0), versions("")));
    assert_eq!(unknown.calls.len(), 2, "{:?}", unknown.calls);
    assert!(unknown.calls[1].ends_with(" https://archive.archlinux.org/packages/f/fo/"));

    sandbox.stand_in("pacsort", "exit 3");
    let unsorted = sandbox.op("packages versions foo", &[]);
    assert_eq!(
        unsorted.calls,
        [
            "pacman-conf CacheDir",
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 --write-out \\n\
     %{http_code} https://archive.archlinux.org/packages/f/foo/",
            "pacsort --reverse --separator \t --key 1"
        ]
    );
    assert_eq!(
        (unsorted.code, &*unsorted.out, &unsorted.events[..]),
        (Some(1), "", &["fail\t3".to_string()][..])
    );
    // A cache that cannot be listed leaves the archive.
    sandbox.stand_in("pacman-conf", "exit 1");
    sandbox.stand_in("pacsort", SORTED);
    page("200", "0");
    let remote = sandbox.op("packages versions foo", &[]);
    let listed = versions(
        "1:0.9-2\tarchive\thttps://archive.archlinux.org/packages/f/foo/foo-1%3A0.9-2-x86_64.pkg.tar.zst\n\
         1.2+git-1\tarchive\thttps://archive.archlinux.org/packages/f/foo/foo-1.2%2Bgit-1-any.pkg.tar.xz\n\
         1.0-1\tarchive\thttps://archive.archlinux.org/packages/f/foo/foo-1.0-1-x86_64.pkg.tar.zst\n",
    );
    assert_eq!(told(&remote.out), listed);
    assert_eq!(remote.events, NONE);
    assert_eq!(
        remote.calls,
        [
            "pacman-conf CacheDir",
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 --write-out \\n\
     %{http_code} https://archive.archlinux.org/packages/f/foo/",
            "pacsort --reverse --separator \t --key 1"
        ]
    );
    assert_eq!((remote.code, remote.events.len()), (Some(0), 0));
}

#[test]
fn unmet_dependencies_are_those_no_repository_provides() {
    let mut sandbox = Sandbox::new("packages-unmet");
    sandbox.input = true;
    let answers = r#"case "$1" in
        -T) MISSING ;;
        -Sddp)
            /usr/bin/readlink /proc/self/fd/0 >>"${0%/bin/*}/calls"
            echo noise; echo noise >&2
            [ "${!#}" = 'b>=2' ]
            ;;
    esac"#;
    let missing = |told: &str| sandbox.stand_in("pacman", &answers.replace("MISSING", told));
    missing(r"printf '%s\n' 'b>=2' 'c: d'; exit 127");
    let deps = ["a", "b>=2", "c: d"];
    let unmet = sandbox.op_of("packages unmet", &deps, TRACED);
    assert_eq!(sandbox.tree(), []);
    assert_eq!((unmet.code, &*unmet.err), (Some(0), ""));
    assert_eq!(told(&unmet.out), [json!(["c: d"])]);
    let provided = "pacman -Sddp --noconfirm --print-format %n --";
    assert_eq!(
        unmet.calls,
        [
            "pacman -T -- a b>=2 c: d",
            &format!("{provided} b>=2"),
            "/dev/null",
            &format!("{provided} c: d"),
            "/dev/null",
        ]
    );
    assert_eq!(
        unmet.events,
        [
            "cmd\tpacman -T -- a 'b>=2' 'c: d'",
            &format!("cmd\t{provided} 'b>=2'"),
            &format!("cmd\t{provided} 'c: d'"),
        ]
    );

    missing("true");
    let met = sandbox.op_of("packages unmet", &deps, &[]);
    assert_eq!(met.events, NONE);
    assert_eq!(met.calls, ["pacman -T -- a b>=2 c: d"]);
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        (met.code, told(&met.out), met.calls.len()),
        (Some(0), vec![json!([])], 1)
    );
    missing("echo c; exit 1");
    let failed = sandbox.op_of("packages unmet", &deps, &[]);
    assert_eq!(
        failed.calls,
        [
            "pacman -T -- a b>=2 c: d",
            "pacman -Sddp --noconfirm --print-format %n -- c",
            "/dev/null"
        ]
    );
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        (failed.code, &*failed.out, &failed.events[..]),
        (Some(1), "", &["fail\t1".to_string()][..])
    );
}

/// The tree with no file in it, as git names it.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// How git is called for the files of the package `foo`, as stored at a commit.
fn cloned(work: &str, tree: &str) -> String {
    format!(
        "timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null \
         GIT_TERMINAL_PROMPT=0 git --attr-source={tree} -c core.attributesFile=/dev/null \
         -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD \
         https://aur.archlinux.org/foo.git {work}/foo"
    )
}

/// The AUR package `foo` as a folder of the sandbox, its commits made by `commands` with
/// `commit`, of every file or the one named. Operations run where git fails, with git settings
/// of the user that change files, and clone the folder in place of the AUR. Returns what they
/// get as their environment for that.
fn aur_package(sandbox: &mut Sandbox, commands: &str) -> Vec<(&'static str, String)> {
    let aur = sandbox.dir.join("aur");
    std::fs::create_dir_all(&aur).unwrap();
    let script = format!(
        r#"set -e
        commit() {{ git add -- "${{1:-.}}"; git -c user.name=a -c user.email=a commit --quiet -m a; }}
        git init --quiet broken
        echo '[' >broken/.git/config
        mkdir git
        echo '* text eol=crlf' >git/attributes
        git init --quiet foo.git
        cd foo.git
        {commands}"#
    );
    let mut made = Command::new("/usr/bin/bash");
    made.args(["-c", &script]).current_dir(&aur);
    made.env("GIT_CONFIG_GLOBAL", "/dev/null");
    assert!(made.status().unwrap().success());
    let own = "[core]\nautocrlf = true\n\
        [url \"ssh://nowhere/\"]\ninsteadOf = https://aur.archlinux.org/foo";
    std::fs::write(aur.join("gitconfig"), own).unwrap();
    sandbox.stand_in("git", r#"exec /usr/bin/git "$@""#);
    let local = r#"[ "$4" = GIT_ALLOW_PROTOCOL=https ] || exit 1
        PATH=/usr/bin exec /usr/bin/env GIT_ALLOW_PROTOCOL=file "${@:5}""#;
    sandbox.stand_in("timeout", local);
    sandbox.cwd = Some(aur.join("broken"));
    let aur = aur.display().to_string();
    vec![
        ("XDG_CONFIG_HOME", aur.clone()),
        ("GIT_CONFIG_GLOBAL", format!("{aur}/gitconfig")),
        ("GIT_CONFIG_COUNT", "1".to_string()),
        ("GIT_CONFIG_KEY_0", format!("url.file://{aur}/.insteadOf")),
        (
            "GIT_CONFIG_VALUE_0",
            "https://aur.archlinux.org/".to_string(),
        ),
    ]
}

/// The commit `rev` of the package in the sandbox.
fn commit_of(sandbox: &Sandbox, rev: &str) -> String {
    let mut git = Command::new("/usr/bin/git");
    git.args(["rev-parse", rev])
        .current_dir(sandbox.dir.join("aur/foo.git"));
    let out = String::from_utf8(git.output().unwrap().stdout).unwrap();
    out.trim().to_string()
}

/// An environment with `more` after it, as an operation takes it.
fn with<'a>(
    env: &'a [(&'static str, String)],
    more: &[(&'a str, &'a str)],
) -> Vec<(&'a str, &'a str)> {
    let env = env.iter().map(|(name, value)| (*name, value.as_str()));
    env.chain(more.iter().copied()).collect()
}

#[test]
fn a_review_shows_every_file_as_it_is_built() {
    let mut sandbox = Sandbox::new("packages-review");
    let hostile = aur_package(
        &mut sandbox,
        r#"echo '# $Format:evil$ ¥' >PKGBUILD
        echo hidden >foo.install
        echo dash >-
        echo break >$'logo.png\nx.install'
        ln -s foo.install link.install
        { yes | head -n 100000; printf '\0'; } >late.sh
        : >empty
        echo 'install = .SRCINFO' >.SRCINFO
        echo a >sub-a
        mkdir sub
        printf 'no end\r\n\nof line' >sub/PKGBUILD
        commit
        echo '* export-ignore export-subst working-tree-encoding=SHIFT_JIS' >.gitattributes
        commit .gitattributes
        ln -s foo.git ../clone.git"#,
    );
    let dir = sandbox.dir.display().to_string();
    let commit = commit_of(&sandbox, "HEAD");
    let files = [
        "PKGBUILD\n\t# $Format:evil$ ¥",
        "-\n\tdash",
        ".SRCINFO\n\tinstall = .SRCINFO",
        ".gitattributes\n\t* export-ignore export-subst working-tree-encoding=SHIFT_JIS",
        "empty",
        "foo.install\n\thidden",
        "late.sh\nbinary",
        "link.install\nbinary",
        "logo.png?x.install\n\tbreak",
        "sub-a\n\ta",
        "sub/PKGBUILD\n\tno end\r\n\t\n\tof line",
    ];
    let files: String = files.iter().map(|f| format!("file\t{f}\n")).collect();
    let env = with(&hostile, TRACED);
    let work = format!("{dir}/tmp/tmp.*");
    for name in ["foo", "clone"] {
        let shown = sandbox.op_of("packages pkgbuild", &[name], &env);
        assert_eq!(shown.code, Some(0), "{}", shown.err);
        assert_eq!(shown.out, format!("commit\t{commit}\n{files}"), "{name}");
        let calls = [
            format!("git -C {work} hash-object -t tree /dev/null"),
            cloned(&work, EMPTY_TREE).replace("foo", name),
            "git rev-parse HEAD".to_string(),
        ];
        assert_eq!(shown.calls, calls, "{name}");
        assert_eq!(shown.events, calls.map(|call| format!("cmd\t{call}")));
        assert_eq!(sandbox.tree(), []);
    }

    // A package the AUR does not have.
    let unknown = sandbox.op_of("packages pkgbuild", &["bar"], &env);
    assert_eq!(
        unknown.calls,
        [
            &*format!("git -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc642cb6eb9a060e54bf8d69288fbee4904 -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/bar.git {dir}/tmp/tmp.*/bar"
            )
        ]
    );
    assert_eq!(
        unknown.events,
        [
            &*format!("cmd\tgit -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "cmd\ttimeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc642cb6eb9a060e54bf8d69288fbee4904 -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/bar.git {dir}/tmp/tmp.*/bar"
            )
        ]
    );
    assert_eq!((unknown.code, &*unknown.out), (Some(10), ""));
    assert!(unknown.err.contains("bar.git"), "{}", unknown.err);
    assert_eq!(unknown.calls.len(), 2, "{:?}", unknown.calls);
    assert_eq!(sandbox.tree(), []);
}

/// `timeout` ends git, but not the program git leaves the request to.
#[test]
fn a_clone_without_an_answer_ends_at_its_limit() {
    let mut sandbox = Sandbox::new("packages-clone");
    sandbox.input = true;
    let dir = sandbox.dir.display().to_string();
    let work = format!("{dir}/tmp/tmp.*");
    sandbox.stand_in("git", "echo 4b825dc");
    let unanswered = r#"/usr/bin/readlink /proc/self/fd/0 >>"${0%/bin/*}/calls"
        /usr/bin/sleep 9 &
        echo no answer; echo at all >&2; exit 124"#;
    sandbox.stand_in("timeout", unanswered);
    let started = std::time::Instant::now();
    let ended = sandbox.op_of("packages pkgbuild", &["foo"], TRACED);
    assert_eq!(
        ended.calls,
        [
            &*format!("git -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/foo.git {dir}/tmp/tmp.*/foo"
            ),
            "/dev/null"
        ]
    );
    assert!(started.elapsed().as_secs() < 5);
    assert_eq!(
        (ended.code, &*ended.out, &*ended.err),
        (Some(10), "", "no answer\nat all\n")
    );
    let calls = [
        format!("git -C {work} hash-object -t tree /dev/null"),
        cloned(&work, "4b825dc"),
    ];
    assert_eq!(ended.calls[..2], calls);
    assert_eq!(ended.calls[2..], ["/dev/null"]);
    assert_eq!(ended.events, calls.map(|call| format!("cmd\t{call}")));
    assert_eq!(sandbox.tree(), []);

    // A clone that left no folder, and one that is no repository.
    sandbox.stand_in("timeout", "exit 0");
    let absent = sandbox.op_of("packages pkgbuild", &["foo"], &[]);
    assert_eq!(
        absent.calls,
        [
            &*format!("git -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/foo.git {dir}/tmp/tmp.*/foo"
            )
        ]
    );
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        (absent.code, &*absent.out, &absent.events[..]),
        (Some(1), "", &["fail\t1".to_string()][..])
    );
    assert_eq!(absent.calls.len(), 2, "{:?}", absent.calls);
    sandbox.stand_in("timeout", r#"/usr/bin/mkdir "${!#}""#);
    let refuses = r#"if [ "$1" = rev-parse ]; then exit 128; fi; echo 4b825dc"#;
    sandbox.stand_in("git", refuses);
    let empty = sandbox.op_of("packages pkgbuild", &["foo"], &[]);
    assert_eq!(
        empty.calls,
        [
            &*format!("git -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/foo.git {dir}/tmp/tmp.*/foo"
            ),
            "git rev-parse HEAD"
        ]
    );
    assert_eq!(
        (empty.code, &*empty.out, &empty.events[..]),
        (Some(1), "", &["fail\t128".to_string()][..])
    );
    assert_eq!(empty.calls[2..], ["git rev-parse HEAD"]);
    assert_eq!(sandbox.tree(), []);
}

/// pacman with nothing pending and two packages installed, unless `-Qu` is told otherwise.
fn up_to_date(sandbox: &Sandbox, pending: &str) {
    let answers = r#"case "$1" in
        -Qu) PENDING ;;
        -Qq) printf '%s\n' c x ;;
    esac"#;
    sandbox.stand_in("pacman", &answers.replace("PENDING", pending));
}

#[test]
fn packages_are_installed_from_their_source_on_a_system_up_to_date() {
    let sandbox = Sandbox::new("packages-install");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    for helper in ["paru", "yay"] {
        sandbox.stand_in(
            helper,
            r#"echo "pins ${SM_PINS-none}" >>"${0%/bin/*}/calls""#,
        );
    }
    up_to_date(&sandbox, "echo 'linux 6.1 -> 6.2'");
    for source in ["repo", "aur"] {
        let behind = sandbox.op(&format!("packages install {source} a"), &[]);
        assert_eq!(behind.out, "");
        assert_eq!(behind.events, NONE);
        assert_eq!(
            (behind.code, behind.events.len()),
            (Some(13), 0),
            "{source}"
        );
        assert_eq!(behind.calls, ["pacman -Qu"], "{source}");
    }

    up_to_date(&sandbox, "exit 1");
    let repo = sandbox.op("packages install repo core/a b", RUN);
    assert_eq!(repo.out, "");
    assert_eq!(
        repo.calls,
        [
            "systemd-inhibit --list",
            "pacman -Qu",
            "sudo pacman -S --needed -- core/a b"
        ]
    );
    assert_eq!(repo.code, Some(0));
    let installed = "sudo pacman -S --needed -- core/a b";
    assert_eq!(repo.calls[1..], ["pacman -Qu", installed]);
    assert_eq!(
        repo.events,
        ["cmd\tpacman -Qu", &format!("cmd\t{installed}")]
    );

    let paru = [("aur", "paru")];
    sandbox.stand_in("pgrep", "echo 4711");
    let building = sandbox.op("packages install aur a", &paru);
    assert_eq!(building.events, NONE);
    assert_eq!((building.code, &*building.out), (Some(14), ""));
    assert_eq!(building.calls, ["pacman -Qu", "pgrep -x makepkg"]);
    sandbox.stand_in("pgrep", "exit 2");
    let unknown = sandbox.op("packages install aur a", &paru);
    assert_eq!((unknown.code, &*unknown.out), (Some(1), ""));
    assert_eq!(unknown.calls, ["pacman -Qu", "pgrep -x makepkg"]);
    assert_eq!(unknown.events, ["fail\t2"]);

    sandbox.stand_in("pgrep", "exit 1");
    let built = sandbox.op("packages install aur a b", &[paru[0], TRACED[0]]);
    assert_eq!(built.out, "");
    assert_eq!(
        built.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "paru --skipreview -S -- aur/a aur/b",
            "pins none"
        ]
    );
    assert_eq!(built.code, Some(0));
    let asked = ["pacman -Qu", "pgrep -x makepkg"];
    let sync = "paru --skipreview -S -- aur/a aur/b";
    assert_eq!(built.calls[..2], asked);
    assert_eq!(built.calls[2..], [sync, "pins none"]);
    assert_eq!(
        built.events,
        [asked[0], asked[1], sync].map(|call| format!("cmd\t{call}"))
    );
    let yay = sandbox.op("packages install aur a", &[("aur", "yay")]);
    assert_eq!((yay.code, &*yay.out), (Some(0), ""));
    assert_eq!(yay.events, NONE);
    assert_eq!(
        yay.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "yay --answerclean None --answerdiff None --answeredit None -S -- aur/a",
            "pins none"
        ]
    );
    assert_eq!(
        yay.calls[2],
        "yay --answerclean None --answerdiff None --answeredit None -S -- aur/a"
    );

    // In verbose output the person answers the helper on the terminal of the run.
    let asking = [paru[0], ("terminal", "on")];
    let answered = sandbox.op("packages install aur a", &asking);
    assert_eq!((answered.code, &*answered.out), (Some(0), ""));
    assert_eq!(
        answered.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "paru --skipreview -S -- aur/a",
            "pins none"
        ]
    );
    assert_eq!(answered.events, ["terminal\ton", "terminal\toff"]);
    sandbox.stand_in("paru", "exit 5");
    let failed = sandbox.op("packages install aur a", &asking);
    assert_eq!(failed.out, "");
    assert_eq!(
        failed.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "paru --skipreview -S -- aur/a"
        ]
    );
    assert_eq!(failed.code, Some(1));
    assert_eq!(failed.events, ["terminal\ton", "terminal\toff", "fail\t5"]);
    let failed = sandbox.op("packages install aur a", &[paru[0], TRACED[0]]);
    assert_eq!((failed.code, &*failed.out), (Some(1), ""));
    assert_eq!(
        failed.events,
        [
            "cmd\tpacman -Qu",
            "cmd\tpgrep -x makepkg",
            "cmd\tparu --skipreview -S -- aur/a",
            "fail\t5"
        ]
    );
    assert_eq!(
        failed.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "paru --skipreview -S -- aur/a"
        ]
    );
    assert_eq!(
        failed.events[2..],
        ["cmd\tparu --skipreview -S -- aur/a", "fail\t5"]
    );
    // No helper chosen.
    let none = sandbox.op("packages install aur a", &[]);
    assert_eq!(none.out, "");
    assert_eq!(none.calls, ["pacman -Qu", "pgrep -x makepkg"]);
    assert_eq!(
        (none.code, &none.events[..]),
        (Some(1), &["fail\t127".to_string()][..])
    );

    sandbox.stand_in("sudo", "exit 6");
    let refused = sandbox.op("packages install repo a", &[]);
    assert_eq!((refused.code, &*refused.out), (Some(1), ""));
    assert_eq!(
        refused.calls,
        ["pacman -Qu", "sudo pacman -S --needed -- a"]
    );
    assert_eq!(refused.events, ["fail\t6"]);
    let kept = sandbox.op("packages remove a b", RUN);
    assert_eq!((kept.code, &*kept.out), (Some(1), ""));
    assert_eq!(
        kept.calls,
        ["systemd-inhibit --list", "sudo pacman -Rns -- a b"]
    );
    assert_eq!(kept.calls[1..], ["sudo pacman -Rns -- a b"]);
    assert_eq!(kept.events, ["cmd\tsudo pacman -Rns -- a b", "fail\t6"]);
    sandbox.stand_in("sudo", "exit 0");
    let removed = sandbox.op("packages remove a", &[]);
    assert_eq!(removed.out, "");
    assert_eq!(removed.events, NONE);
    assert_eq!(
        (removed.code, &removed.calls[..]),
        (Some(0), &["sudo pacman -Rns -- a".to_string()][..])
    );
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

#[test]
fn a_change_installs_first_and_removes_only_what_is_still_there() {
    let sandbox = Sandbox::new("packages-change");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in("paru", "exit 0");
    up_to_date(&sandbox, "exit 1");
    let paru = [("aur", "paru"), TRACED[0]];
    let all = "packages change remove:c repo:core/a aur:b remove:gone repo:d remove:x";
    let changed = sandbox.op(all, &paru);
    assert_eq!(changed.out, "");
    assert_eq!(changed.code, Some(0));
    let ran = [
        "pacman -Qu",
        "pgrep -x makepkg",
        "sudo pacman -S --needed -- core/a d",
        "paru --skipreview -S -- aur/b",
        "pacman -Qq",
        "sudo pacman -Rns -- c x",
    ];
    assert_eq!(changed.calls, ran);
    assert_eq!(changed.events, ran.map(|call| format!("cmd\t{call}")));

    // Removing alone asks neither for pending updates nor for a build.
    let removed = sandbox.op("packages change remove:c", &[]);
    assert_eq!((removed.code, &*removed.out), (Some(0), ""));
    assert_eq!(removed.events, NONE);
    assert_eq!(removed.calls, [ran[4], "sudo pacman -Rns -- c"]);
    let gone = sandbox.op("packages change remove:gone remove:", &[]);
    assert_eq!(gone.out, "");
    assert_eq!(gone.events, NONE);
    assert_eq!(
        (gone.code, &gone.calls[..]),
        (Some(0), &[ran[4].to_string()][..])
    );
    let nothing = sandbox.op("packages change", &[]);
    assert_eq!(nothing.out, "");
    assert_eq!(nothing.events, NONE);
    assert_eq!(
        (nothing.code, &nothing.calls[..]),
        (Some(0), &[ran[4].to_string()][..])
    );

    sandbox.stand_in("pgrep", "exit 0");
    let repo = sandbox.op("packages change repo:a remove:c", &[]);
    assert_eq!((repo.code, &*repo.out), (Some(0), ""));
    assert_eq!(repo.events, NONE);
    assert_eq!(
        repo.calls,
        [
            ran[0],
            "sudo pacman -S --needed -- a",
            ran[4],
            "sudo pacman -Rns -- c"
        ]
    );
    let building = sandbox.op("packages change repo:a aur:b remove:c", &paru);
    assert_eq!(building.out, "");
    assert_eq!(
        building.events,
        ["cmd\tpacman -Qu", "cmd\tpgrep -x makepkg"]
    );
    assert_eq!(
        (building.code, &building.calls[..]),
        (
            Some(14),
            &ran[..2].iter().map(|c| c.to_string()).collect::<Vec<_>>()[..]
        )
    );
    sandbox.stand_in("pgrep", "exit 3");
    let unknown = sandbox.op("packages change aur:b", &paru);
    assert_eq!((unknown.code, &*unknown.out), (Some(1), ""));
    assert_eq!(
        unknown.events,
        ["cmd\tpacman -Qu", "cmd\tpgrep -x makepkg", "fail\t3"]
    );
    assert_eq!(unknown.calls, ["pacman -Qu", "pgrep -x makepkg"]);
    assert_eq!(unknown.events[2..], ["fail\t3"]);

    sandbox.stand_in("pgrep", "exit 1");
    up_to_date(&sandbox, "echo 'linux 6.1 -> 6.2'");
    for change in ["repo:a remove:c", "aur:b"] {
        let behind = sandbox.op(&format!("packages change {change}"), &paru);
        assert_eq!(behind.out, "");
        assert_eq!(behind.events, ["cmd\tpacman -Qu"]);
        assert_eq!(
            (behind.code, &behind.calls[..]),
            (Some(13), &[ran[0].to_string()][..])
        );
    }
    let removed = sandbox.op("packages change remove:c", &[]);
    assert_eq!(removed.out, "");
    assert_eq!(removed.events, NONE);
    assert_eq!(removed.calls, ["pacman -Qq", "sudo pacman -Rns -- c"]);
    assert_eq!(removed.code, Some(0));

    // What fails ends the change before anything is removed.
    up_to_date(&sandbox, "exit 1");
    sandbox.stand_in("paru", "exit 5");
    let unbuilt = sandbox.op("packages change repo:a aur:b remove:c", &paru);
    assert_eq!(
        unbuilt.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "sudo pacman -S --needed -- a",
            "paru --skipreview -S -- aur/b"
        ]
    );
    assert_eq!(unbuilt.out, "");
    assert_eq!(
        unbuilt.events,
        [
            "cmd\tpacman -Qu",
            "cmd\tpgrep -x makepkg",
            "cmd\tsudo pacman -S --needed -- a",
            "cmd\tparu --skipreview -S -- aur/b",
            "fail\t5"
        ]
    );
    assert_eq!(unbuilt.code, Some(1));
    assert_eq!(unbuilt.events[4..], ["fail\t5"]);
    assert_eq!(unbuilt.calls.len(), 4, "{:?}", unbuilt.calls);
    sandbox.stand_in("sudo", "exit 6");
    let refused = sandbox.op("packages change repo:a aur:b remove:c", &paru);
    assert_eq!((refused.code, &*refused.out), (Some(1), ""));
    assert_eq!(
        refused.events,
        [
            "cmd\tpacman -Qu",
            "cmd\tpgrep -x makepkg",
            "cmd\tsudo pacman -S --needed -- a",
            "fail\t6"
        ]
    );
    assert_eq!(
        refused.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "sudo pacman -S --needed -- a"
        ]
    );
    assert_eq!(refused.events[3..], ["fail\t6"]);
    sandbox.stand_in("pacman", "exit 7");
    let unlisted = sandbox.op("packages change remove:c", &[]);
    assert_eq!(unlisted.out, "");
    assert_eq!(unlisted.calls, ["pacman -Qq"]);
    assert_eq!(
        (unlisted.code, &unlisted.events[..]),
        (Some(1), &["fail\t7".to_string()][..])
    );
}

#[test]
fn a_downgrade_takes_only_files_of_the_cache_and_the_archive() {
    let sandbox = Sandbox::new("packages-downgrade");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pacman-conf", r"printf '%s\n' /old ' /cache/pkg/ '");
    let downgrade = |file: &str| {
        let outcome = sandbox.op_of("packages downgrade", &[file], TRACED);
        assert_eq!((&*outcome.out, sandbox.tree().len()), ("", 0), "{file}");
        outcome
    };
    let cached = "/cache/pkg/foo-1:1-1-any.pkg.tar.zst";
    let taken = downgrade(cached);
    assert_eq!(taken.code, Some(0));
    let installed = format!("sudo pacman -U -- {cached}");
    assert_eq!(taken.calls, ["pacman-conf CacheDir", &installed]);
    assert_eq!(
        taken.events,
        ["cmd\tpacman-conf CacheDir", &format!("cmd\t{installed}")]
    );
    let archived = "https://archive.archlinux.org/packages/f/foo/foo-1-1-any.pkg.tar.zst";
    let taken = downgrade(archived);
    assert_eq!(taken.code, Some(0));
    let fetched = format!("sudo pacman -U -- {archived}");
    assert_eq!(taken.calls, [&*fetched]);
    assert_eq!(taken.events, [format!("cmd\t{fetched}")]);
    let old = "sudo pacman -U -- /old/foo-1-1-any.pkg.tar.zst";
    let taken = downgrade("/old/foo-1-1-any.pkg.tar.zst");
    assert_eq!(taken.code, Some(0));
    assert_eq!(taken.calls, ["pacman-conf CacheDir", old]);
    assert_eq!(
        taken.events,
        ["cmd\tpacman-conf CacheDir", &format!("cmd\t{old}")]
    );

    for file in [
        "/tmp/foo-1-1-any.pkg.tar.zst",
        "foo-1-1-any.pkg.tar.zst",
        "/cache/pkg/new/foo-1-1-any.pkg.tar.zst",
        "/cache/pkg/../foo-1-1-any.pkg.tar.zst",
        "/cache/pkg//foo-1-1-any.pkg.tar.zst",
        "/cache/pkg",
        "/cache/foo-1-1-any.pkg.tar.zst",
        "/tmp/new\n/cache/pkg/foo-1-1-any.pkg.tar.zst",
        "/cache/pkg\n/foo-1-1-any.pkg.tar.zst",
        "http://archive.archlinux.org/packages/f/foo/foo-1-1-any.pkg.tar.zst",
        "https://archive.archlinux.org.example.org/packages/f/foo/foo-1-1-any.pkg.tar.zst",
        "https://archive.archlinux.org/package/foo-1-1-any.pkg.tar.zst",
        "",
    ] {
        let refused = downgrade(file);
        assert_eq!(refused.code, Some(1), "{file}");
        assert_eq!(
            refused.events,
            ["cmd\tpacman-conf CacheDir", "fail\t1"],
            "{file}"
        );
        assert_eq!(refused.calls, ["pacman-conf CacheDir"], "{file}");
    }

    // No cache named, none offered.
    sandbox.stand_in("pacman-conf", "exit 1");
    let unnamed = downgrade(cached);
    assert_eq!(unnamed.code, Some(1));
    assert_eq!(unnamed.calls, ["pacman-conf CacheDir"]);
    assert_eq!(unnamed.events, ["cmd\tpacman-conf CacheDir", "fail\t1"]);
    let taken = downgrade(archived);
    assert_eq!(
        (taken.code, &taken.calls[..]),
        (Some(0), &[fetched.clone()][..])
    );
    assert_eq!(taken.events, [format!("cmd\t{fetched}")]);
    sandbox.stand_in("sudo", "exit 6");
    let failed = downgrade(archived);
    assert_eq!(
        (failed.code, &failed.calls[..]),
        (Some(1), &[fetched.clone()][..])
    );
    assert_eq!(failed.events, [&*format!("cmd\t{fetched}"), "fail\t6"]);
}

/// A helper that notes what it finds laid out for its builds.
const LAID_OUT: &str = r#"{
    echo "pins ${SM_PINS-none}"
    [ -n "${SM_PINS:-}" ] || exit 0
    cd "$SM_PINS" || exit 1
    while IFS= read -r file; do
        if [ -d "$file" ]; then echo "$file/"; else echo "$file $(/usr/bin/cat "$file")"; fi
    done < <(/usr/bin/find . -mindepth 1 | LC_ALL=C /usr/bin/sort)
    /usr/bin/stat -c 'mode %a' */PKGBUILD
    if [ -x ../makepkg ]; then echo "makepkg beside"; fi
} >>"${0%/bin/*}/calls" 2>&1"#;

#[test]
fn what_was_reviewed_is_laid_out_for_the_helper() {
    let sandbox = Sandbox::new("packages-pins");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    up_to_date(&sandbox, "exit 1");
    for helper in ["paru", "yay", "pikaur"] {
        sandbox.stand_in(helper, LAID_OUT);
    }
    let edited = sandbox.file("edited", "mine");
    std::fs::set_permissions(&edited, std::fs::Permissions::from_mode(0o600)).unwrap();
    let edited = edited.display().to_string();
    let reviewed = [
        "--pin", "foo", "c0ffee", &edited, "--pin", "bar", "1234", &edited, "--pin", "foo", "beef",
        "",
    ];
    let install = |packages: &[&str], env: &[(&str, &str)]| {
        let args = [&reviewed[..], packages].concat();
        let outcome = sandbox.op_of("packages install", &args, env);
        assert_eq!((&*outcome.out, sandbox.tree().len()), ("", 0));
        outcome
    };
    let checked = ["pacman -Qu", "pgrep -x makepkg"];
    let paru = [("aur", "paru"), TRACED[0]];
    let built = install(&["aur", "foo", "bar"], &paru);
    assert_eq!(built.code, Some(0), "{}", built.err);
    let work = format!("{dir}/tmp/tmp.*");
    let sync = format!(
        "paru --skipreview --makepkg {work}/makepkg --redownload=all -S -- aur/foo aur/bar"
    );
    assert_eq!(
        built.calls[2..],
        [
            &*sync,
            &format!("pins {work}/pins"),
            "./bar/",
            "./bar/PKGBUILD mine",
            "./bar/commit 1234",
            "./foo/",
            "./foo/commit beef",
            "mode 644",
            "makepkg beside",
        ]
    );
    assert_eq!(built.calls[..2], checked);
    assert_eq!(built.events[2..], [format!("cmd\t{sync}")]);
    assert_eq!(
        built.events[..2],
        checked.map(|call| format!("cmd\t{call}"))
    );
    assert_eq!(sandbox.tree(), []);
    let yay = install(&["aur", "foo"], &[("aur", "yay")]);
    assert_eq!(
        yay.calls[2],
        format!(
            "yay --answerclean None --answerdiff None --answeredit None \
             --makepkg {work}/makepkg --redownloadall -S -- aur/foo"
        )
    );
    assert_eq!((yay.code, &yay.events[..]), (Some(0), &[][..]));
    assert_eq!(yay.calls[..2], checked);
    assert_eq!(yay.calls[3..], built.calls[3..]);
    // Every program started after it finds what was reviewed, a repository install too.
    sandbox.stand_in(
        "sudo",
        r#"echo "pins ${SM_PINS-none}" >>"${0%/bin/*}/calls""#,
    );
    let repo = install(&["repo", "a"], &[]);
    assert_eq!(
        repo.calls[1..],
        ["sudo pacman -S --needed -- a", &format!("pins {work}/pins")]
    );
    assert_eq!((repo.code, &repo.events[..]), (Some(0), &[][..]));
    assert_eq!(repo.calls[0], checked[0]);

    // A helper that came to a package nobody reviewed ends the operation, however it ended.
    for ended in ["exit 0", "exit 5"] {
        let unreviewed = format!(r#"/usr/bin/touch "$SM_PINS/.unreviewed"; {ended}"#);
        sandbox.stand_in("paru", &unreviewed);
        let refused = install(&["aur", "foo", "baz"], &paru);
        assert_eq!((refused.code, &*refused.out), (Some(15), ""), "{ended}");
        let beside = sync.replace("aur/bar", "aur/baz");
        assert_eq!(refused.calls, [checked[0], checked[1], &beside], "{ended}");
        let traced = refused.calls.iter().map(|call| format!("cmd\t{call}"));
        assert_eq!(refused.events, traced.collect::<Vec<_>>(), "{ended}");
        assert_eq!(sandbox.tree(), []);
    }
    let changed = [&reviewed[..], &["aur:foo", "remove:c"]].concat();
    let refused = sandbox.op_of("packages change", &changed, &paru);
    assert_eq!(
        refused.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            &*format!(
                "paru --skipreview --makepkg {dir}/tmp/tmp.*/makepkg --redownload=all -S -- aur/foo"
            )
        ]
    );
    assert_eq!(refused.out, "");
    assert_eq!(
        refused.events,
        [
            "cmd\tpacman -Qu",
            "cmd\tpgrep -x makepkg",
            &*format!(
                "cmd\tparu --skipreview --makepkg {dir}/tmp/tmp.*/makepkg --redownload=all -S -- aur/foo"
            )
        ]
    );
    assert_eq!(sandbox.tree(), []);
    assert_eq!(refused.code, Some(15));
    assert_eq!(refused.calls.len(), 3, "{:?}", refused.calls);

    // A helper that is neither builds nothing where a review came with it.
    let other = [("aur", "pikaur")];
    let args = [&reviewed[..], &["aur", "foo"]].concat();
    let unbuilt = sandbox.op_of("packages install", &args, &other);
    assert_eq!(unbuilt.out, "");
    assert_eq!(sandbox.tree(), []);
    assert_eq!(
        (unbuilt.code, &unbuilt.events[..]),
        (Some(1), &["fail\t1".to_string()][..])
    );
    assert_eq!(unbuilt.calls, ["pacman -Qu", "pgrep -x makepkg"]);
    let plain = sandbox.op("packages install aur foo", &other);
    assert_eq!((plain.code, &*plain.out), (Some(0), ""));
    assert_eq!(plain.events, NONE);
    assert_eq!(
        plain.calls,
        [
            "pacman -Qu",
            "pgrep -x makepkg",
            "pikaur -S -- aur/foo",
            "pins none"
        ]
    );
    assert_eq!(plain.calls[2..], ["pikaur -S -- aur/foo", "pins none"]);
}

#[test]
fn what_was_reviewed_is_laid_out_behind_the_password() {
    let sandbox = Sandbox::new("packages-pins-order");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in("paru", "exit 0");
    up_to_date(&sandbox, "exit 1");
    let env = [RUN, &[("password", "on"), ("aur", "paru")]].concat();
    let validated = [
        "systemd-inhibit --list",
        "sudo --stdin --prompt=[sudo] password (system-manager): ",
        " --validate",
    ];
    // A file that is not there ends the run before its first program.
    let missing = ["--pin", "foo", "c0ffee", "/nowhere/PKGBUILD", "aur", "foo"];
    let unlaid = sandbox.op_of("packages install", &missing, &env);
    assert_eq!(unlaid.out, "");
    assert_eq!(unlaid.code, Some(1));
    assert_eq!(unlaid.events, ["settled", "fail\t1"]);
    assert_eq!(unlaid.calls, validated);
    assert_eq!(sandbox.tree(), []);

    let lacking: [&[&str]; 4] = [
        &["--pin"],
        &["--pin", "foo"],
        &["--pin", "foo", "c0ffee"],
        &["--pin", "foo", "c0ffee", "", "--pin", "bar", "1234"],
    ];
    // A package without a name is none.
    let nameless = ["--pin", "", "c0ffee", "", "aur", "foo"];
    let refused = sandbox.op_of("packages install", &nameless, &env);
    assert_eq!(refused.out, "");
    assert_eq!(refused.events, NONE);
    assert_eq!(refused.calls, NONE);
    assert_eq!(
        (refused.code, refused.calls.len(), refused.events.len()),
        (Some(1), 0, 0),
        "{}",
        refused.err
    );
    assert_eq!(sandbox.tree(), []);
    for words in lacking {
        let refused = sandbox.op_of("packages install", words, &env);
        assert_eq!(refused.out, "");
        assert_eq!(refused.events, NONE);
        assert_eq!(refused.calls, NONE);
        assert_eq!(sandbox.tree(), []);
        assert_eq!(
            (refused.code, refused.calls.len(), refused.events.len()),
            (Some(2), 0, 0),
            "{words:?}"
        );
        assert_eq!(refused.err, "--pin needs a base, a commit and a file\n");
    }
    // An operation that is none is told first.
    let unknown = sandbox.op("packages nothing --pin foo", &env);
    assert_eq!(unknown.out, "");
    assert_eq!(unknown.events, NONE);
    assert_eq!(unknown.calls, NONE);
    assert_eq!(unknown.code, Some(2));
    assert!(unknown.err.contains("no operation"), "{}", unknown.err);

    let pinned = ["--pin", "foo", "c0ffee", "", "aur", "foo"];
    let built = sandbox.op_of("packages install", &pinned, &env);
    assert_eq!(
        built.events,
        [
            "settled",
            "cmd\tpacman -Qu",
            "cmd\tpgrep -x makepkg",
            &*format!(
                "cmd\tparu --skipreview --makepkg {dir}/tmp/tmp.*/makepkg --redownload=all -S -- aur/foo"
            )
        ]
    );
    assert_eq!(built.out, "");
    assert_eq!(
        built.calls,
        [
            "systemd-inhibit --list",
            "sudo --stdin --prompt=[sudo] password (system-manager): ",
            " --validate",
            "pacman -Qu",
            "pgrep -x makepkg",
            &*format!(
                "paru --skipreview --makepkg {dir}/tmp/tmp.*/makepkg --redownload=all -S -- aur/foo"
            )
        ]
    );
    assert_eq!(sandbox.tree(), []);
    assert_eq!(built.code, Some(0));
    assert_eq!(built.calls[..3], validated);
    assert_eq!(built.events[0], "settled");
    assert_eq!(built.events.len(), 4, "{:?}", built.events);
}

/// An AUR helper that builds each package in a folder of its name, a clone of it where the
/// sandbox has one, with the makepkg it is given: it asks for the archives, then builds.
const HELPER: &str = r#"makepkg=makepkg
while [ $# -gt 0 ] && [ "$1" != -- ]; do
    if [ "$1" = --makepkg ]; then makepkg="$2"; fi
    shift
done
shift
aur="${0%/bin/*}/aur"
for package; do
    package="${package#aur/}"
    /usr/bin/rm -rf "$aur/build/$package"
    if [ -d "$aur/$package.git" ]; then
        GIT_CONFIG_GLOBAL=/dev/null /usr/bin/git clone --quiet "$aur/$package.git" "$aur/build/$package" || exit
    else
        /usr/bin/mkdir -p "$aur/build/$package"
    fi
    cd "$aur/build/$package" || exit
    echo stale >"$package-1-1-any.pkg.tar.zst"
    "$makepkg" --packagelist || exit
    if [ ! -e "$package-1-1-any.pkg.tar.zst" ]; then echo "archive gone" >>"${0%/bin/*}/calls"; fi
    "$makepkg" --syncdeps || exit
done"#;

/// makepkg that names an archive or shows the PKGBUILD it would build, and notes how pacman
/// would be given the password.
const MAKEPKG: &str = r#"echo "auth ${PACMAN_AUTH-none}" >>"${0%/bin/*}/calls"
case "$1" in
    --packagelist) echo "$PWD/${PWD##*/}-1-1-any.pkg.tar.zst" ;;
    *) /usr/bin/cat PKGBUILD ;;
esac"#;

#[test]
fn a_helper_builds_through_the_program_from_the_commit_shown() {
    let mut sandbox = Sandbox::new("packages-build");
    let hostile = aur_package(
        &mut sandbox,
        r#"echo '# $Format:evil$' >PKGBUILD
        echo 'PKGBUILD export-subst' >.gitattributes
        commit
        echo unseen >PKGBUILD
        commit"#,
    );
    let dir = sandbox.dir.display().to_string();
    let shown = commit_of(&sandbox, "HEAD~");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in("paru", HELPER);
    sandbox.stand_in("makepkg", MAKEPKG);
    up_to_date(&sandbox, "exit 1");
    let mine = sandbox.file("mine", "mine\n").display().to_string();
    let env = with(&hostile, &[("aur", "paru"), ("password", "on")]);
    let install = |args: &[&str]| {
        let outcome = sandbox.op_of("packages install", args, &env);
        assert_eq!(outcome.events, ["settled"]);
        assert_eq!(sandbox.tree(), []);
        outcome
    };
    let started = [
        "sudo --stdin --prompt=[sudo] password (system-manager): ",
        " --validate",
        "pacman -Qu",
        "pgrep -x makepkg",
    ];
    let sync = |packages: &str| {
        format!(
            "paru --skipreview --makepkg {dir}/tmp/tmp.*/makepkg --redownload=all -S -- {packages}"
        )
    };
    let archive = |name: &str| format!("{dir}/aur/build/{name}/{name}-1-1-any.pkg.tar.zst\n");
    let listed = ["makepkg --packagelist", "auth sudo"];
    let made = ["makepkg --syncdeps", "auth sudo"];
    let checked_out = [
        format!("git reset --quiet --hard {shown}"),
        "git read-tree --empty".to_string(),
        "git hash-object -t tree /dev/null".to_string(),
        format!(
            "git --attr-source={EMPTY_TREE} -c core.attributesFile=/dev/null reset --quiet --hard"
        ),
    ];

    // Without a review the helper builds what it loaded, as this user's git settings wrote it.
    let latest = install(&["aur", "foo"]);
    assert_eq!(latest.code, Some(0), "{}", latest.err);
    assert_eq!(latest.out, format!("{}unseen\r\n", archive("foo")));
    assert_eq!(latest.calls[5..], [&listed[..], &made].concat());
    assert_eq!(latest.calls[..4], started);
    assert_eq!(latest.calls[4], "paru --skipreview -S -- aur/foo");

    let pinned = install(&["--pin", "foo", &shown, "", "aur", "foo"]);
    assert_eq!(pinned.code, Some(0), "{}", pinned.err);
    assert_eq!(pinned.out, format!("{}# $Format:evil$\n", archive("foo")));
    assert_eq!(pinned.calls[..4], started);
    assert_eq!(pinned.calls[4], sync("aur/foo"));
    assert_eq!(pinned.calls[5..9], checked_out);
    let rest = [&listed[..], &listed, &["archive gone"], &made].concat();
    assert_eq!(pinned.calls[9..], rest);
    assert_eq!(sandbox.tree(), []);

    // What only the edit needs is loaded, and what makepkg prints then is no part of the answer.
    let edited = install(&["--pin", "foo", &shown, &mine, "aur", "foo"]);
    assert_eq!(edited.code, Some(0), "{}", edited.err);
    assert_eq!(edited.out, format!("{}mine\n", archive("foo")));
    assert_eq!(
        edited.calls[9..11],
        [
            "makepkg --force --syncdeps --verifysource --noconfirm",
            "auth sudo"
        ]
    );
    assert_eq!(edited.calls[11..], rest);
    assert_eq!(edited.calls[..9], pinned.calls[..9]);
    assert!(edited.err.contains("mine\n"), "{}", edited.err);

    // A package beside the reviewed one is refused, and the operation says so.
    let beside = install(&["--pin", "foo", &shown, "", "aur", "foo", "bar"]);
    assert_eq!(beside.code, Some(15));
    assert_eq!(beside.out, format!("{}# $Format:evil$\n", archive("foo")));
    assert!(
        beside.err.ends_with("bar: not reviewed\n"),
        "{}",
        beside.err
    );
    assert_eq!(beside.calls[9..], rest);
    assert_eq!(beside.calls[..4], started);
    assert_eq!(beside.calls[4], sync("aur/foo aur/bar"));
    assert_eq!(beside.calls[5..9], checked_out);
    assert_eq!(sandbox.tree(), []);
}

/// makepkg as an AUR helper runs it where a review came with the build, in the folder the
/// sandbox runs its commands in: the program under that name, after `before` and from the
/// state `prepare` leaves.
fn as_makepkg(
    sandbox: &Sandbox,
    before: &[&str],
    args: &[&str],
    env: &[(&str, &str)],
    prepare: &dyn Fn(),
) -> Outcome {
    let link = sandbox.dir.join("link/makepkg");
    if !link.exists() {
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(PROGRAM, &link).unwrap();
    }
    let link = link.display().to_string();
    let makepkg = [&*link];
    let words = before.iter().chain(&makepkg).chain(args);
    let command: Vec<String> = words.map(|word| word.to_string()).collect();
    prepare();
    let outcome = sandbox.run(&command, env, "");
    assert_eq!(outcome.events, NONE, "makepkg {args:?}");
    outcome
}

/// The helper's copy has them as `.gitattributes` and this user's git settings say, and may be
/// of a commit before. makepkg refuses what it has built already, unless told to.
#[test]
fn a_build_takes_the_files_as_shown() {
    let mut sandbox = Sandbox::new("makepkg-shown");
    let hostile = aur_package(
        &mut sandbox,
        r#"echo 'true ¥; evil' >PKGBUILD
        echo old >foo.install
        commit
        echo 'PKGBUILD working-tree-encoding=SHIFT_JIS' >.gitattributes
        commit .gitattributes
        git rm --quiet foo.install
        commit .gitattributes"#,
    );
    let aur = sandbox.dir.join("aur");
    sandbox.cwd = Some(aur.join("foo"));
    let commit = commit_of(&sandbox, "HEAD");
    let reviewed = |edit: Option<&str>, ready: bool| {
        // The helper's copy of the commit before, which git takes for written.
        let copy = r#"rm -rf foo
            git clone --quiet foo.git foo
            git -C foo reset --quiet --hard HEAD~
            touch -d '1 hour ago' foo/PKGBUILD
            git -C foo update-index --refresh"#;
        let mut copied = Command::new("/usr/bin/bash");
        copied.args(["-ec", copy]).current_dir(&aur);
        copied.env("GIT_CONFIG_GLOBAL", "/dev/null");
        assert!(copied.status().unwrap().success());
        sandbox.restore(&[]);
        sandbox.file("tmp/pins/foo/commit", &commit);
        if let Some(edit) = edit {
            sandbox.file("tmp/pins/foo/PKGBUILD", edit);
        }
        if ready {
            sandbox.file("tmp/pins/foo/ready", "");
        }
    };
    reviewed(None, false);
    let copy = std::fs::read_to_string(aur.join("foo/PKGBUILD")).unwrap();
    assert_eq!(copy, "true \\; evil\n");

    let real = r#"if [ $# -eq 0 ]; then /usr/bin/cat PKGBUILD; /usr/bin/ls; else [[ $* == *--force* ]] || exit 9; fi
        [ "${GIT_CONFIG_GLOBAL##*/}" = gitconfig ]"#;
    sandbox.stand_in("makepkg", real);
    let pins = sandbox.path("tmp/pins");
    let env = with(&hostile, &[("SM_PINS", &pins)]);
    let checked_out = [
        format!("git reset --quiet --hard {commit}"),
        "git read-tree --empty".to_string(),
        "git hash-object -t tree /dev/null".to_string(),
        format!(
            "git --attr-source={EMPTY_TREE} -c core.attributesFile=/dev/null reset --quiet --hard"
        ),
    ];
    let pin = |files: &[(&str, &str)]| -> Vec<(String, String)> {
        let file = |(name, held): &(&str, &str)| (format!("tmp/pins/foo/{name}"), held.to_string());
        files.iter().map(file).collect()
    };

    let shown = as_makepkg(&sandbox, &[], &[], &env, &|| reviewed(None, false));
    assert_eq!(
        (shown.code, &*shown.out),
        (Some(0), "true ¥; evil\nPKGBUILD\n")
    );
    assert_eq!(shown.calls[..4], checked_out);
    assert_eq!(shown.calls[4..], ["makepkg "]);
    assert_eq!(sandbox.tree(), pin(&[("commit", &commit), ("ready", "")]));

    let edited = as_makepkg(&sandbox, &[], &[], &env, &|| {
        reviewed(Some("mine\n"), false)
    });
    assert_eq!((edited.code, &*edited.out), (Some(0), "mine\nPKGBUILD\n"));
    assert_eq!(edited.calls[..4], checked_out);
    assert_eq!(
        edited.calls[4..],
        [
            "makepkg --force --syncdeps --verifysource --noconfirm",
            "makepkg "
        ]
    );
    assert_eq!(
        sandbox.tree(),
        pin(&[("PKGBUILD", "mine\n"), ("commit", &commit), ("ready", "")])
    );

    // Only before its first run on a package.
    let again = as_makepkg(&sandbox, &[], &[], &env, &|| reviewed(Some("mine\n"), true));
    assert_eq!(
        (again.code, &*again.out),
        (Some(0), "true \\; evil\nPKGBUILD\nfoo.install\n")
    );
    assert_eq!(again.calls, ["makepkg "]);
    assert_eq!(
        sandbox.tree(),
        pin(&[("PKGBUILD", "mine\n"), ("commit", &commit), ("ready", "")])
    );

    // What only the edit needs could not be loaded: the package is not ready, and not built.
    let unloaded = format!("if [ $# -gt 0 ]; then exit 4; fi\n{real}");
    sandbox.stand_in("makepkg", &unloaded);
    let failed = as_makepkg(&sandbox, &[], &[], &env, &|| {
        reviewed(Some("mine\n"), false)
    });
    assert_eq!((failed.code, &*failed.out), (Some(4), ""));
    assert_eq!(failed.calls[..4], checked_out);
    assert_eq!(
        failed.calls[4..],
        ["makepkg --force --syncdeps --verifysource --noconfirm"]
    );
    assert_eq!(
        sandbox.tree(),
        pin(&[("PKGBUILD", "mine\n"), ("commit", &commit)])
    );

    // A copy that does not get to the commit shown is not built.
    sandbox.stand_in("makepkg", real);
    for (refused, calls) in [("reset", 1), ("read-tree", 2), ("--attr-source*", 4)] {
        let git = format!(r#"case "$1" in {refused}) exit 128 ;; esac; exec /usr/bin/git "$@""#);
        sandbox.stand_in("git", &git);
        let failed = as_makepkg(&sandbox, &[], &[], &env, &|| reviewed(None, false));
        assert_eq!((failed.code, &*failed.out), (Some(128), ""), "{refused}");
        assert_eq!(failed.calls, checked_out[..calls], "{refused}");
        assert_eq!(sandbox.tree(), pin(&[("commit", &commit)]), "{refused}");
    }
}

/// A helper installs the archive of a dependency unbuilt where one of this version lies there.
#[test]
fn a_build_leaves_no_archive_from_before() {
    let mut sandbox = Sandbox::new("makepkg-archive");
    sandbox.cwd = Some(sandbox.dir.join("home/foo"));
    let pins = sandbox.path("tmp/pins");
    let env = [("SM_PINS", &*pins)];
    let built = |listed: bool| {
        sandbox.restore(&[]);
        sandbox.file("home/foo/a b.pkg.tar", "\n");
        sandbox.file("home/foo/kept", "");
        sandbox.file("home/foo/folder/kept", "");
        sandbox.file("tmp/pins/foo/ready", "");
        if listed {
            sandbox.file("tmp/pins/foo/listed", "");
        }
    };
    let left = |names: &[&str]| -> Vec<(String, String)> {
        let file = |name: &&str| (name.to_string(), String::new());
        names.iter().map(file).collect()
    };
    let archive = ("home/foo/a b.pkg.tar".to_string(), "\n".to_string());
    let kept = ["home/foo/folder/kept", "home/foo/kept"];
    let (listed, ready) = ("tmp/pins/foo/listed", "tmp/pins/foo/ready");
    let named = r#"printf '%s\n' "$PWD/kept/within" "$PWD/a b.pkg.tar" '' "$PWD/none.pkg.tar""#;
    sandbox.stand_in("makepkg", named);
    let list = ["--packagelist", "--ignorearch"];
    let call = "makepkg --packagelist --ignorearch";
    let names = format!(
        "{0}/kept/within\n{0}/a b.pkg.tar\n\n{0}/none.pkg.tar\n",
        sandbox.path("home/foo")
    );

    let before = as_makepkg(&sandbox, &[], &list, &env, &|| built(false));
    assert_eq!(
        (before.code, &*before.out, &*before.err),
        (Some(0), &*names, "")
    );
    assert_eq!(before.calls, [call, call]);
    assert_eq!(sandbox.tree(), left(&[kept[0], kept[1], listed, ready]));
    let after = as_makepkg(&sandbox, &[], &list, &env, &|| built(true));
    assert_eq!((after.code, &*after.out), (Some(0), &*names));
    assert_eq!(after.calls, [call]);
    assert_eq!(sandbox.tree()[0], archive);
    assert_eq!(
        sandbox.tree()[1..],
        left(&[kept[0], kept[1], listed, ready])
    );
    let other = as_makepkg(&sandbox, &[], &["--ignorearch"], &env, &|| built(false));
    assert_eq!((other.code, &*other.out), (Some(0), &*names));
    assert_eq!(other.calls, ["makepkg --ignorearch"]);
    assert_eq!(sandbox.tree()[0], archive);
    assert_eq!(sandbox.tree()[1..], left(&[kept[0], kept[1], ready]));

    // What could not be removed, or not be listed, is asked again at the next run.
    sandbox.stand_in(
        "makepkg",
        r#"printf '%s\n' "$PWD/folder" "$PWD/a b.pkg.tar""#,
    );
    let stays = as_makepkg(&sandbox, &[], &list, &env, &|| built(false));
    assert_eq!((stays.code, &*stays.out), (Some(123), ""));
    assert_eq!(stays.calls, [call]);
    assert_eq!(sandbox.tree(), left(&[kept[0], kept[1], ready]));
    sandbox.stand_in("makepkg", r#"echo "$PWD/a b.pkg.tar"; exit 3"#);
    let unlisted = as_makepkg(&sandbox, &[], &list, &env, &|| built(false));
    assert_eq!((unlisted.code, &*unlisted.out), (Some(3), ""));
    assert_eq!(unlisted.calls, [call]);
    assert_eq!(sandbox.tree(), left(&[kept[0], kept[1], ready]));
    sandbox.stand_in("makepkg", r#"echo "$PWD/folder"; exit 3"#);
    let neither = as_makepkg(&sandbox, &[], &list, &env, &|| built(false));
    assert_eq!((neither.code, &*neither.out), (Some(123), ""));
    assert_eq!(neither.calls, [call]);
    assert_eq!(sandbox.tree()[0], archive);
    assert_eq!(sandbox.tree()[1..], left(&[kept[0], kept[1], ready]));
}

#[test]
fn a_build_of_a_package_nobody_reviewed_is_refused() {
    let mut sandbox = Sandbox::new("makepkg-refused");
    sandbox.cwd = Some(sandbox.dir.join("home/foo"));
    sandbox.stand_in("makepkg", "echo built");
    sandbox.stand_in("git", "exit 0");
    let pins = sandbox.path("tmp/pins");
    let env = [("SM_PINS", &*pins)];
    let reviewed = |base: &str| {
        sandbox.restore(&[]);
        sandbox.file(&format!("tmp/pins/{base}/ready"), "");
        // The helper builds `foo` in a folder of another name.
        std::fs::create_dir_all(sandbox.dir.join("home/real")).unwrap();
        std::os::unix::fs::symlink("real", sandbox.dir.join("home/foo")).unwrap();
    };
    let link = ("home/foo".to_string(), "-> real".to_string());
    let file = |name: &str| (name.to_string(), String::new());
    let build = ["--syncdeps"];

    let refused = as_makepkg(&sandbox, &[], &build, &env, &|| reviewed("bar"));
    assert_eq!(
        (refused.code, &*refused.out, &*refused.err),
        (Some(1), "", "real: not reviewed\n")
    );
    assert_eq!(refused.calls.len(), 0, "{:?}", refused.calls);
    assert_eq!(
        sandbox.tree(),
        [
            link.clone(),
            file("tmp/pins/.unreviewed"),
            file("tmp/pins/bar/ready")
        ]
    );

    // The folder is named as the helper names it where it says so, else as the system does.
    let named = sandbox.path("home/foo");
    let logical = [("SM_PINS", &*pins), ("PWD", &*named)];
    let built = as_makepkg(&sandbox, &[], &build, &logical, &|| reviewed("foo"));
    assert_eq!((built.code, &*built.out), (Some(0), "built\n"));
    assert_eq!(built.calls, ["makepkg --syncdeps"]);
    assert_eq!(sandbox.tree(), [link.clone(), file("tmp/pins/foo/ready")]);
    for stale in ["PWD=/nowhere/foo", "PWD=foo", "PWD=../foo", "PWD="] {
        let stale = ["/usr/bin/env", stale];
        let refused = as_makepkg(&sandbox, &stale, &build, &env, &|| reviewed("foo"));
        assert_eq!(
            (refused.code, refused.calls.len()),
            (Some(1), 0),
            "{stale:?}"
        );
        assert_eq!(refused.out, "", "{stale:?}");
        assert_eq!(
            sandbox.tree(),
            [
                link.clone(),
                file("tmp/pins/.unreviewed"),
                file("tmp/pins/foo/ready")
            ],
            "{stale:?}"
        );
        let built = as_makepkg(&sandbox, &stale, &build, &env, &|| reviewed("real"));
        assert_eq!((built.code, &*built.out), (Some(0), "built\n"), "{stale:?}");
        assert_eq!(built.calls, ["makepkg --syncdeps"], "{stale:?}");
        assert_eq!(sandbox.tree(), [link.clone(), file("tmp/pins/real/ready")]);
    }

    // A commit that cannot be read is none to build from.
    let unread = || {
        reviewed("bar");
        std::fs::create_dir_all(sandbox.dir.join("tmp/pins/real")).unwrap();
    };
    sandbox.stand_in("git", r#"if [ "$1 $4" = "reset " ]; then exit 128; fi"#);
    let unknown = as_makepkg(&sandbox, &[], &build, &env, &unread);
    assert_eq!((unknown.code, &*unknown.out), (Some(128), ""));
    assert_eq!(unknown.calls, ["git reset --quiet --hard "]);
    assert_eq!(sandbox.tree(), [link.clone(), file("tmp/pins/bar/ready")]);

    // Called without a review, it builds nothing.
    let unset = as_makepkg(&sandbox, &[], &build, &[], &|| reviewed("real"));
    assert_eq!(
        (unset.code, &*unset.out, unset.calls.len()),
        (Some(1), "", 0)
    );
    assert_eq!(sandbox.tree(), [link.clone(), file("tmp/pins/real/ready")]);
    // Without the real makepkg there is nothing to hand over to.
    std::fs::remove_file(sandbox.dir.join("bin/makepkg")).unwrap();
    let missing = as_makepkg(&sandbox, &[], &build, &env, &|| reviewed("real"));
    assert_eq!((missing.code, &*missing.out), (Some(127), ""));
    assert_eq!(missing.calls, NONE);
    assert_eq!(sandbox.tree(), [link, file("tmp/pins/real/ready")]);
}

/// Whether a session of the kind is installed on this machine.
fn sessions(kind: &str) -> bool {
    let entries = std::fs::read_dir(format!("/usr/share/{kind}"));
    let mut names = entries.into_iter().flatten().flatten();
    names.any(|entry| entry.file_name().to_string_lossy().ends_with(".desktop"))
}

#[test]
fn the_optional_packages_are_asked_at_once_and_told_in_order() {
    let mut sandbox = Sandbox::new("features-probe");
    sandbox.input = true;
    sandbox.stand_in("timeout", r#"shift; "$@""#);
    // What a command says and reads is no part of the answer.
    let answers = r#"echo answer; echo noise >&2
        /usr/bin/readlink /proc/self/fd/0 >>"${0%/bin/*}/calls""#;
    for works in ["paru", "notify-send", "vim", "fwupdmgr"] {
        sandbox.stand_in(works, answers);
    }
    sandbox.stand_in("meld", "exit 9");
    sandbox.stand_in("yay", "exit 3");
    // The loader ends with 127 for a missing library.
    sandbox.stand_in("flatpak", "exit 127");
    let versions = r#"case "$3" in
        paru) echo 'paru-bin 2.0.1-1' ;;
        vim) echo 'neovim-symlinks 5-1' ;;
        libnotify) echo libnotify; echo unknown >&2 ;;
        *) echo "error: package '$3' was not found" >&2; exit 1 ;;
    esac"#;
    sandbox.stand_in("pacman", versions);
    sandbox.file(&format!("{EXTENSION}/metadata.json"), "{}");
    let all = "features probe paru yay reflector flatpak fwupd gnome-arch-update libnotify meld \
        kdiff3 vim @gnome @desktop @wayland";
    let probed = sandbox.op_at_once(all, TRACED);
    assert_eq!((probed.code, &*probed.err), (Some(0), ""));
    let desktop = sessions("wayland-sessions") || sessions("xsessions");
    let holding = [
        ("desktop", desktop),
        ("wayland", sessions("wayland-sessions")),
    ];
    let facts: Vec<&str> = holding
        .iter()
        .filter_map(|(fact, holds)| holds.then_some(*fact))
        .collect();
    let found = json!({
        "list": [
            ["paru", {"Ok": "2.0.1-1"}],
            ["yay", "Broken"],
            ["reflector", "Missing"],
            ["flatpak", "Broken"],
            ["fwupd", {"Ok": ""}],
            ["gnome-arch-update", {"Ok": ""}],
            ["libnotify", {"Ok": "libnotify"}],
            ["meld", {"Ok": ""}],
            ["kdiff3", "Missing"],
            ["vim", {"Ok": "5-1"}],
        ],
        "facts": facts,
    });
    assert_eq!(told(&probed.out), [found]);
    let asked = |command: &str| format!("timeout 10 {command}");
    let version = |package: &str| format!("pacman -Q -- {package}");
    let mut traced = vec![
        asked("paru --version"),
        asked("yay --version"),
        asked("flatpak --version"),
        asked("fwupdmgr --version"),
        asked("notify-send --version"),
        asked("vim --version"),
        version("paru"),
        version("fwupd"),
        version("gnome-arch-update"),
        version("libnotify"),
        version("meld"),
        version("vim"),
    ];
    let mut calls = traced.clone();
    for answered in ["paru", "fwupdmgr", "notify-send", "vim"] {
        calls.extend([format!("{answered} --version"), "/dev/null".to_string()]);
    }
    calls.extend(["yay --version", "flatpak --version"].map(str::to_string));
    calls.sort();
    assert_eq!(probed.calls, calls);
    traced.sort();
    assert_eq!(
        probed.events,
        traced
            .iter()
            .map(|call| format!("cmd\t{call}"))
            .collect::<Vec<_>>()
    );

    // A command that gives no answer in time, as `timeout` ends it then.
    sandbox.stand_in("timeout", "exit 124");
    sandbox.stand_in("gnome-shell", "exit 1");
    std::fs::remove_dir_all(sandbox.dir.join(EXTENSION)).unwrap();
    let silent = sandbox.op_at_once("features probe @gnome vim gnome-arch-update", &[]);
    assert_eq!(silent.code, Some(0));
    assert_eq!(silent.events, NONE);
    assert_eq!(silent.calls, ["timeout 10 vim --version"]);
    let extension = if packaged() {
        json!({"Ok": ""})
    } else {
        json!("Missing")
    };
    let found = json!({
        "list": [["vim", "Broken"], ["gnome-arch-update", extension]],
        "facts": ["gnome"],
    });
    assert_eq!(told(&silent.out), [found]);
    assert_eq!(silent.calls[0], "timeout 10 vim --version");

    let nothing = sandbox.op("features probe", &[]);
    assert_eq!(nothing.events, NONE);
    assert_eq!(nothing.calls, NONE);
    assert_eq!((nothing.code, nothing.calls.len()), (Some(0), 0));
    assert_eq!(told(&nothing.out), [json!({"list": [], "facts": []})]);
    // A name that is neither a package nor a fact is no missing one.
    for unknown in ["paru nothing", "@nothing vim", "@paru", "desktop"] {
        let refused = sandbox.op(&format!("features probe {unknown}"), &[]);
        assert_eq!(refused.calls, NONE);
        assert_eq!((refused.code, &*refused.out), (Some(1), ""), "{unknown}");
        assert_eq!(refused.events, ["fail\t1"], "{unknown}");
        assert_eq!(refused.calls.len(), 0, "{unknown}");
    }
}

#[test]
fn an_optional_package_starts_what_it_comes_with() {
    let sandbox = Sandbox::new("features-install");
    sandbox.stand_in("sudo", "exit 0");
    up_to_date(&sandbox, "echo 'linux 6.1 -> 6.2'");
    for package in ["flatpak", "paru", "reflector"] {
        let behind = sandbox.op(&format!("features install {package}"), &[]);
        assert_eq!(behind.events, NONE);
        assert_eq!((behind.code, &*behind.out), (Some(11), ""), "{package}");
        assert_eq!(behind.calls, ["pacman -Qu"], "{package}");
    }

    up_to_date(&sandbox, "exit 1");
    let installed = sandbox.op("features install flatpak", TRACED);
    assert_eq!((installed.code, &*installed.out), (Some(0), ""));
    let calls = ["pacman -Qu", "sudo pacman -S --needed -- flatpak"];
    assert_eq!(installed.calls, calls);
    assert_eq!(installed.events, calls.map(|call| format!("cmd\t{call}")));
    let started = sandbox.op("features install fwupd", TRACED);
    assert_eq!(started.out, "");
    let calls = [
        "pacman -Qu",
        "sudo pacman -S --needed -- fwupd",
        "sudo systemctl enable --now fwupd-refresh.timer",
    ];
    assert_eq!(
        (started.code, &started.calls[..]),
        (Some(0), &calls.map(str::to_string)[..])
    );
    assert_eq!(started.events, calls.map(|call| format!("cmd\t{call}")));

    sandbox.stand_in("sudo", r#"if [ "$1" = systemctl ]; then exit 5; fi"#);
    let unstarted = sandbox.op("features install fwupd", &[]);
    assert_eq!(unstarted.out, "");
    assert_eq!(
        unstarted.calls,
        [
            "pacman -Qu",
            "sudo pacman -S --needed -- fwupd",
            "sudo systemctl enable --now fwupd-refresh.timer"
        ]
    );
    assert_eq!(
        (unstarted.code, &unstarted.events[..]),
        (Some(1), &["fail\t5".to_string()][..])
    );
    sandbox.stand_in("sudo", "exit 6");
    let refused = sandbox.op("features install fwupd", &[]);
    assert_eq!(
        refused.calls,
        ["pacman -Qu", "sudo pacman -S --needed -- fwupd"]
    );
    assert_eq!((refused.code, &*refused.out), (Some(1), ""));
    assert_eq!(refused.events, ["fail\t6"]);
    assert_eq!(refused.calls.len(), 2, "{:?}", refused.calls);

    let unasked = sandbox.op("features install", &[]);
    assert_eq!(unasked.out, "");
    assert_eq!(unasked.calls, NONE);
    assert_eq!((unasked.code, unasked.calls.len()), (Some(1), 0));
    assert_eq!(unasked.events, ["fail\t1"]);
}

/// sudo that notes what it is given to append, and says something itself.
const APPENDS: &str = r#"if [ "$1" = tee ]; then
    /usr/bin/sed 's/^/> /' >>"${0%/bin/*}/calls"
    echo appended
fi"#;

/// The country zone.tab names for the time zone of this machine, where it is of one.
fn country() -> Option<String> {
    let zone = std::fs::read_link("/etc/localtime").ok()?;
    let zone = zone.to_str()?.split_once("zoneinfo/")?.1.to_string();
    let table = std::fs::read_to_string("/usr/share/zoneinfo/zone.tab").ok()?;
    let row = table
        .lines()
        .find(|row| row.split('\t').nth(2) == Some(&zone))?;
    Some(row.split('\t').next()?.to_string())
}

#[test]
fn reflector_ranks_by_speed_unless_its_configuration_changed() {
    let sandbox = Sandbox::new("features-reflector");
    let conf = "/etc/xdg/reflector/reflector.conf";
    sandbox.stand_in("sudo", APPENDS);
    let checked = |report: &str| {
        let answers = r#"case "$1" in
            -Qu) exit 1 ;;
            -Qkk) REPORT ;;
        esac"#;
        sandbox.stand_in("pacman", &answers.replace("REPORT", report));
    };
    let lists = |code: &str, ended: &str| {
        let list = format!(
            "echo 'Country       Code Count'; echo '------- ---- -----'
            echo 'Some Where      {code}    12'; echo unreachable >&2; {ended}"
        );
        sandbox.stand_in("reflector", &list);
    };
    let country = country();
    let code = country.as_deref().unwrap_or("XX");
    let install = "sudo pacman -S --needed -- reflector";
    let (check, append) = ("pacman -Qkk reflector", format!("sudo tee -a {conf}"));
    let timer = "sudo systemctl enable --now reflector.timer";
    let lines = [
        "> ",
        "> # System Manager",
        "> --age 12",
        "> --latest 10",
        "> --sort rate",
    ];
    let ranked = |within: bool| -> Vec<String> {
        let asked = country.as_ref().map(|_| "reflector --list-countries");
        let within = country.as_ref().filter(|_| within);
        let within = within.map(|code| format!("> --country {code}"));
        let before = ["pacman -Qu", install, check].into_iter().chain(asked);
        let appended = lines.into_iter().chain(within.as_deref()).chain([timer]);
        let calls = before.chain([&*append]).chain(appended);
        calls.map(str::to_string).collect()
    };

    // As packaged, with what pacman says about other files, on either of its outputs.
    checked("echo 'reflector: 42 total files, 0 altered files'");
    lists(code, "exit 0");
    let appended = sandbox.op("features install reflector", TRACED);
    assert_eq!((appended.code, &*appended.out), (Some(0), ""));
    assert_eq!(appended.calls, ranked(true));
    let traced = appended.calls.iter().filter(|call| !call.starts_with("> "));
    assert_eq!(
        appended.events,
        traced
            .map(|call| format!("cmd\t{call}"))
            .collect::<Vec<_>>()
    );
    assert_eq!(appended.err, "");
    let other = format!(
        "echo 'warning: reflector: {conf} (Modification time mismatch)' >&2
        echo 'backup file: reflector: {conf} (Permissions mismatch)'
        echo 'backup file: reflector: /etc/other.conf (Size mismatch)'; exit 1"
    );
    checked(&other);
    let again = sandbox.op("features install reflector", &[]);
    assert_eq!((again.code, &*again.out), (Some(0), ""));
    assert_eq!(again.events, NONE);
    assert_eq!(again.calls, ranked(true));

    // A country reflector does not list, or cannot list, is none to rank within.
    lists("ZZ", "exit 0");
    let unlisted = sandbox.op("features install reflector", &[]);
    assert_eq!((unlisted.code, &*unlisted.out), (Some(0), ""));
    assert_eq!(unlisted.events, NONE);
    assert_eq!(unlisted.calls, ranked(false));
    lists(code, "exit 3");
    let unknown = sandbox.op("features install reflector", &[]);
    assert_eq!((unknown.code, &*unknown.out), (Some(0), ""));
    assert_eq!(unknown.events, NONE);
    assert_eq!(unknown.calls, ranked(false));

    // One the person changed stays.
    for changed in ["Size", "SHA256 checksum", "MD5 checksum"] {
        let report =
            format!("echo 'backup file: reflector: {conf} ({changed} mismatch)' >&2; exit 1");
        checked(&report);
        let kept = sandbox.op("features install reflector", TRACED);
        assert_eq!(
            kept.events,
            [
                "cmd\tpacman -Qu",
                "cmd\tsudo pacman -S --needed -- reflector",
                "cmd\tpacman -Qkk reflector",
                "cmd\tsudo systemctl enable --now reflector.timer"
            ]
        );
        assert_eq!(
            (kept.code, &*kept.out),
            (Some(0), &*format!("kept\t{conf}\n")),
            "{changed}"
        );
        assert_eq!(
            kept.calls,
            ["pacman -Qu", install, check, timer],
            "{changed}"
        );
    }

    checked("echo 'error: package reflector was not found' >&2; exit 2");
    let unchecked = sandbox.op("features install reflector", &[]);
    assert_eq!((unchecked.code, &*unchecked.out), (Some(1), ""));
    assert_eq!(unchecked.events, ["fail\t2"]);
    assert_eq!(unchecked.calls, ["pacman -Qu", install, check]);

    checked("true");
    sandbox.stand_in("sudo", r#"if [ "$1" = tee ]; then exit 4; fi"#);
    let unwritten = sandbox.op("features install reflector", &[]);
    assert_eq!((unwritten.code, &*unwritten.out), (Some(1), ""));
    let written = ranked(false);
    let until = written.iter().position(|call| *call == append).unwrap();
    assert_eq!(unwritten.calls, written[..=until]);
    assert_eq!(unwritten.events, ["fail\t4"]);
    assert_eq!(unwritten.calls.last().unwrap(), &append);
}

/// How git is called for the files of the helper `paru`, as stored at a commit.
fn helper_cloned(work: &str, commit: &str) -> String {
    let head = cloned(work, EMPTY_TREE).replace("foo", "paru");
    head.replace("--revision HEAD", &format!("--revision {commit}"))
}

/// makepkg that notes where it runs and what it finds, then shows the PKGBUILD it would build.
const BUILDS: &str = r#"echo "in ${PWD##*/}, auth ${PACMAN_AUTH-none}, pins ${SM_PINS-none}" >>"${0%/bin/*}/calls"
/usr/bin/cat PKGBUILD"#;

#[test]
fn a_helper_is_built_from_the_commit_shown() {
    let mut sandbox = Sandbox::new("features-helper");
    let hostile = aur_package(
        &mut sandbox,
        r#"echo '# $Format:evil$' >PKGBUILD
        echo 'PKGBUILD export-subst' >.gitattributes
        commit
        echo unseen >PKGBUILD
        commit
        ln -s foo.git ../paru.git"#,
    );
    let dir = sandbox.dir.display().to_string();
    let work = format!("{dir}/tmp/tmp.*");
    let shown = commit_of(&sandbox, "HEAD~");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("makepkg", BUILDS);
    up_to_date(&sandbox, "exit 1");
    let mine = sandbox.file("mine", "mine").display().to_string();
    let env = with(&hostile, TRACED);
    let install = |args: &[&str]| sandbox.op_of("features install", args, &env);
    let calls = |commit: &str, pins: &str| {
        [
            "pacman -Qu".to_string(),
            "sudo pacman -S --needed base-devel".to_string(),
            format!("git -C {work} hash-object -t tree /dev/null"),
            helper_cloned(&work, commit),
            "makepkg --force --syncdeps --install --rmdeps --noconfirm".to_string(),
            format!("in paru, auth none, pins {pins}"),
        ]
    };

    let latest = install(&["paru"]);
    assert_eq!(
        (latest.code, &*latest.out),
        (Some(0), "unseen\n"),
        "{}",
        latest.err
    );
    assert_eq!(latest.calls, calls("HEAD", "none"));
    assert_eq!(
        latest.events,
        calls("HEAD", "none")[..5]
            .iter()
            .map(|call| format!("cmd\t{call}"))
            .collect::<Vec<_>>()
    );
    assert_eq!(sandbox.tree(), []);

    let pinned = install(&["--pin", "paru", &shown, "", "paru"]);
    assert_eq!(
        (pinned.code, &*pinned.out),
        (Some(0), "# $Format:evil$\n"),
        "{}",
        pinned.err
    );
    assert_eq!(pinned.calls, calls(&shown, &format!("{work}/pins")));
    let traced = |calls: &[String]| -> Vec<String> {
        calls.iter().map(|call| format!("cmd\t{call}")).collect()
    };
    assert_eq!(pinned.events, traced(&pinned.calls[..5]));
    assert_eq!(sandbox.tree(), []);

    let edited = install(&[
        "--pin", "foo", "c0ffee", "", "--pin", "paru", &shown, &mine, "paru",
    ]);
    assert_eq!(
        (edited.code, &*edited.out),
        (Some(0), "mine"),
        "{}",
        edited.err
    );
    assert_eq!(edited.calls, calls(&shown, &format!("{work}/pins")));
    assert_eq!(edited.events, pinned.events);
    assert_eq!(sandbox.tree(), []);

    // In verbose output makepkg asks, and what fails it fails the install.
    let asking = with(&hostile, &[("terminal", "on")]);
    let asked = sandbox.op("features install paru", &asking);
    assert_eq!((asked.code, &*asked.out), (Some(0), "unseen\n"));
    assert_eq!(asked.events, NONE);
    assert_eq!(
        asked.calls,
        [
            "pacman -Qu",
            "sudo pacman -S --needed base-devel",
            &*format!("git -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc642cb6eb9a060e54bf8d69288fbee4904 -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/paru.git {dir}/tmp/tmp.*/paru"
            ),
            "makepkg --force --syncdeps --install --rmdeps",
            "in paru, auth none, pins none"
        ]
    );
    assert_eq!(
        asked.calls[4],
        "makepkg --force --syncdeps --install --rmdeps"
    );
    sandbox.stand_in("makepkg", "exit 4");
    let unbuilt = install(&["paru"]);
    assert_eq!((unbuilt.code, &*unbuilt.out), (Some(1), ""));
    assert_eq!(unbuilt.events[5..], ["fail\t4"]);
    assert_eq!(unbuilt.events[..5], latest.events);
    assert_eq!(unbuilt.calls, latest.calls[..5]);
    assert_eq!(sandbox.tree(), []);

    // A helper the AUR does not have, and base-devel that does not come.
    let unknown = install(&["yay"]);
    assert_eq!((unknown.code, &*unknown.out), (Some(10), ""));
    assert!(unknown.err.contains("yay.git"), "{}", unknown.err);
    assert_eq!(unknown.calls[..3], latest.calls[..3]);
    assert_eq!(unknown.calls[3..], [latest.calls[3].replace("paru", "yay")]);
    assert_eq!(unknown.events, traced(&unknown.calls));
    assert_eq!(sandbox.tree(), []);
    sandbox.stand_in("sudo", "exit 6");
    let refused = install(&["paru"]);
    assert_eq!((refused.code, &*refused.out), (Some(1), ""));
    assert_eq!(refused.events[2..], ["fail\t6"]);
    assert_eq!(refused.events[..2], latest.events[..2]);
    assert_eq!(refused.calls, latest.calls[..2]);
    assert_eq!(sandbox.tree(), []);

    // A review of another package alone leaves the helper at its last commit.
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("makepkg", BUILDS);
    let other = ["--pin", "foo", "c0ffee", "", "paru"];
    let built = sandbox.op_of("features install", &other, &env);
    assert_eq!(built.events, latest.events);
    assert_eq!(
        built.calls[5],
        format!("in paru, auth none, pins {work}/pins")
    );
    assert_eq!(built.calls.len(), 6, "{:?}", built.calls);
    assert_eq!((built.code, &*built.out), (Some(0), "unseen\n"));
    assert_eq!(built.calls[..5], calls("HEAD", "")[..5]);
    assert_eq!(sandbox.tree(), []);
}

/// `install` of coreutils puts a file in the place of a link, and so does the program.
#[test]
fn an_edited_pkgbuild_takes_the_place_of_a_link() {
    let mut sandbox = Sandbox::new("features-link");
    let hostile = aur_package(
        &mut sandbox,
        r#"ln -s ../../../home/kept PKGBUILD
        commit
        ln -s foo.git ../paru.git"#,
    );
    let shown = commit_of(&sandbox, "HEAD");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("makepkg", BUILDS);
    up_to_date(&sandbox, "exit 1");
    let mine = sandbox.file("mine", "mine").display().to_string();
    let kept = [("home/kept".to_string(), "untouched".to_string())];
    let env = with(&hostile, &[]);
    let pinned = ["--pin", "paru", &shown, &mine, "paru"];
    sandbox.restore(&kept);
    let built = sandbox.op_of("features install", &pinned, &env);
    assert_eq!(built.events, NONE);
    assert_eq!(
        (built.code, &*built.out),
        (Some(0), "mine"),
        "{}",
        built.err
    );
    assert_eq!(sandbox.tree(), kept);
    let pins = "in paru, auth none, pins ";
    assert_eq!(built.calls.len(), 6, "{:?}", built.calls);
    assert_eq!(
        built.calls[..2],
        ["pacman -Qu", "sudo pacman -S --needed base-devel"]
    );
    assert!(
        built.calls[3].contains(&format!(" --revision {shown} ")),
        "{}",
        built.calls[3]
    );
    assert_eq!(
        built.calls[4],
        "makepkg --force --syncdeps --install --rmdeps --noconfirm"
    );
    assert!(built.calls[5].starts_with(pins) && built.calls[5].ends_with("/pins"));
    let edited = built.calls;
    // Without an edit the link is built as it came.
    let linked = ["--pin", "paru", &shown, "", "paru"];
    sandbox.restore(&kept);
    let built = sandbox.op_of("features install", &linked, &env);
    assert_eq!(built.events, NONE);
    assert_eq!((built.code, &*built.out), (Some(0), "untouched"));
    assert_eq!(built.calls, edited);
    assert_eq!(sandbox.tree(), kept);
}

/// `timeout` ends git, but not the program git leaves the request to.
#[test]
fn a_helper_that_does_not_come_is_not_built() {
    let mut sandbox = Sandbox::new("features-clone");
    sandbox.input = true;
    let dir = sandbox.dir.display().to_string();
    let work = format!("{dir}/tmp/tmp.*");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("makepkg", "exit 0");
    sandbox.stand_in("git", "echo 4b825dc");
    up_to_date(&sandbox, "exit 1");
    let unanswered = r#"/usr/bin/readlink /proc/self/fd/0 >>"${0%/bin/*}/calls"
        /usr/bin/sleep 9 &
        echo no answer; echo at all >&2; exit 124"#;
    sandbox.stand_in("timeout", unanswered);
    let started = std::time::Instant::now();
    let ended = sandbox.op_of("features install", &["paru"], TRACED);
    assert_eq!(
        ended.calls,
        [
            "pacman -Qu",
            "sudo pacman -S --needed base-devel",
            &*format!("git -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/paru.git {dir}/tmp/tmp.*/paru"
            ),
            "/dev/null"
        ]
    );
    assert!(started.elapsed().as_secs() < 5);
    assert_eq!(
        (ended.code, &*ended.out, &*ended.err),
        (Some(10), "", "no answer\nat all\n")
    );
    let calls = [
        "pacman -Qu".to_string(),
        "sudo pacman -S --needed base-devel".to_string(),
        format!("git -C {work} hash-object -t tree /dev/null"),
        cloned(&work, "4b825dc").replace("foo", "paru"),
    ];
    assert_eq!(ended.calls[..4], calls);
    assert_eq!(ended.calls[4..], ["/dev/null"]);
    assert_eq!(ended.events, calls.map(|call| format!("cmd\t{call}")));
    assert_eq!(sandbox.tree(), []);

    // A clone that left no folder.
    sandbox.stand_in("timeout", "exit 0");
    let absent = sandbox.op_of("features install", &["yay"], &[]);
    assert_eq!(
        absent.calls,
        [
            "pacman -Qu",
            "sudo pacman -S --needed base-devel",
            &*format!("git -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/yay.git {dir}/tmp/tmp.*/yay"
            )
        ]
    );
    assert_eq!(
        (absent.code, &*absent.out, &absent.events[..]),
        (Some(1), "", &["fail\t1".to_string()][..])
    );
    assert_eq!(absent.calls.len(), 4, "{:?}", absent.calls);
    assert_eq!(sandbox.tree(), []);
}

#[test]
fn a_build_goes_on_with_the_password_given() {
    let sandbox = Sandbox::new("features-password");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("git", "echo 4b825dc");
    sandbox.stand_in("timeout", r#"/usr/bin/mkdir "${!#}""#);
    sandbox.stand_in(
        "makepkg",
        r#"[[ $* == *--force* ]] && echo "${PACMAN_AUTH-none}""#,
    );
    up_to_date(&sandbox, "exit 1");
    let env = [RUN, &[("password", "on")]].concat();
    let built = sandbox.op_given("features install paru", &env, "secret\n");
    assert_eq!(
        built.events,
        [
            "settled",
            "cmd\tpacman -Qu",
            "cmd\tsudo pacman -S --needed base-devel",
            &*format!("cmd\tgit -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "cmd\ttimeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/paru.git {dir}/tmp/tmp.*/paru"
            ),
            "cmd\tmakepkg --force --syncdeps --install --rmdeps --noconfirm"
        ]
    );
    assert_eq!(
        built.calls,
        [
            "systemd-inhibit --list",
            "sudo --stdin --prompt=[sudo] password (system-manager): ",
            " --validate",
            "pacman -Qu",
            "sudo pacman -S --needed base-devel",
            &*format!("git -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/paru.git {dir}/tmp/tmp.*/paru"
            ),
            "makepkg --force --syncdeps --install --rmdeps --noconfirm"
        ]
    );
    assert_eq!((built.code, &*built.out), (Some(0), "sudo\n"));
    assert_eq!(built.events[0], "settled");
    let asked = sandbox.op("features install paru", RUN);
    assert_eq!(
        asked.events,
        [
            "cmd\tpacman -Qu",
            "cmd\tsudo pacman -S --needed base-devel",
            &*format!("cmd\tgit -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "cmd\ttimeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/paru.git {dir}/tmp/tmp.*/paru"
            ),
            "cmd\tmakepkg --force --syncdeps --install --rmdeps --noconfirm"
        ]
    );
    assert_eq!(
        asked.calls,
        [
            "systemd-inhibit --list",
            "pacman -Qu",
            "sudo pacman -S --needed base-devel",
            &*format!("git -C {dir}/tmp/tmp.* hash-object -t tree /dev/null"),
            &*format!(
                "timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 git --attr-source=4b825dc -c core.attributesFile=/dev/null -c advice.detachedHead=false clone --quiet --depth 1 --revision HEAD https://aur.archlinux.org/paru.git {dir}/tmp/tmp.*/paru"
            ),
            "makepkg --force --syncdeps --install --rmdeps --noconfirm"
        ]
    );
    assert_eq!((asked.code, &*asked.out), (Some(0), "none\n"));
}

#[test]
fn what_an_optional_package_started_goes_with_it() {
    let sandbox = Sandbox::new("features-remove");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("paru", "exit 0");
    let owners = r#"case "$1 $3" in
        "-Qqo "*/bin/paru) echo paru-bin ;;
        "-Qq vim") echo neovim-symlinks ;;
        *) echo "error: not found" >&2; exit 1 ;;
    esac"#;
    sandbox.stand_in("pacman", owners);
    let remove = |package: &str| {
        let outcome = sandbox.op(&format!("features remove {package}"), TRACED);
        assert_eq!(outcome.out, "", "{package}");
        outcome
    };
    let removed =
        |calls: &[&str]| -> Vec<String> { calls.iter().map(|call| call.to_string()).collect() };
    let traced = |calls: &[String]| -> Vec<String> {
        calls.iter().map(|call| format!("cmd\t{call}")).collect()
    };

    // The owner of the command, as a helper may be its -bin or -git package.
    let helper = remove("paru");
    let owner = format!("pacman -Qqo -- {dir}/bin/paru");
    assert_eq!((helper.code, &*helper.out), (Some(0), ""));
    assert_eq!(
        helper.calls,
        removed(&[&owner, "sudo pacman -Rns -- paru-bin"])
    );
    assert_eq!(helper.events, traced(&helper.calls));
    // A helper that is not there has no owner.
    let asked = "cmd\tpacman -Qqo -- ''";
    let absent = sandbox.op("features remove yay", TRACED);
    assert_eq!(absent.out, "");
    assert_eq!(
        (absent.code, &absent.events[..]),
        (Some(1), &[asked, "fail\t1"].map(str::to_string)[..])
    );
    assert_eq!(absent.calls, ["pacman -Qqo -- "]);

    for (package, timer) in [
        ("reflector", "reflector.timer"),
        ("fwupd", "fwupd-refresh.timer"),
    ] {
        let stopped = remove(package);
        let calls = [
            format!("sudo systemctl disable --now {timer}"),
            format!("sudo pacman -Rns -- {package}"),
        ];
        assert_eq!((stopped.code, &stopped.calls[..]), (Some(0), &calls[..]));
        assert_eq!(stopped.events, traced(&calls));
    }

    // The package pacman finds for the name.
    let provided = remove("vim");
    assert_eq!(
        provided.calls,
        ["pacman -Qq -- vim", "sudo pacman -Rns -- neovim-symlinks"]
    );
    assert_eq!(provided.code, Some(0));
    assert_eq!(provided.events, traced(&provided.calls));
    let unknown = remove("meld");
    assert_eq!(
        (unknown.code, &unknown.calls[..]),
        (Some(1), &["pacman -Qq -- meld".to_string()][..])
    );
    assert_eq!(unknown.events, ["cmd\tpacman -Qq -- meld", "fail\t1"]);

    sandbox.stand_in("sudo", r#"if [ "$1" = systemctl ]; then exit 5; fi"#);
    let running = remove("reflector");
    let disable = "sudo systemctl disable --now reflector.timer";
    assert_eq!(running.events, [&*format!("cmd\t{disable}"), "fail\t5"]);
    assert_eq!(
        (running.code, &running.calls[..]),
        (Some(1), &[disable.to_string()][..])
    );
    sandbox.stand_in("sudo", "exit 6");
    let failed = remove("vim");
    assert_eq!((failed.code, &failed.calls), (Some(1), &provided.calls));
    assert_eq!(failed.events[..2], provided.events);
    assert_eq!(failed.events[2..], ["fail\t6"]);
}

/// An AUR helper that syncs, answers and lists what is pending as told.
fn helper(sandbox: &Sandbox, name: &str, sync: &str, version: &str, pending: &str) {
    let answers = r#"case "$*" in
        --version) VERSION ;;
        -Qua) PENDING ;;
        *) SYNC ;;
    esac"#;
    let answers = answers.replace("VERSION", version).replace("SYNC", sync);
    sandbox.stand_in(name, &answers.replace("PENDING", pending));
}

/// Flatpak with apps installed and updates for them.
const FLATPAK: &str = r#"case "$1" in
    list) printf '%s\t%s\t%s\t%s\t%s\t%s\n' \
        com.x.App x86_64 stable abc123 'App One' 1.0 \
        com.y.Same x86_64 stable e1 'Same  Version' 2.0 \
        org.rt x86_64 23.08 c1 Runtime '' \
        org.rt x86_64 24.08 c2 Runtime '' ;;
    remote-ls) printf '%s\t%s\t%s\t%s\t%s\n' \
        com.x.App x86_64 stable def456 1.1 \
        com.y.Same x86_64 stable e2 2.0 \
        '' '' '' '' '' \
        org.rt x86_64 23.08 d1 '' \
        org.rt x86_64 24.08 d2 '' \
        com.z.New aarch64 beta f1 3.0 ;;
esac"#;

/// What a check for updates answers, from a line for each update, with its source, name, old
/// and new version and for Flatpak its title and branch between tabs, and a line `failed` with
/// the source for each that could not be asked.
fn checked(lines: &str) -> Vec<Value> {
    let source = |name: &str| match name {
        "repo" => "Repo",
        "aur" => "Aur",
        "flatpak" => "Flatpak",
        _ => panic!("{name}"),
    };
    let (mut updates, mut failed) = (Vec::new(), Vec::new());
    for line in lines.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let field = |at: usize| fields.get(at).copied().unwrap_or_default();
        match fields[..] {
            ["failed", from] => failed.push(source(from)),
            _ => updates.push(json!({
                "source": source(field(0)),
                "name": field(1),
                "old": field(2),
                "new": field(3),
                "title": field(4),
                "branch": field(5),
            })),
        }
    }
    vec![json!({"updates": updates, "failed": failed})]
}

/// The lock two checks at once share the copy of the databases by.
fn check_lock(sandbox: &Sandbox) -> PathBuf {
    let user = rustix::process::getuid().as_raw();
    sandbox.dir.join(format!("tmp/checkup-db-{user}.lock"))
}

#[test]
fn pending_updates_come_from_every_source_asked() {
    let sandbox = Sandbox::new("upgrade-list");
    let pending = "printf '%s\\n' 'linux 6.1 -> 6.2' ' foo  1:1-1\t->  2-1 more  words '";
    sandbox.stand_in("checkupdates", pending);
    let listed =
        "echo 'bar 1 -> 2'; echo 'baz 1 -> 2 [ignored]'; echo; echo ' qux  r1.a\t->\tr2 [new] '";
    helper(&sandbox, "paru", "exit 9", "exit 9", listed);
    sandbox.stand_in("flatpak", FLATPAK);
    let repo = "repo\tlinux\t6.1\t6.2\nrepo\tfoo\t1:1-1\t2-1 more  words\n";
    let aur = "aur\tbar\t1\t2\naur\tqux\tr1.a\tr2\n";
    let flatpak = "flatpak\tcom.x.App\t1.0\t1.1\tApp One\tstable\n\
        flatpak\tcom.y.Same\te1\te2\tSame  Version\tstable\n\
        flatpak\torg.rt//23.08\tc1\td1\tRuntime\t23.08\n\
        flatpak\torg.rt//24.08\tc2\td2\tRuntime\t24.08\n\
        flatpak\tcom.z.New\t\tf1\t\tbeta\n";
    let asked = [
        "flatpak list --columns=application,arch,branch,active,name,version",
        "flatpak remote-ls --updates --columns=application,arch,branch,commit,version",
    ];
    let all = [("aur", "paru"), ("flatpak", "on")];

    let alone = sandbox.op("upgrade list", &[]);
    assert_eq!(alone.events, NONE);
    assert_eq!((alone.code, &*alone.err), (Some(0), ""));
    assert_eq!(told(&alone.out), checked(repo));
    assert_eq!(alone.calls, ["checkupdates "]);
    assert!(check_lock(&sandbox).exists());
    let every = sandbox.op_at_once("upgrade list", &all);
    assert_eq!(every.events, NONE);
    assert_eq!(every.code, Some(0));
    assert_eq!(told(&every.out), checked(&format!("{repo}{aur}{flatpak}")));
    assert_eq!(
        every.calls,
        ["checkupdates ", asked[0], asked[1], "paru -Qua"]
    );
    let apps = sandbox.op_at_once("upgrade list", &all[1..]);
    assert_eq!(apps.code, Some(0));
    assert_eq!(apps.events, NONE);
    assert_eq!(
        apps.calls,
        [
            "checkupdates ",
            "flatpak list --columns=application,arch,branch,active,name,version",
            "flatpak remote-ls --updates --columns=application,arch,branch,commit,version"
        ]
    );
    assert_eq!(told(&apps.out), checked(&format!("{repo}{flatpak}")));

    // checkupdates ends with 2 when nothing is pending, and what it leaves empty is a line.
    sandbox.stand_in("checkupdates", "exit 2");
    let others = sandbox.op_at_once("upgrade list", &all);
    assert_eq!(others.events, NONE);
    assert_eq!(
        others.calls,
        [
            "checkupdates ",
            "flatpak list --columns=application,arch,branch,active,name,version",
            "flatpak remote-ls --updates --columns=application,arch,branch,commit,version",
            "paru -Qua"
        ]
    );
    assert_eq!(
        (others.code, told(&others.out)),
        (Some(0), checked(&format!("{aur}{flatpak}")))
    );
    sandbox.stand_in("checkupdates", "exit 0");
    let empty = sandbox.op("upgrade list", &[]);
    assert_eq!(empty.events, NONE);
    assert_eq!(empty.calls, ["checkupdates "]);
    assert_eq!(
        (empty.code, told(&empty.out)),
        (Some(0), checked("repo\t\t\t\n"))
    );

    // The AUR or Flatpak out of reach leaves the others.
    sandbox.stand_in("checkupdates", pending);
    helper(
        &sandbox,
        "paru",
        "exit 9",
        "exit 9",
        "echo 'error: offline' >&2; exit 1",
    );
    sandbox.stand_in("flatpak", r#"if [ "$1" = remote-ls ]; then exit 1; fi"#);
    let failed = sandbox.op_at_once("upgrade list", &all);
    assert_eq!(
        failed.calls,
        [
            "checkupdates ",
            "flatpak list --columns=application,arch,branch,active,name,version",
            "flatpak remote-ls --updates --columns=application,arch,branch,commit,version",
            "paru -Qua"
        ]
    );
    assert_eq!(failed.events, NONE);
    assert_eq!((failed.code, &*failed.err), (Some(0), "error: offline\n"));
    assert_eq!(
        told(&failed.out),
        checked(&format!("{repo}failed\taur\nfailed\tflatpak\n"))
    );
    assert_eq!(failed.calls.len(), 4, "{:?}", failed.calls);
    sandbox.stand_in("flatpak", "exit 1");
    let unlisted = sandbox.op_at_once("upgrade list", &all[1..]);
    assert_eq!(unlisted.code, Some(0));
    assert_eq!(unlisted.events, NONE);
    assert_eq!(
        told(&unlisted.out),
        checked(&format!("{repo}failed\tflatpak\n"))
    );
    assert_eq!(unlisted.calls, ["checkupdates ", asked[0]]);
    // What a helper says beside what it lists is no failure, and one that is not there is.
    helper(
        &sandbox,
        "paru",
        "exit 9",
        "exit 9",
        "echo warning >&2; echo 'bar 1 -> 2'",
    );
    let warned = sandbox.op_at_once("upgrade list", &all[..1]);
    assert_eq!(warned.code, Some(0));
    assert_eq!(warned.events, NONE);
    assert_eq!(warned.calls, ["checkupdates ", "paru -Qua"]);
    assert_eq!(
        told(&warned.out),
        checked(&format!("{repo}aur\tbar\t1\t2\n"))
    );
    let missing = sandbox.op_at_once("upgrade list", &[("aur", "nohelper")]);
    assert_eq!(missing.events, NONE);
    assert_eq!(missing.calls, ["checkupdates "]);
    assert_eq!(
        (missing.code, told(&missing.out)),
        (Some(0), checked(&format!("{repo}failed\taur\n")))
    );
    assert!(missing.err.contains("nohelper"), "{}", missing.err);

    // Mirrors out of reach fail the whole check, whatever else answered.
    helper(&sandbox, "paru", "exit 9", "exit 9", listed);
    sandbox.stand_in("flatpak", FLATPAK);
    sandbox.stand_in("checkupdates", "echo 'linux 6.1 -> 6.2'; exit 1");
    let unreachable = sandbox.op_at_once("upgrade list", &all);
    assert_eq!(
        unreachable.calls,
        [
            "checkupdates ",
            "flatpak list --columns=application,arch,branch,active,name,version",
            "flatpak remote-ls --updates --columns=application,arch,branch,commit,version",
            "paru -Qua"
        ]
    );
    assert_eq!(unreachable.events, NONE);
    assert_eq!((unreachable.code, &*unreachable.out), (Some(10), ""));
    assert_eq!(unreachable.calls.len(), 4, "{:?}", unreachable.calls);
    std::fs::remove_file(sandbox.dir.join("bin/checkupdates")).unwrap();
    let absent = sandbox.op("upgrade list", &[]);
    assert_eq!(absent.events, NONE);
    assert_eq!(absent.calls, NONE);
    assert_eq!((absent.code, &*absent.out), (Some(10), ""));
    assert_eq!(sandbox.tree().len(), 1, "{:?}", sandbox.tree());
}

/// Runs an operation while another holds `lock`, which is let go once the operation has waited.
fn while_held(sandbox: &Sandbox, lock: &Path, op: &str) -> Outcome {
    let held = std::fs::File::create(lock).unwrap();
    rustix::fs::flock(&held, rustix::fs::FlockOperation::LockExclusive).unwrap();
    std::thread::scope(|beside| {
        let waiting = beside.spawn(|| sandbox.op(op, &[]));
        std::thread::sleep(std::time::Duration::from_millis(800));
        assert!(!waiting.is_finished(), "{op}: went on with the lock held");
        assert_eq!(std::fs::read_to_string(sandbox.path("calls")).unwrap(), "");
        drop(held);
        waiting.join().unwrap()
    })
}

#[test]
fn a_check_waits_for_another_that_syncs_the_same_copy() {
    let sandbox = Sandbox::new("upgrade-list-lock");
    sandbox.stand_in("checkupdates", "echo 'linux 6.1 -> 6.2'");
    let lock = check_lock(&sandbox);
    let program = while_held(&sandbox, &lock, "upgrade list");
    assert_eq!(
        (program.code, told(&program.out)),
        (Some(0), checked("repo\tlinux\t6.1\t6.2\n"))
    );
    assert_eq!(program.calls, ["checkupdates "]);
}

#[test]
fn the_aur_is_asked_anew_before_an_update() {
    let sandbox = Sandbox::new("upgrade-aur");
    let paru = [("aur", "paru"), TRACED[0]];
    let asked = |pending: &str| {
        helper(&sandbox, "paru", "exit 9", "exit 9", pending);
        let outcome = sandbox.op_of("upgrade aur", &[], &paru);
        assert_eq!(outcome.code, Some(0), "{pending}");
        assert_eq!(outcome.calls, ["paru -Qua"], "{pending}");
        assert_eq!(outcome.events, ["cmd\tparu -Qua"], "{pending}");
        assert_eq!(sandbox.tree(), [], "{pending}");
        outcome
    };
    let listed = asked("echo 'foo 1-1 -> 2-1'; echo 'bar 1 -> 2 [ignored]'; echo 'baz 2 -> 3'");
    assert_eq!((listed.code, &*listed.err), (Some(0), ""));
    assert_eq!(
        told(&listed.out),
        checked("aur\tfoo\t1-1\t2-1\naur\tbaz\t2\t3\n")
    );
    assert_eq!(listed.calls, ["paru -Qua"]);
    assert_eq!(listed.events, ["cmd\tparu -Qua"]);
    assert_eq!(sandbox.tree(), []);

    // The helper ends with 1 both when nothing is pending and when it failed.
    let none = asked("exit 1");
    assert_eq!((none.code, &*none.err), (Some(0), ""));
    assert_eq!(told(&none.out), checked(""));
    let failed = asked("echo 'error: offline' >&2; exit 1");
    assert_eq!(
        (failed.code, told(&failed.out)),
        (Some(0), checked("failed\taur\n"))
    );
    assert_eq!(failed.err, "error: offline\n");
    let warned = asked("echo warning >&2; echo 'foo 1 -> 2'; exit 1");
    assert_eq!((warned.code, &*warned.err), (Some(0), ""));
    assert_eq!(told(&warned.out), checked("aur\tfoo\t1\t2\n"));
    let ignored = asked("echo 'bar 1 -> 2 [ignored]'");
    assert_eq!((ignored.code, told(&ignored.out)), (Some(0), checked("")));
    assert_eq!(sandbox.tree(), []);

    // No helper chosen, or one that is not there, cannot be asked.
    for helper in ["", "nohelper"] {
        let none = sandbox.op("upgrade aur", &[("aur", helper)]);
        assert_eq!(none.events, NONE);
        assert_eq!(none.calls, NONE);
        assert_eq!(
            (none.code, told(&none.out)),
            (Some(0), checked("failed\taur\n")),
            "{helper}"
        );
        assert_ne!(none.err, "", "{helper}");
    }
}

#[test]
fn the_news_come_from_the_feed() {
    let sandbox = Sandbox::new("upgrade-news");
    let feed = "<rss>\n<item/>\n<item><title> Moved </title><link>https://archlinux.org/news/moved/</link>\
        <description>&lt;p&gt;Read on.&lt;/p&gt;</description></item>\n</rss>\n\n";
    sandbox.stand_in("curl", &format!("printf '{}'", feed.replace('\n', "\\n")));
    let news = sandbox.op("upgrade news", TRACED);
    let item = |title: &str, link: &str, html: &str| json!({"title": title, "link": link, "date": "", "html": html});
    let moved = item(
        "Moved",
        "https://archlinux.org/news/moved/",
        "<p>Read on.</p>",
    );
    assert_eq!(
        (news.code, told(&news.out)),
        (Some(0), vec![json!([item("", "", ""), moved])])
    );
    let fetched = format!("{FETCH} https://archlinux.org/feeds/news/");
    assert_eq!(news.calls, [&*fetched]);
    assert_eq!(news.events, [format!("cmd\t{fetched}")]);
    sandbox.stand_in("curl", "echo partial; exit 22");
    let offline = sandbox.op("upgrade news", &[]);
    assert_eq!(offline.events, NONE);
    assert_eq!(
        offline.calls,
        [
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 https://archlinux.org/feeds/news/"
        ]
    );
    assert_eq!((offline.code, &*offline.out), (Some(14), ""));
    assert_eq!(offline.events.len(), 0, "{:?}", offline.events);
    // An answer that is no feed, as a captive portal gives, is none.
    sandbox.stand_in("curl", "echo '<html><p>Log in'");
    let portal = sandbox.op("upgrade news", &[]);
    assert_eq!((portal.code, &*portal.out), (Some(1), ""));
    assert_eq!(portal.events, ["fail\t1"]);
    assert!(portal.err.starts_with("news feed: "), "{}", portal.err);
}

#[test]
fn a_check_waits_while_an_update_runs() {
    let sandbox = Sandbox::new("upgrade-idle");
    let lock = sandbox.dir.join("runtime/system-manager-upgrade.lock");
    let free = sandbox.op("upgrade idle 5", TRACED);
    assert_eq!(free.events, NONE);
    assert_eq!(free.calls, NONE);
    assert_eq!((free.code, &*free.out), (Some(0), ""));
    assert_eq!((free.calls.len(), free.events.len()), (0, 0));
    assert!(lock.exists());

    // An update holds the lock with others or alone, and a check waits for it to end.
    for held in [
        rustix::fs::FlockOperation::LockShared,
        rustix::fs::FlockOperation::LockExclusive,
    ] {
        let update = std::fs::File::open(&lock).unwrap();
        rustix::fs::flock(&update, held).unwrap();
        for (wait, least) in [("0", 0), ("1", 1), ("0.2", 0)] {
            let started = std::time::Instant::now();
            let program = sandbox.op(&format!("upgrade idle {wait}"), &[]);
            assert_eq!(program.out, "");
            assert_eq!(program.events, NONE);
            assert_eq!(program.calls, NONE);
            assert_eq!(
                (program.code, program.events.len()),
                (Some(12), 0),
                "{wait}"
            );
            assert!(started.elapsed().as_secs() >= least, "{wait}");
            assert!(started.elapsed().as_secs() < least + 2, "{wait}");
        }
    }
    let program = while_held(&sandbox, &lock, "upgrade idle 30");
    assert_eq!(program.code, Some(0));

    // What is no time to wait fails, and without a folder of this user there is no update.
    let update = std::fs::File::open(&lock).unwrap();
    rustix::fs::flock(&update, rustix::fs::FlockOperation::LockExclusive).unwrap();
    for wait in ["soon", "-1"] {
        let unknown = sandbox.op_of("upgrade idle", &[wait], &[]);
        assert_eq!(unknown.out, "");
        assert_eq!(unknown.calls, NONE);
        assert_eq!(sandbox.tree(), []);
        assert_eq!(
            (unknown.code, &unknown.events[..]),
            (Some(1), &["fail\t1".to_string()][..]),
            "{wait}"
        );
    }
    // A folder of another user: the root of the system, and for root one given away.
    let foreign = if rustix::process::geteuid().is_root() {
        let given = sandbox.dir.join("foreign");
        std::fs::create_dir(&given).unwrap();
        std::os::unix::fs::chown(&given, Some(65534), None).unwrap();
        given.display().to_string()
    } else {
        "/".to_string()
    };
    for runtime in ["", "/nowhere", &foreign] {
        let none = sandbox.op("upgrade idle", &[("XDG_RUNTIME_DIR", runtime)]);
        assert_eq!(none.out, "");
        assert_eq!(none.events, NONE);
        assert_eq!(none.calls, NONE);
        assert_eq!((none.code, none.events.len()), (Some(0), 0), "{runtime}");
    }
}

/// A stand-in that notes whether an update of this user runs, by its lock.
const UPDATING: &str = r#"lock="$XDG_RUNTIME_DIR/system-manager-upgrade.lock"
if /usr/bin/flock --shared --nonblock "$lock" /usr/bin/true; then echo "no update runs" >>"${0%/bin/*}/calls"; fi"#;

#[test]
fn a_second_update_ends_before_pacman() {
    let sandbox = Sandbox::new("upgrade-second");
    sandbox.stand_in("sudo", UPDATING);
    let lock = std::fs::File::create(sandbox.dir.join("runtime/system-manager-upgrade.lock"));
    let lock = lock.unwrap();
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockShared).unwrap();
    let started = std::time::Instant::now();
    let program = sandbox.op("upgrade run --reviewed", RUN);
    assert_eq!(program.events, NONE);
    let waited = started.elapsed();
    assert_eq!((program.code, &*program.out), (Some(17), ""));
    assert_eq!(program.calls, ["systemd-inhibit --list"]);
    assert_eq!(program.events.len(), 0, "{:?}", program.events);
    assert!((3..6).contains(&waited.as_secs()), "{waited:?}");

    // The first holds the lock alone while it runs.
    drop(lock);
    let first = sandbox.op("upgrade run --reviewed", RUN);
    assert_eq!((first.code, &*first.out), (Some(0), ""));
    assert_eq!(first.calls, ["systemd-inhibit --list", "sudo pacman -Syu"]);
    assert_eq!(first.events, ["step\trepo", "cmd\tsudo pacman -Syu"]);
    // A query takes no lock, so a check is free to wait on the update alone.
    sandbox.stand_in("curl", &format!("{UPDATING}\necho '<rss/>'"));
    let query = sandbox.op("upgrade news", &[]);
    assert_eq!((query.code, told(&query.out)), (Some(0), vec![json!([])]));
    assert_eq!(query.events, NONE);
    assert_eq!(
        query.calls,
        [
            "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 https://archlinux.org/feeds/news/",
            "no update runs"
        ]
    );
    assert_eq!(query.calls[1..], ["no update runs"]);
}

/// A run of an update with the helper `paru` and Flatpak.
fn updating() -> Vec<(&'static str, &'static str)> {
    [RUN, &[("aur", "paru"), ("flatpak", "on")]].concat()
}

const REPO: &str = "sudo pacman -Syu";
const BUILDING: &str = "pgrep -x makepkg";
const APPS: &str = "flatpak update --assumeyes --noninteractive";

/// What an update notes on fd 3 for the programs it calls, each step before its first.
fn noted(calls: &[&str]) -> Vec<String> {
    let mut events = Vec::new();
    for call in calls {
        let step = match call.split(' ').next().unwrap() {
            "sudo" => Some("repo"),
            "flatpak" => Some("flatpak"),
            "paru" | "yay" if call.contains(" -S") => Some("aur"),
            _ => None,
        };
        events.extend(step.map(|step| format!("step\t{step}")));
        events.push(format!("cmd\t{call}"));
    }
    events
}

#[test]
fn an_update_goes_through_the_repositories_the_aur_and_flatpak() {
    let sandbox = Sandbox::new("upgrade-run");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in("flatpak", "exit 0");
    for name in ["paru", "yay"] {
        let pins = r#"echo "pins ${SM_PINS-none}" >>"${0%/bin/*}/calls""#;
        helper(&sandbox, name, pins, "exit 9", "exit 9");
    }
    let env = updating();
    let all = sandbox.op("upgrade run", &env);
    assert_eq!(
        all.calls,
        [
            "systemd-inhibit --list",
            "sudo pacman -Syu",
            "pgrep -x makepkg",
            "paru --skipreview -Sua",
            "pins none",
            "flatpak update --assumeyes --noninteractive"
        ]
    );
    assert_eq!((all.code, &*all.out), (Some(0), ""));
    let calls = [REPO, BUILDING, "paru --skipreview -Sua", APPS];
    assert_eq!(all.calls[1..4], calls[..3]);
    assert_eq!(all.calls[4..], ["pins none", APPS]);
    assert_eq!(all.events, noted(&calls));

    let yay = "yay --answerclean None --answerdiff None --answeredit None -Sua";
    let other = sandbox.op("upgrade run", &[RUN, &[("aur", "yay")]].concat());
    assert_eq!((other.code, &*other.out), (Some(0), ""));
    assert_eq!(
        other.calls,
        [
            "systemd-inhibit --list",
            "sudo pacman -Syu",
            "pgrep -x makepkg",
            "yay --answerclean None --answerdiff None --answeredit None -Sua",
            "pins none"
        ]
    );
    assert_eq!(other.calls[1..4], [REPO, BUILDING, yay]);
    assert_eq!(other.events, noted(&[REPO, BUILDING, yay]));
    let neither = sandbox.op("upgrade run", RUN);
    assert_eq!(neither.out, "");
    assert_eq!(
        neither.calls,
        ["systemd-inhibit --list", "sudo pacman -Syu"]
    );
    assert_eq!(
        (neither.code, &neither.calls[1..]),
        (Some(0), &[REPO.to_string()][..])
    );
    assert_eq!(neither.events, noted(&[REPO]));
    let apps = sandbox.op("upgrade run", &[RUN, &[("flatpak", "on")]].concat());
    assert_eq!((apps.code, &*apps.out), (Some(0), ""));
    assert_eq!(
        apps.calls,
        [
            "systemd-inhibit --list",
            "sudo pacman -Syu",
            "flatpak update --assumeyes --noninteractive"
        ]
    );
    assert_eq!(apps.events, noted(&[REPO, APPS]));

    // Named, the packages are built and no other, from the AUR also where a repository has the name.
    let named = sandbox.op("upgrade run foo core/bar", &env);
    assert_eq!(named.out, "");
    assert_eq!(
        named.calls,
        [
            "systemd-inhibit --list",
            "sudo pacman -Syu",
            "pgrep -x makepkg",
            "paru --skipreview -S -- aur/foo aur/core/bar",
            "pins none",
            "flatpak update --assumeyes --noninteractive"
        ]
    );
    let sync = "paru --skipreview -S -- aur/foo aur/core/bar";
    assert_eq!(named.code, Some(0));
    assert_eq!(named.events, noted(&[REPO, BUILDING, sync, APPS]));
    assert_eq!(named.calls[4], "pins none");

    // In verbose output the tools ask, the helper on the terminal of the run.
    let asking = [("holds", "Test"), ("terminal", "on"), env[2], env[3]];
    let asked = sandbox.op("upgrade run", &asking);
    assert_eq!((asked.code, &*asked.out), (Some(0), ""));
    assert_eq!(
        asked.calls,
        [
            "systemd-inhibit --list",
            "sudo pacman -Syu",
            "pgrep -x makepkg",
            "paru --skipreview -Sua",
            "pins none",
            "flatpak update"
        ]
    );
    assert_eq!(asked.calls[5], "flatpak update");
    assert_eq!(
        asked.events,
        [
            "step\trepo",
            "step\taur",
            "terminal\ton",
            "terminal\toff",
            "step\tflatpak"
        ]
    );

    // What the repositories or Flatpak fail at fails the update.
    sandbox.stand_in("flatpak", "exit 4");
    let apps = sandbox.op("upgrade run", &env);
    assert_eq!(apps.out, "");
    assert_eq!(
        apps.events,
        [
            "step\trepo",
            "cmd\tsudo pacman -Syu",
            "cmd\tpgrep -x makepkg",
            "step\taur",
            "cmd\tparu --skipreview -Sua",
            "step\tflatpak",
            "cmd\tflatpak update --assumeyes --noninteractive",
            "fail\t4"
        ]
    );
    assert_eq!(
        apps.calls,
        [
            "systemd-inhibit --list",
            "sudo pacman -Syu",
            "pgrep -x makepkg",
            "paru --skipreview -Sua",
            "pins none",
            "flatpak update --assumeyes --noninteractive"
        ]
    );
    assert_eq!(
        (apps.code, apps.events.last().unwrap().as_str()),
        (Some(1), "fail\t4")
    );
    sandbox.stand_in("sudo", "exit 6");
    let repo = sandbox.op("upgrade run", &env);
    assert_eq!(repo.calls, ["systemd-inhibit --list", "sudo pacman -Syu"]);
    assert_eq!(repo.out, "");
    assert_eq!(repo.code, Some(1));
    assert_eq!(
        repo.events,
        ["step\trepo", &format!("cmd\t{REPO}"), "fail\t6"]
    );
    assert_eq!(repo.calls.len(), 2, "{:?}", repo.calls);
}

#[test]
fn an_update_builds_nothing_beside_another_build() {
    let sandbox = Sandbox::new("upgrade-building");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("flatpak", "exit 0");
    helper(&sandbox, "paru", "exit 0", "exit 0", "exit 1");
    let env = updating();
    sandbox.stand_in("pgrep", "echo 4711");
    for update in [
        "upgrade run",
        "upgrade run foo",
        "upgrade run --reviewed",
        "upgrade run --reviewed foo",
    ] {
        let building = sandbox.op(update, &env);
        assert_eq!(
            building.calls,
            [
                "systemd-inhibit --list",
                "sudo pacman -Syu",
                "pgrep -x makepkg",
                "flatpak update --assumeyes --noninteractive"
            ]
        );
        assert_eq!((building.code, &*building.out), (Some(15), ""), "{update}");
        assert_eq!(building.events, noted(&[REPO, BUILDING, APPS]), "{update}");
    }
    // Without a helper nobody asks.
    let apps = sandbox.op("upgrade run", &[RUN, &[("flatpak", "on")]].concat());
    assert_eq!(apps.out, "");
    assert_eq!(
        apps.events,
        [
            "step\trepo",
            "cmd\tsudo pacman -Syu",
            "step\tflatpak",
            "cmd\tflatpak update --assumeyes --noninteractive"
        ]
    );
    assert_eq!(
        apps.calls,
        [
            "systemd-inhibit --list",
            "sudo pacman -Syu",
            "flatpak update --assumeyes --noninteractive"
        ]
    );
    assert_eq!(
        (apps.code, &apps.calls[1..]),
        (Some(0), &[REPO, APPS].map(str::to_string)[..])
    );
    sandbox.stand_in("flatpak", "exit 4");
    let failed = sandbox.op("upgrade run", &env);
    assert_eq!(failed.out, "");
    assert_eq!(
        failed.events,
        [
            "step\trepo",
            "cmd\tsudo pacman -Syu",
            "cmd\tpgrep -x makepkg",
            "step\tflatpak",
            "cmd\tflatpak update --assumeyes --noninteractive",
            "fail\t4"
        ]
    );
    assert_eq!(
        failed.calls,
        [
            "systemd-inhibit --list",
            "sudo pacman -Syu",
            "pgrep -x makepkg",
            "flatpak update --assumeyes --noninteractive"
        ]
    );
    assert_eq!(
        (failed.code, failed.events.last().unwrap().as_str()),
        (Some(1), "fail\t4")
    );
    sandbox.stand_in("pgrep", "exit 2");
    let unknown = sandbox.op("upgrade run", &env);
    assert_eq!(
        unknown.calls,
        [
            "systemd-inhibit --list",
            "sudo pacman -Syu",
            "pgrep -x makepkg"
        ]
    );
    assert_eq!(unknown.out, "");
    assert_eq!(
        unknown.events,
        [
            "step\trepo",
            "cmd\tsudo pacman -Syu",
            "cmd\tpgrep -x makepkg",
            "fail\t2"
        ]
    );
    assert_eq!(unknown.code, Some(1));
    assert_eq!(unknown.events[3..], ["fail\t2"]);
    assert_eq!(unknown.calls.len(), 3, "{:?}", unknown.calls);

    // A helper that ends with the code the update has for another build is none.
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in("flatpak", "exit 0");
    helper(&sandbox, "paru", "exit 15", "exit 0", "exit 1");
    let ended = sandbox.op("upgrade run", &env);
    assert_eq!(ended.out, "");
    assert_eq!(
        ended.calls,
        [
            "systemd-inhibit --list",
            "sudo pacman -Syu",
            "pgrep -x makepkg",
            "paru --skipreview -Sua",
            "flatpak update --assumeyes --noninteractive",
            "paru --version",
            "paru -Qua"
        ]
    );
    assert_eq!(ended.code, Some(0));
}

#[test]
fn a_failed_aur_update_ends_by_what_it_left() {
    let sandbox = Sandbox::new("upgrade-aur-failed");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in("flatpak", "exit 0");
    let env = updating();
    let sync = "paru --skipreview -Sua";
    let (version, pending) = ("paru --version", "paru -Qua");
    let update = |version: &str, pending: &str| {
        helper(&sandbox, "paru", "echo building; exit 5", version, pending);
        let outcome = sandbox.op("upgrade run", &env);
        assert_eq!(outcome.out, "building\n");
        outcome
    };
    let all = [
        "systemd-inhibit --list",
        REPO,
        BUILDING,
        sync,
        APPS,
        version,
        pending,
    ];
    // Flatpak is updated all the same, and nothing left to do is no failure.
    let done = update("echo v2", "exit 1");
    assert_eq!(
        (done.code, &*done.out, &*done.err),
        (Some(0), "building\n", "")
    );
    assert_eq!(
        done.events,
        noted(&[REPO, BUILDING, sync, APPS, version, pending])
    );
    assert_eq!(done.calls, all);
    let ignored = update("exit 0", "echo 'foo 1 -> 2 [ignored]'");
    assert_eq!(ignored.code, Some(0));
    assert_eq!(
        (&ignored.calls, &ignored.events),
        (&done.calls, &done.events)
    );

    let left = update("exit 0", "echo 'foo 1-1 -> 2-1'");
    assert_eq!((left.code, &*left.out), (Some(11), "building\n"));
    assert_eq!(
        left.events,
        noted(&[REPO, BUILDING, sync, APPS, version, pending])
    );
    assert_eq!(left.calls, all);
    let warned = update("exit 0", "echo warning >&2; echo 'foo 1-1 -> 2-1'; exit 1");
    assert_eq!(warned.code, Some(11));
    assert_eq!((&warned.calls, &warned.events), (&done.calls, &done.events));

    let offline = update("exit 0", "echo 'error: offline' >&2; exit 1");
    assert_eq!((offline.code, &*offline.out), (Some(13), "building\n"));
    assert_eq!(offline.err, "error: offline\n");
    assert_eq!(
        (&offline.calls, &offline.events),
        (&done.calls, &done.events)
    );

    // A helper that no longer starts is named as what failed.
    let broken = update(
        "echo 'error while loading shared libraries' >&2; exit 127",
        "exit 1",
    );
    assert_eq!((broken.code, &*broken.err), (Some(1), ""));
    let noted_failed = [
        noted(&[REPO, BUILDING, sync, APPS, version]),
        vec!["fail\t127".to_string()],
    ];
    assert_eq!(broken.events, noted_failed.concat());
    assert_eq!(broken.calls, all[..6]);

    // The same after the packages named, and Flatpak failing after it fails the update.
    helper(
        &sandbox,
        "paru",
        "exit 5",
        "exit 0",
        "echo 'foo 1-1 -> 2-1'",
    );
    let named = sandbox.op("upgrade run foo", &env);
    assert_eq!(named.out, "");
    assert_eq!(
        named.calls,
        [
            "systemd-inhibit --list",
            "sudo pacman -Syu",
            "pgrep -x makepkg",
            "paru --skipreview -S -- aur/foo",
            "flatpak update --assumeyes --noninteractive",
            "paru --version",
            "paru -Qua"
        ]
    );
    assert_eq!(named.code, Some(11));
    assert_eq!(
        named.events,
        noted(&[
            REPO,
            BUILDING,
            "paru --skipreview -S -- aur/foo",
            APPS,
            version,
            pending
        ])
    );
    sandbox.stand_in("flatpak", "exit 4");
    let failed = update("exit 0", "exit 1");
    assert_eq!(failed.code, Some(1));
    assert_eq!(failed.events[..7], noted(&[REPO, BUILDING, sync, APPS]));
    assert_eq!(failed.events[7..], ["fail\t4"]);
    assert_eq!(failed.calls, all[..5]);
}

#[test]
fn an_update_without_the_aur_tells_what_it_left_out() {
    let sandbox = Sandbox::new("upgrade-left-out");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in("flatpak", "exit 0");
    let env = updating();
    for (pending, code) in [
        ("exit 1", 0),
        ("echo offline >&2; exit 1", 13),
        ("echo 'foo 1-1 -> 2-1'", 18),
        ("echo 'foo 1-1 -> 2-1 [ignored]'", 0),
    ] {
        helper(&sandbox, "paru", "echo built", "exit 9", pending);
        let update = sandbox.op("upgrade run --reviewed", &env);
        assert_eq!(
            update.calls,
            [
                "systemd-inhibit --list",
                "sudo pacman -Syu",
                "pgrep -x makepkg",
                "flatpak update --assumeyes --noninteractive",
                "paru -Qua"
            ]
        );
        assert_eq!((update.code, &*update.out), (Some(code), ""), "{pending}");
        assert_eq!(
            update.events,
            noted(&[REPO, BUILDING, APPS, "paru -Qua"]),
            "{pending}"
        );
    }
    // Without a helper there is nothing to leave out.
    let none = sandbox.op("upgrade run --reviewed", RUN);
    assert_eq!(none.out, "");
    assert_eq!(none.events, ["step\trepo", "cmd\tsudo pacman -Syu"]);
    assert_eq!(none.calls, ["systemd-inhibit --list", "sudo pacman -Syu"]);
    assert_eq!(
        (none.code, &none.calls[1..]),
        (Some(0), &[REPO.to_string()][..])
    );
}

#[test]
fn an_update_builds_no_package_named_without_its_review() {
    let sandbox = Sandbox::new("upgrade-unseen");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("pgrep", "exit 1");
    sandbox.stand_in("git", "exit 0");
    sandbox.stand_in("paru", HELPER);
    sandbox.stand_in("pikaur", HELPER);
    let builds = r#"case "$1" in --packagelist) ;; *) echo "built ${PWD##*/}" ;; esac"#;
    sandbox.stand_in("makepkg", builds);
    let env = [RUN, &[("aur", "paru")]].concat();
    let update = |args: &[&str]| {
        let outcome = sandbox.op_of("upgrade run", args, &env);
        assert_eq!(sandbox.tree(), []);
        outcome
    };
    let sync = |packages: &str| {
        format!(
            "paru --skipreview --makepkg {dir}/tmp/tmp.*/makepkg --redownload=all -S -- {packages}"
        )
    };

    let unseen = update(&["--reviewed", "foo"]);
    assert_eq!((unseen.code, &*unseen.out), (Some(16), ""));
    assert!(
        unseen.err.ends_with("foo: not reviewed\n"),
        "{}",
        unseen.err
    );
    assert_eq!(unseen.calls[1..], [REPO, BUILDING, &sync("aur/foo")]);
    assert_eq!(unseen.calls[0], "systemd-inhibit --list");
    assert_eq!(unseen.events, noted(&[REPO, BUILDING, &sync("aur/foo")]));
    assert_eq!(sandbox.tree(), []);

    let seen = update(&["--pin", "foo", "c0ffee", "", "--reviewed", "foo"]);
    assert_eq!(
        (seen.code, &*seen.out),
        (Some(0), "built foo\n"),
        "{}",
        seen.err
    );
    assert_eq!(seen.calls[..4], unseen.calls);
    let built = [
        "git reset --quiet --hard c0ffee",
        "git read-tree --empty",
        "git hash-object -t tree /dev/null",
        "git --attr-source= -c core.attributesFile=/dev/null reset --quiet --hard",
        "makepkg --packagelist",
        "makepkg --packagelist",
        "makepkg --syncdeps",
    ];
    assert_eq!(seen.calls[4..], built);
    assert_eq!(seen.events, unseen.events);
    assert_eq!(sandbox.tree(), []);

    let beside = update(&["--pin", "foo", "c0ffee", "", "--reviewed", "foo", "bar"]);
    assert_eq!((beside.code, &*beside.out), (Some(16), "built foo\n"));
    assert!(
        beside.err.ends_with("bar: not reviewed\n"),
        "{}",
        beside.err
    );
    assert_eq!(beside.calls[3], sync("aur/foo aur/bar"));
    assert_eq!(beside.calls[..3], unseen.calls[..3]);
    assert_eq!(beside.calls[4..], built);
    assert_eq!(
        beside.events,
        noted(&[REPO, BUILDING, &sync("aur/foo aur/bar")])
    );
    assert_eq!(sandbox.tree(), []);

    // A helper that came to a package nobody reviewed ends the update so, however it ended.
    for ended in ["exit 0", "exit 5"] {
        let unreviewed = format!(r#"/usr/bin/touch "$SM_PINS/.unreviewed"; {ended}"#);
        sandbox.stand_in("paru", &unreviewed);
        let refused = update(&["--pin", "foo", "c0ffee", "", "--reviewed", "foo"]);
        assert_eq!((refused.code, &*refused.out), (Some(16), ""), "{ended}");
        assert_eq!(
            (&refused.calls, &refused.events),
            (&unseen.calls, &unseen.events)
        );
    }

    // A helper that is neither builds nothing where a review is asked for.
    let other = [RUN, &[("aur", "pikaur")]].concat();
    let program = sandbox.op("upgrade run --reviewed foo", &other);
    assert_eq!(program.out, "");
    assert_eq!(
        program.events,
        [
            "step\trepo",
            "cmd\tsudo pacman -Syu",
            "cmd\tpgrep -x makepkg",
            "step\taur",
            "fail\t1"
        ]
    );
    assert_eq!(
        program.calls,
        [
            "systemd-inhibit --list",
            "sudo pacman -Syu",
            "pgrep -x makepkg"
        ]
    );
    assert_eq!(
        (program.code, &program.calls[1..]),
        (Some(1), &[REPO, BUILDING].map(str::to_string)[..])
    );
    assert_eq!(program.events.last().unwrap(), "fail\t1");
}

#[test]
fn a_locked_account_is_told_only_after_a_refused_password() {
    let sandbox = Sandbox::new("upgrade-locked");
    sandbox.stand_in("sudo", "exit 1");
    sandbox.stand_in("id", "echo someone");
    let attempts = |made: &str| {
        let listed = format!(
            r#"at() {{ /usr/bin/date --date="$1" "+%F %T  TTY  /dev/pts/0  $2"; }}
            echo "someone:"; echo "When  Type  Source  Valid"
            {made}"#
        );
        sandbox.stand_in("faillock", &listed);
    };
    let given = [RUN, &[("password", "on")]].concat();
    let refused = ["refused", "step\trepo", "cmd\tsudo pacman -Syu", "fail\t1"];

    // Fifty attempts that count lock the account, unless pam_faillock is set never to.
    attempts("for _ in {1..50}; do at now V; done");
    let locked = sandbox.op_given("upgrade run", &given, "wrong\n");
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
    assert_eq!((locked.code, &*locked.out), (Some(1), ""));
    assert_eq!(locked.events, ["settled", "refused"]);
    assert_eq!(locked.calls.last().unwrap(), "faillock --user someone");
    // Not asked for the password, the update gets to pacman, which asks itself.
    let unasked = sandbox.op("upgrade run", RUN);
    assert_eq!((unasked.code, &*unasked.out), (Some(1), ""));
    assert_eq!(
        unasked.calls,
        ["systemd-inhibit --list", "sudo pacman -Syu"]
    );
    assert_eq!(unasked.events, refused[1..]);

    // Attempts that no longer count, fewer than lock it, a lock that ran out a year ago, and
    // without pam_faillock.
    for made in [
        "for _ in {1..50}; do at now I; done",
        "at now V",
        "for _ in {1..50}; do at '1 year ago' V; done",
        "exit 1",
    ] {
        attempts(made);
        let open = sandbox.op_given("upgrade run", &given, "wrong\n");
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
                "sudo pacman -Syu"
            ]
        );
        assert_eq!(
            (open.code, &open.events[..]),
            (Some(1), &refused.map(str::to_string)[..]),
            "{made}"
        );
    }
}
