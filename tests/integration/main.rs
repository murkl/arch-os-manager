//! The program from outside, out of reach of the system: every program that would change it is a
//! stand-in that notes how it was called.

mod aur;
mod cleanup;
mod cli;
mod connector;
mod desktop;
mod exec;
mod features;
mod firmware;
mod mirrors;
mod packages;
mod pacnew;
mod repair;
mod services;
mod system;
mod upgrade;

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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
    // Most tests build without a review, as a setting allows.
    let mut given = serde_json::Map::from_iter([("unreviewed".to_string(), true.into())]);
    for (name, value) in env.iter().filter(|(name, _)| given_by_the_interface(name)) {
        let on = Value::from(*value == "on");
        match *name {
            "terminal" => {
                given.insert("shown".into(), true.into());
                given.insert("verbose".into(), on);
            }
            "flatpak" | "password" | "unreviewed" => drop(given.insert(name.to_string(), on)),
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
        "Password" if held["rejected"] == true => "password\tagain".into(),
        "Password" => "password".into(),
        "Failed" => format!("fail\t{}", held["code"]),
        _ => panic!("no event: {told}"),
    }
}

/// Who runs what refuses root, as the tests of the pipeline run as root.
const NOBODY: u32 = 65534;

/// Has root start the program as someone else, whose the folder is then.
fn handed(program: &mut Command, folder: &Path) {
    if rustix::process::geteuid().is_root() {
        let owner = format!("{NOBODY}:{NOBODY}");
        let mut chown = Command::new("/usr/bin/chown");
        chown.args(["-R", &owner]).arg(folder);
        assert!(chown.status().unwrap().success());
        program.uid(NOBODY).gid(NOBODY);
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
        // Written by another program: what this process has open for writing is inherited by what
        // another test starts at that moment, and does not run until that closes it.
        let mut install = Command::new("/usr/bin/install")
            .args(["-m", "755", "/dev/stdin"])
            .arg(&file)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = install.stdin.take().unwrap();
        stdin.write_all(script.as_bytes()).unwrap();
        drop(stdin);
        assert!(install.wait().unwrap().success());
        self
    }

    /// `command` with fd 3 for its events and `given` on fd 4, in the sandbox.
    fn command(&self, command: &[String], env: &[(&str, &str)], given: &str) -> Command {
        let (events, calls, password) =
            (self.path("events"), self.path("calls"), self.path("given"));
        for file in [&events, &calls] {
            std::fs::write(file, "").unwrap();
        }
        std::fs::write(&password, given).unwrap();
        let wrap = format!(r#"exec "$@" 3>>'{events}' 4<'{password}'"#);
        let mut wrapped = Command::new("/usr/bin/bash");
        wrapped
            .args(["-c", &wrap, "_"])
            .args(command)
            .env_clear()
            .env("PATH", self.path("bin"))
            .env("HOME", self.path("home"))
            .env("XDG_RUNTIME_DIR", self.path("runtime"))
            .env("XDG_DATA_DIRS", self.path("share"))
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
        self.outcome(&mut self.command(command, env, given))
    }

    fn outcome(&self, command: &mut Command) -> Outcome {
        let out = command.output().unwrap();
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
            RootDir) echo DIR/ ;;
            LogFile) echo DIR/pacman.log ;;
        esac"#;
        let dir = self.dir.display().to_string();
        self.stand_in("pacman-conf", &folders.replace("DIR", &dir))
    }

    /// linux installed, but not the kernel that runs, and the end of the log of pacman.
    fn logged(&self, logged: &[&str]) -> &Sandbox {
        self.file("usr/lib/modules/7/pkgbase", "linux\n");
        let logged = logged
            .iter()
            .map(|l| format!("[2026-12-28T00:34:51+0100] [ALPM] {l}\n"));
        self.file("pacman.log", &logged.collect::<String>());
        self.configured()
    }
}

/// How long anything may take on a machine under load.
const LONG: Duration = Duration::from_secs(20);

/// Waits until `done`, looked at in short steps.
fn wait_until(what: &str, done: impl Fn() -> bool) {
    let since = Instant::now();
    while !done() {
        assert!(since.elapsed() < LONG, "never came: {what}");
        std::thread::sleep(Duration::from_millis(5));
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

/// How sudo is asked before a run begins.
const ELEVATED: &str = "sudo --stdin --prompt=[sudo] password (system-manager):  --validate";

/// What comes before the arguments of every request that leaves the machine.
const FETCH: &str =
    "curl --proto =https --proto-redir =https --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60";

/// How journalctl prints the entries an operation reads.
const JOURNAL: &str =
    "--output=json --output-fields=MESSAGE,SYSLOG_IDENTIFIER,_COMM --all --no-pager";

/// No event and no call.
const NONE: [&str; 0] = [];

/// What a stand-in notes about how it was started.
const STARTED: &str = r#"
read -r _ ignored < <(/usr/bin/grep SigIgn /proc/self/status)
if (( 0x$ignored & 1 )); then echo "hangup ignored" >>"${0%/bin/*}/calls"; fi
if [ -n "${SM_GIVEN:-}" ]; then echo "password flag passed on" >>"${0%/bin/*}/calls"; fi
"#;

/// The owner a copy for this user is installed with, as install takes it.
fn owner() -> String {
    let (user, group) = (rustix::process::geteuid(), rustix::process::getegid());
    format!("-o {} -g {}", user.as_raw(), group.as_raw())
}

/// The folder of the update indicator among the data of the sandbox's user.
const EXTENSION: &str = "home/.local/share/gnome-shell/extensions/arch-update@RaphaelRochet";

/// The same where a package installs it, among the data of the sandbox's system.
const PACKAGED: &str = "share/gnome-shell/extensions/arch-update@RaphaelRochet";

/// The programs of an operation named on fd 3, without a run around it.
const TRACED: &[(&str, &str)] = &[("terminal", "off")];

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
/// `commit`, of every file or the one named. Returns the environment in which operations clone
/// it in place of the AUR, where git fails, with git settings of the user that change files.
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
    sandbox.stand_in("env", r#"PATH=/usr/bin exec /usr/bin/env "$@""#);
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

/// pacman with nothing pending and two packages installed, unless `-Qu` is told otherwise.
fn up_to_date(sandbox: &Sandbox, pending: &str) {
    let answers = r#"case "$1" in
        -Qu) PENDING ;;
        -Qq) printf '%s\n' c x ;;
    esac"#;
    sandbox.stand_in("pacman", &answers.replace("PENDING", pending));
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
