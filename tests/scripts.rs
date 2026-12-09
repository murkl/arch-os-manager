//! The scripts against stand-ins for the system's commands, and the read-only ones against the
//! real pacman of the machine the tests run on.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use system_manager::data::{packages, system::System};
use system_manager::script::{op, query};

struct Sandbox {
    dir: PathBuf,
}

struct Outcome {
    code: i32,
    out: String,
    err: String,
    events: String,
    calls: String,
}

/// Kept after a failure, to look at what the script left.
impl Drop for Sandbox {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

impl Sandbox {
    fn new(test: &str) -> Sandbox {
        let dir = std::env::temp_dir().join(format!("sm-scripts-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let sandbox = Sandbox { dir };
        // sudo runs the command as it is: the sandbox has nothing to elevate.
        sandbox.stub("sudo", r#"exec "$@""#);
        // The machine's own container engines stay out of reach, unless a test asks for one.
        for engine in ["docker", "podman"] {
            sandbox.absent(engine);
        }
        // No build of the machine's own runs, unless a test starts one.
        let pgrep = sandbox.dir.join("bin/pgrep");
        std::fs::write(&pgrep, "#!/bin/bash\nexit 1\n").unwrap();
        std::fs::set_permissions(&pgrep, std::fs::Permissions::from_mode(0o755)).unwrap();
        sandbox
    }

    /// A command that is not there, as the shell answers for one, and nothing logged.
    fn absent(&self, command: &str) {
        let path = self.dir.join("bin").join(command);
        std::fs::write(&path, "#!/bin/bash\nexit 127\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A command that logs its arguments, then runs `body`.
    fn stub(&self, command: &str, body: &str) {
        let path = self.dir.join("bin").join(command);
        let log = self.dir.join("calls");
        std::fs::write(
            &path,
            format!(
                "#!/bin/bash\necho \"{command} $*\" >>'{}'\n{body}\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A PATH of the stand-ins and these commands of the machine, nothing else of it.
    fn only(&self, commands: &[&str]) -> String {
        let tools = self.dir.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        for command in commands {
            let _ = std::os::unix::fs::symlink(format!("/usr/bin/{command}"), tools.join(command));
        }
        format!("{}:{}", self.dir.join("bin").display(), tools.display())
    }

    fn run(&self, script: &str, args: &[&str], env: &[(&str, &str)]) -> Outcome {
        let scripts = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts");
        let events = self.dir.join("events");
        let output = Command::new("bash")
            .arg("-c")
            // What a run that elevates is given at fd 4 and fd 5, where a test names it.
            .arg(r#"exec 3>"$SM_EVENTS"; if [ -n "${SM_GIVEN:-}" ]; then exec 4<"$SM_GIVEN" 5<"$SM_GIVEN"; fi; exec bash --noprofile --norc "$0" "$@""#)
            .arg(format!("{scripts}/{script}.sh"))
            .args(args)
            .env(
                "PATH",
                format!("{}:/usr/bin", self.dir.join("bin").display()),
            )
            .env("SM_EVENTS", &events)
            .env("SM_AUR", "")
            .env("SM_DIFF", "")
            // The machine's own Flatpak stays out of reach, unless a test asks for it.
            .env("SM_FLATPAK", "off")
            // A session answers, unless a test takes it away.
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/sandbox")
            .env_remove("XDG_RUNTIME_DIR")
            .env("HOME", &self.dir)
            .env("XDG_CONFIG_HOME", self.dir.join("config"))
            .env("XDG_CACHE_HOME", self.dir.join("cache"))
            .envs(env.iter().copied())
            .output()
            .unwrap();
        Outcome {
            code: output.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&output.stdout).into(),
            err: String::from_utf8_lossy(&output.stderr).into(),
            events: std::fs::read_to_string(events).unwrap_or_default(),
            calls: std::fs::read_to_string(self.dir.join("calls")).unwrap_or_default(),
        }
    }
}

/// With the password held, a run that elevates hands it sudo from fd 4 and the program's renewal
/// from fd 5, never through the terminal. A refusal goes to fd 3, and nothing renews.
#[test]
fn a_run_hands_sudo_the_password_through_its_pipes() {
    let s = Sandbox::new("sudo-pipe");
    s.absent("systemd-inhibit");
    s.stub(
        "sudo",
        r#"case "$*" in
"--stdin --prompt= --validate")
    read -r pw
    [ "$pw" = right ] || { echo 'Sorry, try again.' >&2; exit 1; }
    touch "${0%/*}/../stamp"
    ;;
"--non-interactive --validate") [ -e "${0%/*}/../stamp" ] ;;
*) exit 3 ;;
esac"#,
    );
    let renewal = s.dir.join("renewal");
    s.stub(
        "system-manager",
        &format!(r#"read -r pw; echo "$* $pw" >'{}'"#, renewal.display()),
    );
    let (program, given) = (s.dir.join("bin/system-manager"), s.dir.join("given"));
    let env = [
        ("SM_RUN", "Checking sudo"),
        ("SM_PASSWORD", "on"),
        ("SM_PROGRAM", program.to_str().unwrap()),
        ("SM_GIVEN", given.to_str().unwrap()),
    ];
    let renewed = || {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !renewal.exists() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::fs::read_to_string(&renewal).unwrap_or_default()
    };

    std::fs::write(&given, "right\n").unwrap();
    let o = s.run("system", &["validate"], &env);
    assert_eq!(o.code, 0, "{}{}", o.events, o.calls);
    let line = renewed();
    assert!(
        line.starts_with("sudo-renew ") && line.contains(" 60 "),
        "{line}"
    );
    assert!(line.trim_end().ends_with("/system.sh right"), "{line}");

    std::fs::remove_file(s.dir.join("stamp")).unwrap();
    std::fs::remove_file(&renewal).unwrap();
    std::fs::write(&given, "wrong\n").unwrap();
    let o = s.run("system", &["validate"], &env);
    assert_eq!(o.code, 10, "{}{}", o.events, o.calls);
    assert!(o.events.contains("refused\n"), "{}", o.events);
    assert!(o.err.contains("Sorry, try again."), "{}", o.err);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!renewal.exists(), "a refused password is renewed");

    std::fs::remove_file(s.dir.join("calls")).unwrap();
    let o = s.run("system", &["validate"], &[("SM_RUN", "Checking sudo")]);
    assert_eq!(o.code, 10);
    assert!(!o.calls.contains("--stdin"), "{}", o.calls);
}

#[test]
fn updates_lists_the_repositories_then_the_aur() {
    let s = Sandbox::new("updates");
    s.stub(
        "checkupdates",
        "echo 'linux-zen 7.2.8.zen1-1 -> 7.2.9.zen1-1'",
    );
    s.stub("paru", "echo 'paru-bin 2.0.0-1 -> 2.1.0-1'; exit 1");
    let o = s.run("upgrade", &["list"], &[("SM_AUR", "paru")]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert_eq!(
        o.out,
        "repo\tlinux-zen\t7.2.8.zen1-1\t7.2.9.zen1-1\naur\tparu-bin\t2.0.0-1\t2.1.0-1\n"
    );
}

/// Each with the name Flatpak shows and its branch, also where a version is missing.
#[test]
fn flatpak_updates_name_both_versions_else_both_commits() {
    let s = Sandbox::new("flatpak");
    s.stub("checkupdates", "exit 2");
    s.stub(
        "flatpak",
        r#"case "$*" in
"list --columns=application,arch,branch,active,name,version")
    printf 'com.x.App\tx86_64\tstable\t00000000000a\tApp One\t1.1\n'
    printf 'org.gnome.Platform\tx86_64\t48\t00000000000b\tGNOME 48\t\n'
    printf 'org.gnome.Platform\tx86_64\t49\t00000000000c\tGNOME 49\t\n'
    printf 'org.x.Rebuilt\tx86_64\tstable\t00000000000d\tRebuilt\t2.0\n' ;;
"remote-ls --updates --columns=application,arch,branch,commit,version")
    printf 'com.x.App\tx86_64\tstable\t00000000001a\t1.2\n'
    printf 'org.gnome.Platform\tx86_64\t49\t00000000001c\t\n'
    printf 'org.x.Rebuilt\tx86_64\tstable\t00000000001d\t2.0\n' ;;
*) exit 1 ;;
esac"#,
    );
    let o = s.run("upgrade", &["list"], &[("SM_FLATPAK", "on")]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert_eq!(
        o.out,
        "flatpak\tcom.x.App\t1.1\t1.2\tApp One\tstable\n\
         flatpak\torg.gnome.Platform\t00000000000c\t00000000001c\tGNOME 49\t49\n\
         flatpak\torg.x.Rebuilt\t00000000000d\t00000000001d\tRebuilt\tstable\n"
    );
}

#[test]
fn updates_says_nothing_when_nothing_is_pending() {
    let s = Sandbox::new("current");
    s.stub("checkupdates", "exit 2");
    s.stub("paru", "exit 1");
    s.stub("flatpak", "exit 0");
    let o = s.run(
        "upgrade",
        &["list"],
        &[("SM_AUR", "paru"), ("SM_FLATPAK", "on")],
    );
    assert_eq!((o.code, o.out.as_str()), (0, ""));
}

#[test]
fn updates_tells_an_unreachable_server_from_a_failing_helper() {
    let s = Sandbox::new("offline");
    s.stub("checkupdates", "exit 1");
    assert_eq!(s.run("upgrade", &["list"], &[]).code, 10);
    s.stub(
        "checkupdates",
        "echo 'linux-zen 7.2.8.zen1-1 -> 7.2.9.zen1-1'",
    );
    s.stub("paru", "echo 'error: could not resolve host' >&2; exit 1");
    s.stub("flatpak", "exit 1");
    let o = s.run(
        "upgrade",
        &["list"],
        &[("SM_AUR", "paru"), ("SM_FLATPAK", "on")],
    );
    assert_eq!(o.code, 0, "{}", o.events);
    assert_eq!(
        o.out,
        "repo\tlinux-zen\t7.2.8.zen1-1\t7.2.9.zen1-1\nfailed\taur\nfailed\tflatpak\n"
    );
}

#[test]
fn updates_leave_out_what_pacman_ignores_and_name_a_branch_where_two_are_pending() {
    let s = Sandbox::new("ignored");
    s.stub("checkupdates", "exit 2");
    s.stub(
        "paru",
        "echo 'foo 1-1 -> 2-1 [ignored]'; echo 'bar 1-1 -> 2-1'; exit 0",
    );
    s.stub(
        "flatpak",
        r#"case "$1" in
list) printf 'org.gnome.Platform\tx86_64\t49\ta1\tGNOME\t\norg.gnome.Platform\tx86_64\t50\tb1\tGNOME\t\n' ;;
remote-ls) printf 'org.gnome.Platform\tx86_64\t49\ta2\t\norg.gnome.Platform\tx86_64\t50\tb2\t\n' ;;
esac"#,
    );
    let o = s.run(
        "upgrade",
        &["list"],
        &[("SM_AUR", "paru"), ("SM_FLATPAK", "on")],
    );
    assert_eq!(o.code, 0, "{}", o.events);
    assert_eq!(
        o.out,
        "aur\tbar\t1-1\t2-1\n\
         flatpak\torg.gnome.Platform//49\ta1\ta2\tGNOME\t49\n\
         flatpak\torg.gnome.Platform//50\tb1\tb2\tGNOME\t50\n"
    );
}

#[test]
fn validate_asks_sudo_without_a_prompt_and_tells_a_needed_password_by_its_code() {
    let s = Sandbox::new("validate");
    s.stub("sudo", "echo 'sudo: a password is required' >&2; exit 1");
    let o = s.run("system", &["validate"], &[]);
    assert_eq!(
        (o.code, o.calls.as_str()),
        (10, "sudo --non-interactive --validate\n")
    );
    s.stub("sudo", "exit 0");
    assert_eq!(s.run("system", &["validate"], &[]).code, 0);
}

#[test]
fn an_unexpected_failure_names_file_line_and_command() {
    let s = Sandbox::new("trap");
    s.stub("pacman", "exit 3");
    let o = s.run("packages", &["installed"], &[]);
    assert_eq!(o.code, 1);
    let first = o.events.lines().next().unwrap_or_default();
    let f: Vec<&str> = first.split('\t').collect();
    assert_eq!(f[..4], ["fail", "3", "packages.sh", "15"], "{first}");
}

/// A run holds shutdown and sleep off while it lasts, a query does not.
#[test]
fn a_run_holds_shutdown_off_and_a_query_does_not() {
    let s = Sandbox::new("hold");
    s.stub("systemd-inhibit", "exit 0");
    s.stub("pacman", "exit 0");
    let o = s.run("upgrade", &["run"], &[("SM_RUN", "Updating the system")]);
    assert_eq!(o.code, 0, "{}", o.events);
    // The lock is taken in the background, so its stand-in may log only after the run.
    let held = "systemd-inhibit --what=shutdown:sleep --mode=block --who=System Manager --why=Updating the system tail --pid=";
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut calls = o.calls;
    while !calls.contains(held) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
        calls = std::fs::read_to_string(s.dir.join("calls")).unwrap_or_default();
    }
    assert!(calls.contains(held), "{calls}");
    let q = Sandbox::new("hold-query");
    q.stub("systemd-inhibit", "exit 0");
    let o = q.run("system", &["validate"], &[]);
    assert!(!o.calls.contains("systemd-inhibit"), "{}", o.calls);
}

/// A check waits while an upgrade runs, and ends with 12 where the time runs out. The wait ends
/// with the run, though a server the run started lives on. Without a runtime folder of its own
/// nothing is waited for.
#[test]
fn a_check_waits_until_the_upgrade_has_ended() {
    let s = Sandbox::new("idle");
    let runtime = s.dir.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    let session = ("XDG_RUNTIME_DIR", runtime.to_str().unwrap());
    let (server, started, release) = (
        s.dir.join("server"),
        s.dir.join("started"),
        s.dir.join("release"),
    );
    s.stub("systemd-inhibit", "exit 1");
    s.stub("pacman", "exit 0");
    s.stub(
        "flatpak",
        &format!(
            "sleep 60 </dev/null >/dev/null 2>&1 &\necho $! >'{}'\ntouch '{}'\n\
             for _ in $(seq 200); do [ -e '{}' ] && exit 0; sleep 0.05; done\nexit 1",
            server.display(),
            started.display(),
            release.display()
        ),
    );
    std::thread::scope(|scope| {
        let upgrade = scope.spawn(|| {
            s.run(
                "upgrade",
                &["run"],
                &[
                    ("SM_FLATPAK", "on"),
                    ("SM_RUN", "Updating the system"),
                    session,
                ],
            )
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !started.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(s.run("upgrade", &["idle", "0"], &[session]).code, 12);
        assert_eq!(s.run("upgrade", &["idle", "0"], &[]).code, 0);
        std::fs::write(&release, "").unwrap();
        let o = upgrade.join().unwrap();
        assert_eq!(o.code, 0, "{}", o.events);
    });
    let o = s.run("upgrade", &["idle", "5"], &[session]);
    let pid = std::fs::read_to_string(&server).unwrap_or_default();
    Command::new("kill").arg(pid.trim()).status().unwrap();
    assert_eq!(o.code, 0, "{}", o.events);
}

/// Within a helper of lib.sh, the failure names the script's line that called it, and the
/// code of the command that failed.
#[test]
fn a_failure_in_a_helper_names_the_line_of_the_script() {
    let s = Sandbox::new("trap-helper");
    s.stub("pacman", "exit 3");
    let o = s.run("packages", &["search", "x"], &[]);
    let first = o.events.lines().next().unwrap_or_default();
    let f: Vec<&str> = first.split('\t').collect();
    assert_eq!(f[..4], ["fail", "3", "packages.sh", "23"], "{first}");
}

#[test]
fn search_without_matches_is_empty_not_an_error() {
    let s = Sandbox::new("search");
    s.stub("pacman", "exit 1");
    let o = s.run("packages", &["search", "nothing"], &[]);
    assert_eq!((o.code, o.out.as_str()), (0, ""));
}

#[test]
fn versions_come_from_the_cache_and_the_archive() {
    let s = Sandbox::new("versions");
    let cache = s.dir.join("pkg");
    std::fs::create_dir_all(&cache).unwrap();
    for f in [
        "foo-1.0-1-x86_64.pkg.tar.zst",
        "foo-1.0-1-x86_64.pkg.tar.zst.sig",
    ] {
        std::fs::write(cache.join(f), "").unwrap();
    }
    s.stub("pacman-conf", &format!("echo '{}/'", cache.display()));
    s.stub("curl", r#"printf '<a href="foo-0.9-1-x86_64.pkg.tar.zst">x</a> <a href="foo-0.9-1-x86_64.pkg.tar.zst.sig">\n200'"#);
    let o = s.run("packages", &["versions", "foo"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    let want = format!(
        "cache\t{}/foo-1.0-1-x86_64.pkg.tar.zst\narchive\thttps://archive.archlinux.org/packages/f/foo/foo-0.9-1-x86_64.pkg.tar.zst\n",
        cache.display()
    );
    assert_eq!(o.out, want);
    // Not in the archive is no error. Out of reach, the cache still counts, as when the server
    // fails.
    let cached = format!("cache\t{}/foo-1.0-1-x86_64.pkg.tar.zst\n", cache.display());
    s.stub("curl", r"printf '\n404'; exit 22");
    let o = s.run("packages", &["versions", "foo"], &[]);
    assert_eq!((o.code, o.out), (0, cached.clone()));
    let failed = format!("{cached}failed\tarchive\n");
    for stub in ["exit 6", r"printf '\n503'; exit 22"] {
        s.stub("curl", stub);
        let o = s.run("packages", &["versions", "foo"], &[]);
        assert_eq!((o.code, o.out), (0, failed.clone()), "{stub}");
    }
}

/// A held lock stays, a leftover goes, and the keyring package is updated before the system, the
/// keyring itself never recreated.
#[test]
fn repair_leaves_a_held_lock_alone_and_updates_the_keyring_first() {
    let s = Sandbox::new("repair");
    let db = s.dir.join("db");
    std::fs::create_dir_all(&db).unwrap();
    std::fs::write(db.join("db.lck"), "").unwrap();
    s.stub(
        "pacman-conf",
        &format!(r#"case "$1" in DBPath) echo {}/ ;; esac"#, db.display()),
    );
    s.stub("pacman", "exit 0");
    // A front end other than pacman, holding the lock open as libalpm does.
    s.stub("find", "echo /proc/42/fd/7");
    let o = s.run("repair", &["run"], &[]);
    assert_eq!(o.code, 10);
    assert!(db.join("db.lck").exists());
    assert!(!o.calls.contains("pacman "), "{}", o.calls);
    s.stub("find", "exit 1");
    let _ = std::fs::remove_file(s.dir.join("calls"));
    let o = s.run("repair", &["run"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(!db.join("db.lck").exists(), "a lock nobody holds stays");
    let pacman: Vec<&str> = o
        .calls
        .lines()
        .filter(|l| l.starts_with("pacman "))
        .collect();
    assert_eq!(
        pacman,
        ["pacman -Sy --needed archlinux-keyring", "pacman -Su"]
    );
    assert!(!o.calls.contains("pacman-key"), "{}", o.calls);
    assert_eq!(o.events, "step\tlock\nstep\tkeyring\nstep\tupgrade\n");
}

/// pacman-conf prints DBPath as written. Without a slash at its end the lock is found all the
/// same, and the build of a package installed under another name stays.
#[test]
fn the_database_is_found_where_its_path_ends_without_a_slash() {
    let s = Sandbox::new("dbpath");
    let db = s.dir.join("db");
    std::fs::create_dir_all(db.join("local/split-1-1")).unwrap();
    std::fs::write(
        db.join("local/split-1-1/desc"),
        "%NAME%\nsplit\n\n%BASE%\nsplit-base\n",
    )
    .unwrap();
    std::fs::write(db.join("db.lck"), "").unwrap();
    std::fs::create_dir_all(s.dir.join("pkg")).unwrap();
    std::fs::create_dir_all(s.dir.join("cache/paru/clone/split-base")).unwrap();
    s.stub(
        "pacman-conf",
        &format!(
            r#"case "$1" in CacheDir) echo '{}/' ;; DBPath) echo '{}' ;; esac"#,
            s.dir.join("pkg").display(),
            db.display()
        ),
    );
    s.stub(
        "paccache",
        "echo '==> no candidate packages found for pruning'",
    );
    s.stub(
        "pacman",
        r#"case "$1" in -Qdtq) exit 1 ;; -Qq) echo split ;; *) exit 0 ;; esac"#,
    );
    s.stub("find", "exit 1");
    let o = s.run("cleanup", &["plan"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(!o.out.contains("split-base"), "{}", o.out);
    let o = s.run("repair", &["run"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(!db.join("db.lck").exists());
}

#[test]
fn repair_keeps_the_old_keyring_until_the_new_one_is_complete() {
    let s = Sandbox::new("keyring");
    let gpg = s.dir.join("gnupg");
    std::fs::create_dir_all(&gpg).unwrap();
    std::fs::write(gpg.join("old"), "").unwrap();
    s.stub(
        "pacman-conf",
        &format!(
            r#"case "$1" in DBPath) echo {0}/ ;; GPGDir) echo {1}/ ;; esac"#,
            s.dir.display(),
            gpg.display()
        ),
    );
    s.stub(
        "pacman-key",
        r#"[ "$1" = --gpgdir ] || exit 3; mkdir -p "$2"; [ "$3" = --populate ] && exit 1; touch "$2/new""#,
    );
    assert_eq!(s.run("repair", &["keyring"], &[]).code, 1);
    assert!(gpg.join("old").exists(), "a failed rebuild left no keyring");
    s.stub(
        "pacman-key",
        r#"[ "$1" = --gpgdir ] || exit 3; mkdir -p "$2"; touch "$2/new""#,
    );
    s.stub("gpgconf", "exit 0");
    let _ = std::fs::remove_file(s.dir.join("calls"));
    let o = s.run("repair", &["keyring"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(gpg.join("new").exists() && !gpg.join("old").exists());
    // The new keyring's daemons end before it moves, so none answers for it from the old place.
    let populated = o.calls.find("--populate").unwrap();
    let killed = o.calls.find(&format!(
        "gpgconf --homedir {}.new --kill all",
        gpg.display()
    ));
    assert!(killed.is_some_and(|k| k > populated), "{}", o.calls);
    let left: Vec<_> = std::fs::read_dir(&s.dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("gnupg."))
        .collect();
    assert!(left.is_empty(), "{left:?}");

    let strange = Sandbox::new("keyring-strange");
    strange.stub("pacman-conf", r#"case "$1" in GPGDir) echo / ;; esac"#);
    let o = strange.run("repair", &["keyring"], &[]);
    assert_eq!(o.code, 11);
    assert!(!o.calls.contains("pacman-key"), "{}", o.calls);
}

/// Only what pacdiff lists right now is ever taken, kept or merged.
#[test]
fn a_configuration_update_is_only_ever_one_pacdiff_lists() {
    let s = Sandbox::new("pacnew");
    s.stub("pacdiff", "echo /etc/x.conf.pacnew");
    for op in ["take", "keep", "merge"] {
        for file in ["/etc/passwd", "/etc/y.conf.pacnew", "/etc/x.conf.pac"] {
            let o = s.run("pacnew", &[op, file], &[]);
            assert_eq!(o.code, 11, "{op} {file}");
            assert!(!o.calls.contains("sudo"), "{op} {file}: {}", o.calls);
        }
    }
}

#[test]
fn a_configuration_update_takes_a_snapshot_where_snapper_keeps_the_root() {
    let s = Sandbox::new("pacnew-snapshot");
    s.stub("pacdiff", "echo /etc/x.conf.pacnew");
    s.stub("snapper", "exit 0");
    s.stub("mv", "exit 0");
    let o = s.run("pacnew", &["take", "/etc/x.conf.pacnew"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    let snapshots = std::path::Path::new("/etc/snapper/configs/root").exists();
    assert_eq!(
        o.calls
            .contains("sudo snapper -c root create --cleanup-algorithm number"),
        snapshots,
        "{}",
        o.calls
    );
    assert_eq!(o.events.contains("step\tsnapshot\n"), snapshots);
    assert!(
        o.calls
            .ends_with("mv -f -- /etc/x.conf.pacnew /etc/x.conf\n"),
        "{}",
        o.calls
    );
}

/// The check reinstalls nothing: it names the native packages with altered files for a reinstall
/// the person chooses, and an AUR package only in its output.
#[test]
fn repair_finds_the_native_packages_with_altered_files_only() {
    let s = Sandbox::new("repair-files");
    s.stub(
        "pacman",
        r#"case "$1" in
-Qkk) cat <<'EOF'
backup file: pacman: /etc/pacman.conf (SHA256 checksum mismatch)
pacman: 426 total files, 0 altered files
warning: bar: /usr/bin/bar (Size mismatch)
warning: bar: /usr/bin/bar (SHA256 checksum mismatch)
bar: 10 total files, 1 altered file
warning: baz-git: /usr/bin/baz (No such file or directory)
baz-git: 3 total files, 1 altered file
warning: filesystem: /boot (Permissions mismatch)
filesystem: 127 total files, 1 altered file
warning: systemd: /var/log/journal (GID mismatch)
warning: systemd: /usr/lib/systemd/systemd (Modification time mismatch)
systemd: 1995 total files, 2 altered files
EOF
exit 1 ;;
-Qqn) printf 'bar\nfilesystem\npacman\nsystemd\n' ;;
esac"#,
    );
    let o = s.run("repair", &["files"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(!o.calls.contains("pacman -S"), "{}", o.calls);
    assert!(
        o.out.contains("foreign, not reinstalled: baz-git"),
        "{}",
        o.out
    );
    assert_eq!(o.events, "step\tcheck\nfound\tbar\n");

    let clean = Sandbox::new("repair-files-clean");
    clean.stub("pacman", r#"case "$1" in -Qkk) printf 'pacman: 426 total files, 0 altered files\n' ;; -Qqn) echo pacman ;; esac"#);
    let o = clean.run("repair", &["files"], &[]);
    assert!(o.code == 0 && !o.calls.contains("pacman -S"), "{}", o.calls);
    assert_eq!(o.events, "step\tcheck\n");

    // Without a single summary, pacman checked nothing.
    let refused = Sandbox::new("repair-files-refused");
    refused.stub("sudo", "echo 'sudo: a password is required' >&2; exit 1");
    assert_eq!(refused.run("repair", &["files"], &[]).code, 12);
}

/// What installs from the package lists waits while they are newer than the system, as after an
/// update that broke off, a package pacman ignores aside. Removing alone does not ask.
#[test]
fn nothing_installs_from_package_lists_newer_than_the_system() {
    let s = Sandbox::new("behind");
    let pending = s.dir.join("pending");
    s.stub(
        "pacman",
        &format!(
            r#"case "$1" in -Qu) [ -s '{0}' ] || exit 1; cat '{0}' ;; -Qq) ;; *) exit 0 ;; esac"#,
            pending.display()
        ),
    );
    let installs: [(&str, &[&str], i32); 4] = [
        ("packages", &["install", "repo", "foo"], 13),
        ("packages", &["change", "repo:foo"], 13),
        ("features", &["install", "flatpak"], 11),
        ("repair", &["reinstall", "foo"], 13),
    ];
    for (script, args, code) in installs {
        for (lists, refused) in [
            ("bar 1.0-1 -> 1.1-1\nbaz 1.0-1 -> 1.1-1 [ignored]\n", true),
            ("baz 1.0-1 -> 1.1-1 [ignored]\n", false),
            ("", false),
        ] {
            std::fs::write(&pending, lists).unwrap();
            let _ = std::fs::remove_file(s.dir.join("calls"));
            let o = s.run(script, args, &[]);
            let label = format!("{script} {args:?} with {lists:?}");
            assert_eq!(o.code, if refused { code } else { 0 }, "{label}");
            assert_eq!(
                o.calls.contains("pacman -S"),
                !refused,
                "{label}: {}",
                o.calls
            );
        }
    }
    std::fs::write(&pending, "bar 1.0-1 -> 1.1-1\n").unwrap();
    let _ = std::fs::remove_file(s.dir.join("calls"));
    let o = s.run("packages", &["change", "remove:foo"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(!o.calls.contains("-Qu"), "{}", o.calls);
}

#[test]
fn upgrade_takes_the_repositories_first_then_the_aur_then_flatpak() {
    let s = Sandbox::new("upgrade");
    for c in ["pacman", "paru", "flatpak"] {
        s.stub(c, "exit 0");
    }
    let all = [("SM_AUR", "paru"), ("SM_FLATPAK", "on")];
    let o = s.run("upgrade", &["run"], &all);
    assert_eq!(o.code, 0, "{}", o.events);
    let order: Vec<&str> = o.calls.lines().filter(|l| !l.starts_with("sudo")).collect();
    assert_eq!(
        order,
        [
            "pacman -Syu",
            "paru --skipreview -Sua",
            "flatpak update --assumeyes --noninteractive"
        ]
    );
    assert_eq!(o.events, "step\trepo\nstep\taur\nstep\tflatpak\n");
    // A failing helper leaves Flatpak still to update, then what it left is read.
    s.stub("paru", r#"case "$*" in --version) exit 0 ;; esac; exit 1"#);
    let o = s.run("upgrade", &["run"], &all);
    assert!(
        o.calls
            .ends_with("flatpak update --assumeyes --noninteractive\nparu --version\nparu -Qua\n"),
        "{}",
        o.calls
    );
}

/// Redirect the AUR Git transport to disposable repositories. Clones, upstream
/// tracking and refreshes still use Git, including when the fixture advances.
fn local_aur(s: &Sandbox) {
    s.stub("git", r#"remote="file://${0%/bin/git}/"
exec /usr/bin/git -c protocol.file.allow=always -c "url.$remote.insteadOf=https://aur.archlinux.org/" "$@""#);
}

fn recipe(s: &Sandbox, base: &str, metadata: &str) {
    let repo = s.dir.join(format!("{base}.git"));
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let result = Command::new("git")
            .current_dir(&repo)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.org",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    git(&["init", "-q", "-b", "master"]);
    std::fs::write(repo.join(".SRCINFO"), metadata).unwrap();
    std::fs::write(repo.join("PKGBUILD"), format!("# {base} build fixture\n")).unwrap();
    git(&["add", "--", ".SRCINFO", "PKGBUILD"]);
    git(&["commit", "-qm", "fixture", "--allow-empty"]);
}

#[test]
fn screened_helpers_build_the_checked_recipe_even_if_upstream_advances() {
    for helper in ["paru", "yay"] {
        let s = Sandbox::new(&format!("screened-upgrade-{helper}"));
        local_aur(&s);
        recipe(
            &s,
            "good",
            "pkgbase = good\npkgver = 2\npkgrel = 1\npkgname = good\n",
        );
        s.stub("checkupdates", "exit 2");
        s.stub(helper, r#"set -eu
if [[ $1 == -Qua ]]; then
    printf '%s\n' 'good 1-1 -> 2-1' 'held 1-1 -> 3-1' 'ignored 1-1 -> 4-1 [ignored]'
    exit 0
fi
repo="${0%/bin/*}/good.git"
printf '# newer recipe\n' > "$repo/PKGBUILD"
git -C "$repo" -c user.name=Fixture -c user.email=test@example.org -c commit.gpgSign=false -c core.hooksPath=/dev/null commit -qam advanced
dir=${!#}
git -C "$dir" pull --ff-only
[[ $(<"$dir/PKGBUILD") == '# good build fixture' ]]
[[ $(git -C "$dir" rev-parse HEAD) != "$(git -C "$repo" rev-parse HEAD)" ]]
"#);
        let o = s.run(
            "upgrade",
            &["run", "screened", "good", "2-1", "good"],
            &[
                ("SM_AUR", helper),
                ("SM_AUR_REVIEW", "off"),
                ("SM_AUR_SCREENING", "on"),
            ],
        );
        assert_eq!(o.code, 0, "{}{}", o.events, o.err);
        let invocation = o
            .calls
            .lines()
            .find(|line| line.starts_with(helper) && line.contains(" -Bi "))
            .unwrap();
        assert!(
            invocation.contains(" -Bi --ignore held --ignore ignored -- "),
            "{invocation}"
        );
        assert!(invocation.ends_with("/recipes/good"), "{invocation}");
        assert!(!o.calls.contains("-Sua"));
        assert_eq!(o.events, "step\taur\n");
    }
}

#[test]
fn selected_helper_workspace_is_private_and_removed_for_every_outcome() {
    let s = Sandbox::new("screened-build-cache");
    local_aur(&s);
    recipe(
        &s,
        "good",
        "pkgbase = good\npkgver = 2\npkgrel = 1\npkgname = good\n",
    );
    s.stub("checkupdates", "exit 2");
    s.stub("pacman", "exit 0");
    let dir = s.dir.join("cache with spaces");
    for (cache, status, version_status, code, guarded) in [
        (dir.to_str().unwrap(), 0, 0, 0, false),
        ("", 1, 0, 22, false),
        ("relative", 130, 0, 21, false),
        ("", 127, 127, 127, false),
        (dir.to_str().unwrap(), 1, 0, 22, true),
    ] {
        s.stub(
            "paru",
            &format!(
                r#"
case $1 in
-Qua) echo 'good 1-1 -> 2-1' ;;
--version) exit {version_status} ;;
*) work="${{!#}}"; work="${{work%/recipes/good}}"
   [[ $(stat -c %a -- "$work") == 700 ]] || exit 80
   printf '%s\n' "$work" > "$HOME/last-work"
   exit {status} ;;
esac
"#
            ),
        );
        let args = if guarded {
            vec![
                "run", "guarded", "--blocks", "2", "clear", "good", "2-1", "good",
            ]
        } else {
            vec!["run", "screened", "good", "2-1", "good"]
        };
        let o = s.run(
            "upgrade",
            &args,
            &[
                ("SM_AUR", "paru"),
                ("SM_AUR_REVIEW", "off"),
                ("XDG_CACHE_HOME", cache),
                ("SM_AUR_BLOCK_GENERATION", "2"),
            ],
        );
        assert_eq!(o.code, code, "{}{}", o.events, o.err);
        assert!(!o.events.contains("fail\t"));
        let recorded = std::fs::read_to_string(s.dir.join("last-work")).unwrap();
        let work = std::path::Path::new(recorded.trim_end());
        let expected = if std::path::Path::new(cache).is_absolute() {
            dir.clone()
        } else {
            s.dir.join(".cache")
        };
        assert_eq!(work.parent(), Some(expected.as_path()));
        assert!(!work.exists());
    }
}

#[test]
fn screened_group_supplies_another_selected_packages_prerequisites() {
    let s = Sandbox::new("screened-group-provides");
    local_aur(&s);
    recipe(
        &s,
        "app",
        "pkgbase = app\npkgver = 2\npkgrel = 1\ndepends = lib>=2\nmakedepends = virtual-tool>=3\npkgname = app\n",
    );
    recipe(
        &s,
        "lib",
        "pkgbase = lib\npkgver = 2\npkgrel = 1\npkgname = lib\nprovides = virtual-tool=3\n",
    );
    s.stub("checkupdates", "exit 2");
    s.stub("paru", r#"if [[ $1 == -Qua ]]; then printf '%s\n' 'app 1-1 -> 2-1' 'lib 1-1 -> 2-1' 'held 1-1 -> 2-1'; fi"#);
    s.stub(
        "pacman",
        r#"[[ $1 == -T ]] || exit 1; printf '%s\n' "${@:3}"; exit 127"#,
    );
    let run = |review| {
        s.run(
            "upgrade",
            &["run", "screened", "app", "2-1", "app", "lib", "2-1", "lib"],
            &[("SM_AUR", "paru"), ("SM_AUR_REVIEW", review)],
        )
    };
    let o = run("on");
    assert_eq!(o.code, 21, "{}{}", o.events, o.err);
    assert!(o.out.contains("Build the displayed AUR recipes?"));
    assert!(!o.calls.contains(" -Bi "));
    let o = run("off");
    assert_eq!(o.code, 0, "{}{}", o.events, o.err);
    let invocation = o.calls.lines().find(|line| line.contains(" -Bi ")).unwrap();
    assert!(invocation.contains("--ignore held --"));
    for name in ["lib", "app"] {
        assert!(
            invocation
                .split_whitespace()
                .any(|p| p.ends_with(&format!("/recipes/{name}"))),
            "{invocation}"
        );
    }
    recipe(
        &s,
        "lib",
        "pkgbase = lib\npkgver = 2\npkgrel = 1\npkgname = lib\nprovides = virtual-tool=2\n",
    );
    assert_eq!(run("off").code, 18);
}

#[test]
fn screened_upgrades_refuse_invalid_stale_or_unavailable_selections_before_installing() {
    let s = Sandbox::new("screened-refusal");
    let env = [("SM_AUR", "paru"), ("SM_AUR_SCREENING", "on")];
    s.stub("checkupdates", "exit 2");
    s.stub(
        "paru",
        "printf '%s\n' 'good 1-1 -> 2-1' 'held 1-1 -> 3-1 [ignored]'",
    );
    for args in [
        vec!["run", "screened"],
        vec!["run", "screened", "good"],
        vec!["run", "screened", "good", "1-1", "good"],
        vec!["run", "screened", "gone", "2-1", "gone"],
        vec!["run", "screened", "held", "3-1", "held"],
        vec![
            "run", "screened", "good", "2-1", "good", "good", "2-1", "good",
        ],
        vec!["run", "screened", "--help", "2-1", "good"],
        vec!["run", "screened", "good bad", "2-1", "good"],
        vec!["run", "screened", "good", "2*", "good"],
    ] {
        let _ = std::fs::remove_file(s.dir.join("calls"));
        let o = s.run("upgrade", &args, &env);
        assert_eq!(o.code, 14, "{args:?}: {}{}", o.events, o.err);
        assert!(!o.calls.contains(" -S"), "{}", o.calls);
    }
    for (check, helper, code) in [
        ("echo 'linux 1 -> 2'", "exit 0", 15),
        ("exit 1", "exit 0", 10),
        ("exit 2", "echo failed >&2; exit 1", 17),
        ("exit 2", "exit 127", 17),
        ("exit 2", "echo malformed", 17),
        ("exit 2", "exit 1", 14),
    ] {
        s.stub("checkupdates", check);
        s.stub("paru", helper);
        let _ = std::fs::remove_file(s.dir.join("calls"));
        let o = s.run("upgrade", &["run", "screened", "good", "2-1", "good"], &env);
        assert_eq!(o.code, code, "{check} / {helper}: {}{}", o.events, o.err);
        assert!(!o.calls.contains(" -S"), "{}", o.calls);
    }
}

#[test]
fn a_remembered_compromise_cannot_become_an_explicit_screened_target() {
    let s = Sandbox::new("screened-compromised");
    let o = s.run(
        "upgrade",
        &["run", "screened", "blocked", "2-1", "blocked"],
        &[
            ("SM_AUR", "paru"),
            ("SM_AUR_BLOCKED", "other=1-1\nblocked=2-1"),
        ],
    );
    assert_eq!(o.code, 14);
    assert!(o.calls.is_empty());
    s.stub(
        "paru",
        r#"if [[ $1 == -Qua ]]; then printf '%s\n' 'blocked 1-1 -> 2-1'; fi"#,
    );
    s.stub("pacman", "exit 0");
    let bulk = |known| {
        s.run(
            "upgrade",
            &["run"],
            &[("SM_AUR", "paru"), ("SM_AUR_BLOCKED", known)],
        )
    };
    let matching = bulk("blocked=2-1");
    assert_eq!(matching.code, 16);
    assert!(!matching.calls.contains("pacman -Syu"));
    // A raw bulk run cannot check dependency releases. The guarded plan below
    // handles a newer candidate without allowing the helper to select targets.
    let older = bulk("blocked=1-1");
    assert_eq!(older.code, 16);
    assert!(!older.calls.contains("paru -Sua"));
    for (setting, value) in [
        ("SM_AUR_BLOCKED", "blocked=2-1"),
        ("SM_AUR_SCREENING", "on"),
    ] {
        let o = s.run(
            "upgrade",
            &["run", "--reviewed", "blocked"],
            &[("SM_AUR", "paru"), (setting, value)],
        );
        assert_eq!(o.code, 16);
        assert!(!o.calls.contains("pacman -Syu"), "{}", o.calls);
    }
}

#[test]
fn guarded_updates_check_missing_dependencies_even_with_no_other_pending_targets() {
    let s = Sandbox::new("guarded-dependency");
    local_aur(&s);
    recipe(
        &s,
        "good",
        "pkgbase = good\npkgver = 2\npkgrel = 1\ndepends = blocked>=2\npkgname = good\n",
    );
    s.stub(
        "paru",
        r#"if [[ $1 == -Qua ]]; then printf '%s\n' 'good 1-1 -> 2-1'; fi"#,
    );
    s.stub("checkupdates", "exit 2");
    s.stub("flatpak", "exit 0");
    s.stub(
        "pacman",
        r#"if [[ $1 == -T ]]; then printf '%s\n' 'blocked>=2'; exit 127; fi"#,
    );
    let run = |mode, generation, policy, saved| {
        let _ = std::fs::remove_file(s.dir.join("calls"));
        s.run(
            "upgrade",
            &[
                "run", mode, "--blocks", generation, policy, "good", "2-1", "good",
            ],
            &[
                ("SM_AUR", "paru"),
                ("SM_AUR_BLOCKED", saved),
                ("SM_AUR_BLOCK_GENERATION", "7"),
                ("SM_AUR_REVIEW", "off"),
                ("SM_FLATPAK", "on"),
            ],
        )
    };
    let stale = run("guarded", "6", "clear", "blocked=2-1");
    assert_eq!(stale.code, 14);
    assert!(stale.calls.is_empty());
    for mode in ["screened", "guarded"] {
        let blocked = run(mode, "7", "strict", "blocked=2-1");
        assert_eq!(blocked.code, 18, "{}{}", blocked.events, blocked.err);
        assert!(blocked.calls.contains("pacman -T -- blocked>=2"));
        assert!(!blocked.calls.contains(" -Bi ") && !blocked.calls.contains(" -Sua"));
        if mode == "guarded" {
            assert!(
                blocked.calls.contains("pacman -Syu") && blocked.calls.contains("flatpak update")
            );
        }
    }
    let past = run("guarded", "7", "clear", "blocked=1-1");
    assert_eq!(past.code, 0, "{}{}", past.events, past.err);
    assert!(past.calls.contains(" -Bi "));
    assert!(!past.calls.contains("pacman -T") && !past.calls.contains(" -Sua"));
}

#[test]
fn screening_requires_explicit_aur_selection_and_system_updates_skip_the_helper() {
    let s = Sandbox::new("screened-system");
    for command in ["pacman", "flatpak", "paru"] {
        s.stub(command, "exit 0");
    }
    let env = [
        ("SM_AUR", "paru"),
        ("SM_AUR_SCREENING", "on"),
        ("SM_FLATPAK", "on"),
    ];
    let o = s.run("upgrade", &["run"], &env);
    assert_eq!(o.code, 16);
    assert!(o.calls.is_empty());
    let o = s.run("upgrade", &["run", "system"], &env);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(o.calls.contains("pacman -Syu\n"));
    assert!(
        o.calls
            .contains("flatpak update --assumeyes --noninteractive\n")
    );
    assert!(!o.calls.contains("paru"));
}

#[test]
fn screened_updates_check_build_metadata_and_dependencies_before_running_the_helper() {
    let s = Sandbox::new("screened-dependencies");
    s.stub("checkupdates", "exit 2");
    s.stub("uname", "printf '%s\n' x86_64");
    s.stub(
        "paru",
        r#"if [[ $1 == -Qua ]]; then printf '%s\n' 'good 1-1 -> 2-1' 'held 1-1 -> 3-1'; fi"#,
    );
    s.stub("pacman", "exit 0");
    local_aur(&s);
    let metadata = "pkgbase = good\n pkgver = 2\n pkgrel = 1\n makedepends = builder>=1\n checkdepends = checker\n depends_aarch64 = otherarch\npkgname = good\n depends = held>=1\n depends_x86_64 = native\n";
    recipe(&s, "good", metadata);
    let run = || {
        s.run(
            "upgrade",
            &["run", "screened", "good", "2-1", "good"],
            &[("SM_AUR", "paru"), ("SM_AUR_REVIEW", "off")],
        )
    };
    let o = run();
    assert_eq!(o.code, 0, "{}{}", o.events, o.err);
    assert!(
        o.calls
            .contains("pacman -T -- builder>=1 checker held>=1 native\n"),
        "{}",
        o.calls
    );
    assert!(!o.calls.contains("otherarch"));
    for (srcinfo, pacman, code) in [
        (metadata.to_string(), "echo 'held>=1'; exit 127", 18),
        (format!("{metadata}pkgname = held\n"), "exit 0", 20),
        (metadata.replace("pkgver = 2", "pkgver = 3"), "exit 0", 14),
        (
            metadata.replace("pkgbase = good", "pkgbase = wrong"),
            "exit 0",
            19,
        ),
        (
            metadata.replace("pkgname = good", "pkgname = wrong"),
            "exit 0",
            19,
        ),
        (String::new(), "exit 0", 19),
    ] {
        recipe(&s, "good", &srcinfo);
        s.stub("pacman", pacman);
        let _ = std::fs::remove_file(s.dir.join("calls"));
        let o = run();
        assert_eq!(o.code, code, "{}{}", o.events, o.err);
        assert!(!o.calls.contains(" -Bi "), "{}", o.calls);
    }
    s.stub("git", "exit 1");
    assert_eq!(run().code, 19);
}

#[test]
fn scan_report_links_open_an_allowed_https_url_as_one_desktop_argument() {
    let s = Sandbox::new("scan-report-link");
    s.stub(
        "gio",
        r#"[[ $# == 2 && $1 == open ]] || exit 7; printf '%s' "$2" > "$HOME/opened""#,
    );
    let valid = "https://aur-audit.wtako.net/package-analysis?names=lib%2B%2B&version=1";
    assert_eq!(s.run("desktop", &["open-report", valid], &[]).code, 0);
    assert_eq!(
        std::fs::read_to_string(s.dir.join("opened")).unwrap(),
        valid
    );
    for url in [
        "file:///etc/passwd",
        "http://aurwatch.org/page",
        "https://aurwatch.org.evil.example/page",
        "https://aurwatch.org@evil.example/page",
        "https://evil.example\\@aurwatch.org/page",
        "https://aurwatch.org/path\nother",
    ] {
        let o = s.run("desktop", &["open-report", url], &[]);
        assert_eq!(o.code, 14, "{url:?}");
        assert!(!o.calls.contains(url));
    }
    s.stub("gio", "exit 1");
    assert_eq!(s.run("desktop", &["open-report", valid], &[]).code, 14);
}

#[test]
fn aur_audit_encodes_valid_names_and_bounds_the_request() {
    let s = Sandbox::new("aur-audit");
    s.stub("curl", "printf '%s\n' '[]'");
    let o = s.run("upgrade", &["audit", "foo,bar-bin"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert_eq!(o.out, "[]\n");
    assert!(o.calls.starts_with("curl --disable "));
    assert!(o.calls.contains("--max-time 7 --max-filesize 2097152"));
    assert!(o.calls.contains(
        "--get --data-urlencode names=foo,bar-bin https://aur-audit.wtako.net/package-analysis"
    ));
    for names in ["", "foo,", "foo bar", "--help", "foo/../../", "foo\nbar"] {
        let _ = std::fs::remove_file(s.dir.join("calls"));
        let o = s.run("upgrade", &["audit", names], &[]);
        assert_eq!(o.code, 14, "{names:?}");
        assert!(o.calls.is_empty());
    }
}

/// While another package is built, which an AUR helper would clear away, no AUR build starts, the
/// rest still updates, and a failing pgrep fails the run.
#[test]
fn no_aur_build_starts_while_another_runs() {
    let s = Sandbox::new("upgrade-building");
    for c in ["pacman", "paru", "flatpak"] {
        s.stub(c, "exit 0");
    }
    s.stub("pgrep", "echo 4242");
    let all = [("SM_AUR", "paru"), ("SM_FLATPAK", "on")];
    let o = s.run("upgrade", &["run"], &all);
    assert_eq!(o.code, 24, "{}", o.events);
    assert!(!o.calls.contains("paru"), "{}", o.calls);
    assert!(o.calls.contains("flatpak update"), "{}", o.calls);
    assert_eq!(o.events, "step\trepo\nstep\tflatpak\n");
    let o = s.run("upgrade", &["run", "--reviewed", "foo"], &all);
    assert_eq!(o.code, 24, "{}", o.events);
    s.stub("checkupdates", "exit 2");
    let o = s.run("upgrade", &["run", "screened", "foo", "2-1", "foo"], &all);
    assert_eq!(o.code, 24, "{}", o.events);
    assert!(!o.calls.contains("git "), "{}", o.calls);
    for change in [&["install", "aur", "foo"][..], &["change", "aur:foo"]] {
        let o = s.run("packages", change, &[]);
        assert_eq!(o.code, 14, "{change:?} {}", o.events);
    }
    assert!(!o.calls.contains("paru"), "{}", o.calls);
    s.stub("pgrep", "exit 3");
    let o = s.run("packages", &["install", "aur", "foo"], &[]);
    assert_eq!(o.code, 1, "{}", o.events);
}

/// The helper also fails where nothing is left to do and the AUR is out of reach, so what it left
/// decides the end.
#[test]
fn a_failing_helper_ends_by_what_it_left() {
    let s = Sandbox::new("upgrade-aur-left");
    s.stub("pacman", "exit 0");
    let left =
        |qua: &str| format!(r#"case "$*" in *-Qua*) {qua} ;; --version) exit 0 ;; esac; exit 1"#);
    let ends = |qua: &str| {
        s.stub("paru", &left(qua));
        s.run("upgrade", &["run"], &[("SM_AUR", "paru")]).code
    };
    assert_eq!(ends("echo 'bar 1-1 -> 2-1'"), 11);
    assert_eq!(ends("echo 'error: dns error' >&2"), 13);
    assert_eq!(ends("echo 'bar 1-1 -> 2-1 [ignored]'"), 0);
    assert_eq!(ends(":"), 0);
}

/// A helper that no longer starts, as after a pacman update until it is rebuilt, ends the run
/// with its own error, which names the cause and the page that fixes it.
#[test]
fn a_helper_that_no_longer_starts_ends_the_run_with_its_own_error() {
    let s = Sandbox::new("upgrade-aur-broken");
    s.stub("pacman", "exit 0");
    s.stub(
        "paru",
        "echo 'paru: error while loading shared libraries: libalpm.so.16: cannot open shared object file: No such file or directory' >&2; exit 127",
    );
    let o = s.run("upgrade", &["run"], &[("SM_AUR", "paru")]);
    assert_eq!(o.code, 127, "{}", o.events);
    let tail = o.err.lines().map(str::to_string).collect();
    let failure = system_manager::script::Failure::classify(op::UPGRADE_RUN, Some(127), None, tail);
    assert_eq!(failure.page, Some("features"), "{failure:?}");
}

/// In the terminal no tool is told yes, the AUR helper asks on it, and every program is
/// echoed before it runs, the helper through its variable too, the script's own logic not. A
/// failure is reported as ever, and echoed as nothing.
#[test]
fn in_the_terminal_the_tools_ask_and_every_program_is_echoed() {
    let s = Sandbox::new("terminal");
    for c in ["pacman", "paru", "flatpak"] {
        s.stub(c, "exit 0");
    }
    let all = [
        ("SM_AUR", "paru"),
        ("SM_FLATPAK", "on"),
        ("SM_TERMINAL", "on"),
    ];
    let o = s.run("upgrade", &["run"], &all);
    assert_eq!(o.code, 0, "{}", o.events);
    let calls: Vec<&str> = o.calls.lines().filter(|l| !l.starts_with("sudo")).collect();
    assert_eq!(
        calls,
        ["pacman -Syu", "paru --skipreview -Sua", "flatpak update"]
    );
    let echoed = [
        "",
        "\x1b[1;36m$\x1b[0m sudo pacman -Syu",
        "",
        "\x1b[1;36m$\x1b[0m pgrep -x makepkg",
        "",
        "\x1b[1;36m$\x1b[0m paru --skipreview -Sua",
        "",
        "\x1b[1;36m$\x1b[0m flatpak update",
    ];
    assert_eq!(o.err.lines().collect::<Vec<_>>(), echoed);
    s.stub("flatpak", "exit 3");
    let o = s.run("upgrade", &["run"], &all);
    assert_eq!(o.code, 1);
    assert!(o.events.contains("fail\t3\tupgrade.sh\t"), "{}", o.events);
    assert_eq!(o.err.lines().collect::<Vec<_>>(), echoed);
}

/// The programs a run named on fd 3, in order.
fn named(o: &Outcome) -> Vec<&str> {
    o.events
        .lines()
        .filter_map(|l| l.strip_prefix("cmd\t"))
        .collect()
}

/// Without verbose output a run names every program on fd 3 before it runs, under its step, the
/// helper through its variable too, the script's own logic not, and the terminal shows none. A
/// failure names nothing after the program that failed.
#[test]
fn a_run_names_every_program_on_fd_3() {
    let s = Sandbox::new("commands");
    for c in ["pacman", "paru", "flatpak"] {
        s.stub(c, "exit 0");
    }
    let all = [
        ("SM_AUR", "paru"),
        ("SM_FLATPAK", "on"),
        ("SM_TERMINAL", "off"),
    ];
    let o = s.run("upgrade", &["run"], &all);
    assert_eq!(o.code, 0, "{}", o.events);
    let events: Vec<&str> = o.events.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(
        events,
        [
            "step\trepo",
            "cmd\tsudo pacman -Syu",
            "cmd\tpgrep -x makepkg",
            "step\taur",
            "cmd\tparu --skipreview -Sua",
            "step\tflatpak",
            "cmd\tflatpak update --assumeyes --noninteractive",
        ]
    );
    assert_eq!(o.err, "");
    s.stub("flatpak", "exit 3");
    let o = s.run("upgrade", &["run"], &all);
    assert_eq!(o.code, 1, "{}", o.events);
    let events: Vec<&str> = o.events.lines().filter(|l| !l.is_empty()).collect();
    let [.., last, fail] = events.as_slice() else {
        panic!("{}", o.events);
    };
    assert_eq!(
        *last, "cmd\tflatpak update --assumeyes --noninteractive",
        "{}",
        o.events
    );
    assert!(fail.starts_with("fail\t3\tupgrade.sh\t"), "{}", o.events);
}

/// The clean-up of lib.sh is named nowhere, also where the program before it would turn the
/// trace on. A value with a space is named quoted, on one line.
#[test]
fn a_run_names_no_clean_up() {
    let s = Sandbox::new("commands-clean-up");
    let list = s.dir.join("mirror list");
    std::fs::write(&list, "Server = https://a.example/$repo\n").unwrap();
    s.stub("sudo", "exit 0");
    let env = [
        ("SM_MIRRORLIST", list.to_str().unwrap()),
        ("SM_TERMINAL", "off"),
    ];
    let text = "Server = https://b.example/$repo\n";
    let o = s.run("mirrors", &["save", text], &env);
    assert_eq!(o.code, 0, "{}", o.events);
    let named = named(&o);
    let save = format!("sudo mv -f -- '{0}.new' '{0}'", list.display());
    assert_eq!(named.last(), Some(&save.as_str()), "{}", o.events);
    assert!(
        !named
            .iter()
            .any(|c| c.starts_with("rm ") || c.contains("b.example")),
        "{}",
        o.events
    );
}

/// Where another app store updates Flatpak, the check and the update leave it out.
#[test]
fn updates_leave_flatpak_out_unless_its_updates_are_on() {
    let s = Sandbox::new("flatpak-out");
    for c in ["pacman", "flatpak"] {
        s.stub(c, "exit 0");
    }
    s.stub("checkupdates", "exit 2");
    for handled in ["off", "all"] {
        let list = s.run("upgrade", &["list"], &[("SM_FLATPAK", handled)]);
        let run = s.run("upgrade", &["run"], &[("SM_FLATPAK", handled)]);
        assert_eq!((list.code, run.code), (0, 0), "{}", run.events);
        assert_eq!(run.events, "step\trepo\n");
    }
    let calls = std::fs::read_to_string(s.dir.join("calls")).unwrap_or_default();
    assert!(!calls.contains("flatpak"), "{calls}");
}

#[test]
fn a_notification_nobody_answers_stands_until_the_next() {
    let s = Sandbox::new("notify");
    let args = [
        "notify",
        "System update",
        "6 updates available.",
        "Update",
        "1",
    ];
    s.stub("notify-send", "exec sleep 30");
    let started = std::time::Instant::now();
    let o = s.run("desktop", &args, &[]);
    assert_eq!((o.code, o.out.as_str()), (0, "standing\n"), "{}", o.events);
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    s.stub("notify-send", "echo open");
    assert_eq!(s.run("desktop", &args, &[]).out, "chosen\topen\n");
    s.stub("notify-send", "exit 1");
    assert_eq!(s.run("desktop", &args, &[]).code, 1);
}

/// The bus and the notification server as busctl names them, and what is closed.
const BUS: &str = r#"case "$*" in
*GetId*) echo 's "bus1"' ;;
*GetNameOwner*) echo 's ":1.5"' ;;
*CloseNotification*) ;;
*) exit 1 ;;
esac"#;

/// notify-send giving the id 12 on the descriptor it is told.
const SHOWN: &str = r#"for a; do case "$a" in --id-fd=*) fd="${a#*=}" ;; esac; done
echo 12 >&"$fd""#;

#[test]
fn a_notification_closes_the_one_its_server_still_shows_first() {
    let s = Sandbox::new("notify-close-first");
    s.stub("busctl", BUS);
    s.stub("notify-send", &format!("{SHOWN}\nexec sleep 30"));
    let notify = |handle: &str| {
        let args = [
            "notify",
            "System update",
            "6 updates available.",
            "Update",
            "1",
            handle,
        ];
        let _ = std::fs::remove_file(s.dir.join("calls"));
        s.run("desktop", &args, &[])
    };
    let o = notify("bus1 :1.5 7");
    assert_eq!(o.out, "shown\tbus1 :1.5 12\nstanding\n", "{}", o.events);
    let shown = o.calls.find("notify-send").unwrap();
    assert!(
        o.calls
            .find("CloseNotification u 7")
            .is_some_and(|c| c < shown),
        "{}",
        o.calls
    );
    assert!(!o.calls.contains("--replace-id"), "{}", o.calls);
    // After a new login or a restarted shell, the old id names nothing of this one.
    for other in ["bus0 :1.5 7", "bus1 :1.4 7", ""] {
        let o = notify(other);
        assert_eq!(o.out, "shown\tbus1 :1.5 12\nstanding\n", "{other:?}");
        assert!(
            !o.calls.contains("CloseNotification"),
            "{other:?}: {}",
            o.calls
        );
    }
    // A server may answer the close of one already gone with an error.
    let refusing = BUS.replace("*CloseNotification*) ;;", "*CloseNotification*) exit 1 ;;");
    s.stub("busctl", &refusing);
    assert_eq!(notify("bus1 :1.5 7").out, "shown\tbus1 :1.5 12\nstanding\n");
    // Without a server to name, nothing is kept.
    s.stub("busctl", "exit 1");
    assert_eq!(notify("bus1 :1.5 7").out, "standing\n");
}

#[test]
fn a_notification_without_a_label_has_no_button_and_still_waits() {
    let s = Sandbox::new("notify-plain");
    s.stub("notify-send", "exec sleep 30");
    let o = s.run("desktop", &["notify", "Title", "Text", "", "1"], &[]);
    assert_eq!((o.code, o.out.as_str()), (0, "standing\n"), "{}", o.events);
    assert!(
        o.calls.contains(" --wait ") && !o.calls.contains("--action"),
        "{}",
        o.calls
    );
}

#[test]
fn a_notification_closes_only_where_its_server_still_shows_it() {
    let s = Sandbox::new("notify-close");
    s.stub("busctl", BUS);
    for (handle, closed) in [("bus1 :1.5 7", true), ("bus0 :1.5 7", false), ("", false)] {
        let _ = std::fs::remove_file(s.dir.join("calls"));
        let o = s.run("desktop", &["close", handle], &[]);
        assert_eq!(o.code, 0, "{handle:?}: {}", o.events);
        assert_eq!(
            o.calls.contains("CloseNotification u 7"),
            closed,
            "{handle:?}: {}",
            o.calls
        );
    }
}

#[test]
fn a_notification_names_the_menu_entry_for_its_icon() {
    let s = Sandbox::new("notify-entry");
    s.stub("notify-send", "");
    let o = s.run("desktop", &["notify", "Title", "Text", "Open", "1"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(
        o.calls
            .contains(" --hint=string:desktop-entry:system-manager "),
        "{}",
        o.calls
    );
}

#[test]
fn a_notification_shows_the_arch_logo_not_the_app_icon() {
    let s = Sandbox::new("notify-logo");
    s.stub("notify-send", "");
    let o = s.run("desktop", &["notify", "Title", "Text", "Open", "1"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(
        o.calls
            .contains(" --icon=/usr/share/pixmaps/archlinux-logo.svg "),
        "{}",
        o.calls
    );
}

/// GSettings as a file of key and value, read back as it was written.
const GSETTINGS: &str = r#"store="${HOME}/gsettings"
case "$3" in
set) printf '%s\t%s\n' "$5" "$6" >>"$store" ;;
get) awk -F'\t' -v k="$5" '$1 == k { v = $2 } END { print v }' "$store" ;;
esac"#;

/// The indicator as GNOME keeps an extension this user installed.
fn indicator_installed(s: &Sandbox) -> std::path::PathBuf {
    let dir = s
        .dir
        .join("data/gnome-shell/extensions/arch-update@RaphaelRochet");
    std::fs::create_dir_all(dir.join("schemas")).unwrap();
    std::fs::write(dir.join("metadata.json"), "{}").unwrap();
    dir
}

#[test]
fn the_update_indicator_checks_and_updates_through_the_program() {
    let s = Sandbox::new("indicator");
    s.stub("systemctl", "exit 1");
    s.stub("gsettings", GSETTINGS);
    indicator_installed(&s);
    let env = [("XDG_DATA_HOME", s.dir.join("data"))];
    let env = [("XDG_DATA_HOME", env[0].1.to_str().unwrap())];
    let o = s.run(
        "desktop",
        &["apply", "/opt/it's mine/system-manager", "off", "off", "on"],
        &env,
    );
    assert_eq!(o.code, 0, "{}", o.events);
    let stored = std::fs::read_to_string(s.dir.join("gsettings")).unwrap();
    assert!(
        stored.contains("check-cmd\t\"\\\"/opt/it's mine/system-manager\\\" check\"\n"),
        "{stored}"
    );
    assert!(
        stored.contains("update-cmd\t\"\\\"/opt/it's mine/system-manager\\\" --window upgrade\"\n")
    );
    // GNOME keeps something else than it was given.
    s.stub("gsettings", r#"[ "$3" = get ] && echo "'other'"; exit 0"#);
    assert_eq!(
        s.run("desktop", &["apply", "/opt/sm", "off", "off", "on"], &env)
            .code,
        13
    );
}

#[test]
fn without_a_session_the_indicator_is_set_up_on_a_private_bus() {
    let s = Sandbox::new("bus");
    s.stub("systemctl", "exit 1");
    s.stub("gsettings", GSETTINGS);
    s.stub("dbus-run-session", r#"shift; exec "$@""#);
    indicator_installed(&s);
    let data = s.dir.join("data");
    let session = [("XDG_DATA_HOME", data.to_str().unwrap())];
    let o = s.run(
        "desktop",
        &["apply", "/opt/sm", "off", "off", "on"],
        &session,
    );
    assert!(
        o.code == 0 && !o.calls.contains("dbus-run-session"),
        "{}",
        o.calls
    );
    let chroot = [
        ("XDG_DATA_HOME", data.to_str().unwrap()),
        ("DBUS_SESSION_BUS_ADDRESS", ""),
    ];
    let o = s.run(
        "desktop",
        &["apply", "/opt/sm", "off", "off", "on"],
        &chroot,
    );
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(
        o.calls
            .contains("dbus-run-session -- gsettings --schemadir"),
        "{}",
        o.calls
    );
    let stored = std::fs::read_to_string(s.dir.join("gsettings")).unwrap();
    assert!(
        stored.contains("check-cmd\t'\"/opt/sm\" check'\n"),
        "{stored}"
    );
}

/// GNOME Shell installs the indicator, after asking the person, and takes it out again. A shell
/// that does not answer leaves it as it is.
#[test]
fn the_update_indicator_comes_and_goes_through_gnome_shell() {
    let s = Sandbox::new("extension");
    s.stub("busctl", r#"echo 's "successful"'"#);
    s.stub("gnome-extensions", "exit 0");
    s.stub("gsettings", "exit 0");
    let data = s.dir.join("data");
    let env = [("XDG_DATA_HOME", data.to_str().unwrap())];
    let o = s.run("desktop", &["extension-install"], &env);
    assert_eq!(o.code, 0, "{}", o.events);
    assert_eq!(
        o.calls,
        "busctl --user --timeout=300s call org.gnome.Shell /org/gnome/Shell org.gnome.Shell.Extensions InstallRemoteExtension s arch-update@RaphaelRochet\n"
    );
    for answer in [r#"echo 's "cancelled"'"#, "exit 1"] {
        s.stub("busctl", answer);
        assert_eq!(
            s.run("desktop", &["extension-install"], &env).code,
            11,
            "{answer}"
        );
    }

    let dir = indicator_installed(&s);
    let _ = std::fs::remove_file(s.dir.join("calls"));
    let o = s.run("desktop", &["extension-remove"], &env);
    assert_eq!(o.code, 0, "{}", o.events);
    let calls: Vec<&str> = o.calls.lines().collect();
    assert_eq!(
        calls,
        [
            &format!(
                "gsettings --schemadir {}/schemas reset-recursively org.gnome.shell.extensions.arch-update",
                dir.display()
            ),
            "gnome-extensions disable arch-update@RaphaelRochet",
            "gnome-extensions uninstall arch-update@RaphaelRochet",
        ]
    );
    s.stub(
        "gnome-extensions",
        r#"[ "$1" = uninstall ] && exit 2; exit 0"#,
    );
    assert_ne!(s.run("desktop", &["extension-remove"], &env).code, 0);
    assert!(dir.exists(), "nothing goes by hand");
    std::fs::remove_dir_all(&dir).unwrap();
    // Nothing installed, nothing to do.
    assert_eq!(s.run("desktop", &["extension-remove"], &env).code, 0);
}

/// The timer comes back as a notification stops waiting for its answer, so the next replaces it.
#[test]
fn the_timer_keeps_the_time_a_notification_waits() {
    let s = Sandbox::new("desktop-every");
    s.stub("systemctl", "exit 1");
    let data = s.dir.join("data");
    let env = [("XDG_DATA_HOME", data.to_str().unwrap())];
    let timer = s
        .dir
        .join("config/systemd/user/system-manager-notify.timer");
    for interval in ["hourly", "daily", "weekly"] {
        let o = s.run("desktop", &["apply", "/x", "off", interval, "off"], &env);
        assert_eq!(o.code, 0, "{}", o.events);
        let unit = std::fs::read_to_string(&timer).unwrap();
        let span = unit
            .lines()
            .find_map(|l| l.strip_prefix("OnUnitActiveSec="))
            .unwrap();
        let (n, unit) = span.split_at(span.len() - 1);
        let per = match unit {
            "h" => 3600,
            "d" => 24 * 3600,
            "w" => 7 * 24 * 3600,
            other => panic!("{other}"),
        };
        let settings = system_manager::settings::Settings {
            notify: Some(interval.into()),
            ..Default::default()
        };
        assert_eq!(settings.every().as_secs(), n.parse::<u64>().unwrap() * per);
    }
}

#[test]
fn the_menu_entry_and_the_timer_follow_on_and_off() {
    let s = Sandbox::new("desktop");
    // No user manager answers, as in an installer's chroot: files only, nothing started.
    s.stub("systemctl", "exit 1");
    let data = s.dir.join("data");
    let config = s.dir.join("config/systemd/user");
    let env = [("XDG_DATA_HOME", data.to_str().unwrap())];
    assert_eq!(
        s.run(
            "desktop",
            &[
                "apply",
                "/opt/sm with space/system-manager",
                "on",
                "hourly",
                "off"
            ],
            &env
        )
        .code,
        0
    );
    let entry = std::fs::read_to_string(data.join("applications/system-manager.desktop")).unwrap();
    assert!(
        entry.contains("Exec=\"/opt/sm with space/system-manager\" --window\n"),
        "{entry}"
    );
    assert!(entry.contains("Icon=system-manager\n"));
    let icon = std::fs::read_to_string(data.join("icons/hicolor/scalable/apps/system-manager.svg"))
        .unwrap();
    assert!(icon.starts_with("<?xml"));
    let symbolic = std::fs::read_to_string(
        data.join("icons/hicolor/symbolic/apps/system-manager-symbolic.svg"),
    )
    .unwrap();
    assert!(symbolic.starts_with("<?xml"));
    let service = std::fs::read_to_string(config.join("system-manager-notify.service")).unwrap();
    assert!(
        service.contains("ExecStart=\"/opt/sm with space/system-manager\" notify --new\n"),
        "{service}"
    );
    let timer = config.join("system-manager-notify.timer");
    assert!(
        std::fs::read_to_string(&timer)
            .unwrap()
            .contains("\nOnUnitActiveSec=1h\n")
    );
    let wants = config.join("timers.target.wants/system-manager-notify.timer");
    assert_eq!(
        std::fs::read_link(&wants).unwrap(),
        std::path::Path::new("../system-manager-notify.timer")
    );
    assert!(
        !s.run("desktop", &["apply", "/x", "on", "hourly", "off"], &env)
            .calls
            .contains("systemctl --user start")
    );
    assert_eq!(
        s.run("desktop", &["apply", "/x", "on", "weekly", "off"], &env)
            .code,
        0
    );
    assert!(
        std::fs::read_to_string(&timer)
            .unwrap()
            .contains("\nOnUnitActiveSec=1w\n")
    );
    assert_eq!(
        s.run("desktop", &["apply", "/x", "on", "often", "off"], &env)
            .code,
        1,
        "an interval the runtime never passes is a slip of the program"
    );

    assert_eq!(
        s.run("desktop", &["apply", "/opt/sm", "off", "off", "off"], &env)
            .code,
        0
    );
    assert!(!data.join("applications/system-manager.desktop").exists());
    assert!(
        !data
            .join("icons/hicolor/scalable/apps/system-manager.svg")
            .exists()
    );
    assert!(
        !data
            .join("icons/hicolor/symbolic/apps/system-manager-symbolic.svg")
            .exists()
    );
    assert!(!config.join("system-manager-notify.timer").exists());
    assert!(std::fs::symlink_metadata(&wants).is_err());

    // A path a menu entry cannot quote is refused before anything is written.
    assert_eq!(
        s.run(
            "desktop",
            &["apply", "/opt/50%/sm", "on", "off", "off"],
            &env
        )
        .code,
        10
    );
    assert!(!data.join("applications/system-manager.desktop").exists());
}

/// What a probe needs of the machine, so no package installed there counts.
const PROBE: [&str; 4] = ["bash", "mktemp", "rm", "timeout"];

/// A helper whose library is gone ends with 127 from the loader, as the shell does for a command
/// it does not find: it is there and broken, not missing.
#[test]
fn features_tell_working_missing_and_broken_apart() {
    let s = Sandbox::new("features");
    s.stub("paru", "exit 0");
    s.stub("yay", "exit 127");
    s.stub("pacman", "echo 'paru 1.0-1'");
    let path = s.only(&PROBE);
    let o = s.run(
        "features",
        &["probe", "paru", "yay", "reflector"],
        &[("PATH", &path)],
    );
    assert_eq!(o.out, "paru\tok\t1.0-1\nyay\tbroken\nreflector\tmissing\n");
}

#[test]
fn a_package_or_a_fact_without_its_function_fails_the_probe() {
    let s = Sandbox::new("features-unknown");
    for name in ["nothing", "@nothing"] {
        let o = s.run("features", &["probe", "paru", name], &[]);
        assert_eq!((o.code, o.out.as_str()), (1, ""), "{name}");
        assert!(
            o.events.starts_with("fail\t1\tfeatures.sh\t"),
            "{}",
            o.events
        );
    }
}

/// kdiff3 answers --version in a dialog, meld takes over half a second for it: both are only
/// looked up, their version still found.
#[test]
fn diff_tools_count_without_being_started() {
    let s = Sandbox::new("features-found");
    s.stub("kdiff3", "exit 1");
    s.stub("meld", "exit 1");
    s.stub(
        "pacman",
        r#"[ "$1 $3" = "-Q meld" ] && echo 'meld 3.24.1-1' || exit 1"#,
    );
    let path = s.only(&PROBE);
    let o = s.run(
        "features",
        &["probe", "kdiff3", "meld", "vim"],
        &[("PATH", &path)],
    );
    assert_eq!(o.out, "kdiff3\tok\t\nmeld\tok\t3.24.1-1\nvim\tmissing\n");
    assert!(
        !o.calls.contains("kdiff3 ") && !o.calls.contains("meld "),
        "{}",
        o.calls
    );
}

/// pacman names a package by what provides it, as paru-bin for paru: the version is still found.
#[test]
fn a_feature_provided_by_another_package_has_its_version() {
    let s = Sandbox::new("provided");
    s.stub("paru", "exit 0");
    s.stub("pacman", r#"shift 2; for p; do echo "$p-bin 2.0-1"; done"#);
    let o = s.run("features", &["probe", "paru"], &[]);
    assert_eq!(o.out, "paru\tok\t2.0-1\n");
    // Removed is the package that is installed for the name, as neovim-symlinks is for vim.
    s.stub(
        "pacman",
        r#"if [ "$1" = -Qq ]; then echo neovim-symlinks; fi"#,
    );
    let o = s.run("features", &["remove", "vim"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(
        o.calls.ends_with("pacman -Rns -- neovim-symlinks\n"),
        "{}",
        o.calls
    );
}

/// A -bin helper links the libalpm of its build and breaks at pacman's next soname, so the
/// helper is built from source; a helper installed elsewhere may be any of its packages.
#[test]
fn an_aur_helper_is_built_from_source_and_removed_by_its_owner() {
    let s = Sandbox::new("helper");
    s.stub(
        "pacman",
        r#"if [ "$1" = -Qqo ]; then echo "${3##*/}-bin"; fi"#,
    );
    s.stub("paru", "");
    s.stub("curl", "");
    s.stub("tar", r#"mkdir -p "$4/paru""#);
    s.stub(
        "makepkg",
        r#"echo "in ${PWD##*/}" >>"$(dirname "$0")/../calls""#,
    );
    let o = s.run("features", &["install", "paru"], &[]);
    assert_eq!(o.code, 0, "{}{}", o.events, o.calls);
    assert!(o.calls.contains("/snapshot/paru.tar.gz\n"), "{}", o.calls);
    assert!(
        o.calls
            .contains("makepkg --syncdeps --install --rmdeps --noconfirm\nin paru\n"),
        "{}",
        o.calls
    );
    let o = s.run("features", &["remove", "paru"], &[]);
    assert_eq!(o.code, 0, "{}{}", o.events, o.calls);
    let owner = format!("pacman -Qqo -- {}\n", s.dir.join("bin/paru").display());
    assert!(
        o.calls.contains(&owner),
        "the command, not ./paru: {}",
        o.calls
    );
    assert!(
        o.calls.ends_with("pacman -Rns -- paru-bin\n"),
        "{}",
        o.calls
    );
}

/// The plan counts a package without its signature, and the run leaves the choice to paccache,
/// asked as the plan asked it.
#[test]
fn the_cache_is_trimmed_by_paccache_as_planned() {
    let s = Sandbox::new("cleanup-sig");
    let cache = s.dir.join("pkg");
    std::fs::create_dir_all(&cache).unwrap();
    let package = "foo-1.0-1-x86_64.pkg.tar.zst";
    for f in [package.to_string(), format!("{package}.sig")] {
        std::fs::write(cache.join(f), "12345").unwrap();
    }
    s.stub(
        "pacman-conf",
        &format!(
            r#"case "$1" in CacheDir) echo '{}/' ;; DBPath) echo /var/lib/pacman/ ;; esac"#,
            cache.display()
        ),
    );
    s.stub(
        "paccache",
        &format!(
            "echo '==> Candidate packages:'; echo '{0}/{package}'; echo '{0}/{package}.sig'; echo",
            cache.display()
        ),
    );
    s.stub(
        "pacman",
        r#"case "$1" in -Qdtq) exit 1 ;; *) exec /usr/bin/pacman "$@" ;; esac"#,
    );
    let o = s.run("cleanup", &["plan"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert_eq!(
        o.out.matches("cache\t").count(),
        1,
        "a signature is no package of its own: {}",
        o.out
    );
    let o = s.run("cleanup", &["run", "cache"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    let trims: Vec<&str> = o.calls.lines().filter(|l| l.starts_with("sudo ")).collect();
    let dir = format!("--cachedir={}", cache.display());
    assert_eq!(
        trims,
        [
            format!("sudo paccache --remove {dir} --keep 3"),
            format!("sudo paccache --remove {dir} --uninstalled --keep 0")
        ]
    );
    // pacman passes over a cache that is missing, so the plan and the run do too.
    s.stub(
        "pacman-conf",
        &format!(
            r#"case "$1" in CacheDir) echo '{}/'; echo /nowhere/pkg/ ;; DBPath) echo /var/lib/pacman/ ;; esac"#,
            cache.display()
        ),
    );
    s.stub(
        "paccache",
        &format!(
            r#"case "$*" in *nowhere*) exit 1 ;; esac; echo '==> Candidate packages:'; echo '{}/{package}'; echo"#,
            cache.display()
        ),
    );
    let o = s.run("cleanup", &["plan"], &[]);
    assert_eq!(
        (o.code, o.out.matches("cache\t").count()),
        (0, 1),
        "{}",
        o.events
    );
}

// The read-only scripts on the real pacman, whose output the parsers are written against.

#[test]
fn reads_the_real_installed_packages() {
    let all = packages::parse_installed(&query(op::PACKAGES_INSTALLED, &[]).unwrap());
    let pacman = all
        .iter()
        .find(|p| p.name == "pacman")
        .expect("pacman is installed");
    assert!(pacman.explicit || !pacman.version.is_empty());
}

#[test]
fn reads_real_search_results_and_details() {
    let found = packages::parse_search(&query(op::PACKAGES_SEARCH, &["^pacman$"]).unwrap());
    assert!(
        found
            .iter()
            .any(|f| f.repo == "core" && f.name == "pacman" && f.installed),
        "{found:?}"
    );
    let info = packages::parse_info(&query(op::PACKAGES_INFO, &["local", "pacman"]).unwrap());
    assert_eq!(packages::field(&info, "Name"), Some("pacman"));
    assert!(packages::field(&info, "Install Reason").is_some());
}

#[test]
fn reads_the_real_system_state() {
    let s = System::parse(&query(op::SYSTEM_STATE, &[]).unwrap());
    assert!(!s.hostname.is_empty());
    assert!(!s.kernel.is_empty() && !s.pacman.is_empty());
    assert!(s.booted.is_some());
}

#[test]
fn the_old_manager_is_read_then_cleared_away_and_leaves_the_dock_to_its_successor() {
    let s = Sandbox::new("migrate");
    let home = s.dir.join("arch-os");
    std::fs::create_dir_all(home.join("bin/gum")).unwrap();
    std::fs::create_dir_all(home.join("config")).unwrap();
    std::fs::create_dir_all(home.join("database")).unwrap();
    std::fs::write(
        home.join("config/settings.conf"),
        "AUTOSTART_NOTIFY=false                # Enable update notify\nAUR_MANGER_REPO=yay-bin   # helper\n",
    )
    .unwrap();
    std::fs::write(home.join("settings.yaml"), "theme: nord\n").unwrap();
    let autostart = s.dir.join("config/autostart");
    std::fs::create_dir_all(&autostart).unwrap();
    std::fs::write(
        autostart.join("arch-os.desktop"),
        "[Desktop Entry]\nExec=bash -c 'sleep 60 && /usr/bin/arch-os notify'\n",
    )
    .unwrap();
    std::fs::write(autostart.join("other.desktop"), "[Desktop Entry]\n").unwrap();
    let h = home.to_str().unwrap();

    let o = s.run("migrate", &["read", h], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    let left: Vec<&str> = o.out.lines().filter(|l| l.starts_with("left\t")).collect();
    assert_eq!(left.len(), 4, "{}", o.out);
    assert!(o.out.contains("notify\tfalse\n") && o.out.contains("aur-helper\tyay\n"));

    s.stub(
        "gsettings",
        r#"store="${HOME}/favorites"
[ -f "$store" ] || echo "['firefox.desktop', 'arch-os.desktop']" >"$store"
case "$1" in get) cat "$store" ;; set) echo "$4" >"$store" ;; esac"#,
    );
    let o = s.run("migrate", &["clean", h], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    for gone in ["bin", "database", "config"] {
        assert!(!home.join(gone).exists(), "{gone} is left");
    }
    assert!(home.join("settings.yaml").exists());
    assert!(!autostart.join("arch-os.desktop").exists());
    assert!(autostart.join("other.desktop").exists());
    assert_eq!(
        std::fs::read_to_string(s.dir.join("favorites")).unwrap(),
        "['firefox.desktop', 'system-manager.desktop']\n"
    );
    assert_eq!(s.run("migrate", &["read", h], &[]).out, "");

    // GNOME keeps the old dock.
    std::fs::write(s.dir.join("favorites"), "['arch-os.desktop']\n").unwrap();
    s.stub(
        "gsettings",
        r#"[ "$1" = get ] && echo "['arch-os.desktop']"; exit 0"#,
    );
    assert_eq!(s.run("migrate", &["clean", h], &[]).code, 10);
}

/// The news cache of 2.3 and earlier goes once, with the copies an end cut short, and its folder
/// only where nothing else lies in it.
#[test]
fn the_news_cache_of_earlier_versions_is_cleared_away() {
    let s = Sandbox::new("migrate-cache");
    s.absent("gsettings");
    let home = s.dir.join("arch-os");
    let cache = home.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    for file in ["news.xml", "news.4711.new"] {
        std::fs::write(cache.join(file), "<rss/>").unwrap();
    }
    std::fs::write(home.join("news.json"), "[]").unwrap();
    let h = home.to_str().unwrap();
    let o = s.run("migrate", &["read", h], &[]);
    assert_eq!(o.out, format!("left\t{h}/cache/news.xml\n"), "{}", o.err);
    assert_eq!(s.run("migrate", &["clean", h], &[]).code, 0);
    assert!(!cache.exists() && home.join("news.json").exists());
    assert_eq!(s.run("migrate", &["read", h], &[]).out, "");

    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("news.xml"), "<rss/>").unwrap();
    std::fs::write(cache.join("own"), "").unwrap();
    assert_eq!(s.run("migrate", &["clean", h], &[]).code, 0);
    assert!(!cache.join("news.xml").exists() && cache.join("own").exists());
}

/// A release's push to the AUR, against a repository standing in for it that holds a file the
/// release no longer has.
#[test]
fn a_release_replaces_what_the_aur_has() {
    let dir = std::env::temp_dir().join(format!("sm-aur-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("seed")).unwrap();
    let remote = dir.join("aur/arch-os-manager.git");
    let sh = |script: &str| {
        let out = Command::new("bash")
            .arg("-c")
            .arg(script)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env("DIR", &dir)
            .env("REMOTE", &remote)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_COUNT", "1")
            .env(
                "GIT_CONFIG_KEY_0",
                format!("url.file://{}/aur/.insteadOf", dir.display()),
            )
            .env("GIT_CONFIG_VALUE_0", "ssh://aur@aur.archlinux.org/")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{script}\n{text}");
        text
    };
    sh(r#"set -e
        git init -q --bare --initial-branch=master "$REMOTE"
        cd "$DIR/seed" && git init -q --initial-branch=master
        touch PKGBUILD arch-os.desktop && git add -A
        git -c user.name=old -c user.email=old@example.org commit -q -m 1.9.1
        git push -q "$REMOTE" master"#);
    sh(r#"tools/aur.sh stamp 2.0.0 LICENSE "$DIR/stamped" && tools/aur.sh push "$DIR/stamped""#);
    let tree = sh(r#"git -C "$REMOTE" ls-tree --name-only master"#);
    assert_eq!(tree, ".SRCINFO\nPKGBUILD\narch-os-manager.install\n");
    let commit = sh(r#"git -C "$REMOTE" log -1 --format='%an <%ae> %s' master"#);
    assert_eq!(commit, "murkl <murkl@users.noreply.github.com> 2.0.0\n");
    assert!(sh(r#"tools/aur.sh push "$DIR/stamped""#).contains("there already"));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A release built as root, as in CI, gets what the package needs before makepkg, which builds
/// nothing without it, as a helper installs it first. The build runs on a copy, ends with all it
/// started, and gives back its package alone, never a link.
#[test]
fn a_release_is_built_once_its_dependencies_are_there() {
    let s = Sandbox::new("aur-build");
    s.stub("id", "echo 0");
    s.stub(
        "curl",
        r#"while [ "$1" != -o ]; do shift; done; echo tarball >"$2""#,
    );
    for command in ["pacman", "useradd", "chown", "pkill"] {
        s.stub(command, "");
    }
    // Only the read-back runs, as the user the test has. The build leaves a package and a link.
    s.stub(
        "runuser",
        r#"case "$*" in
*--printsrcinfo*) ;;
*)
    echo package >arch-os-manager-2.0.0-1-x86_64.pkg.tar.zst
    ln -s /etc/hostname arch-os-manager-2.0.0-2-x86_64.pkg.tar.zst
    exit 0
    ;;
esac
if [ "$(/usr/bin/id -u)" -eq 0 ]; then exec /usr/bin/runuser "$@"; fi
while [ "$1" != -- ]; do shift; done
shift
exec "$@""#,
    );
    let built = s.dir.join("built");
    let out = Command::new("tools/aur.sh")
        .args(["build", "2.0.0", built.to_str().unwrap()])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("PATH", format!("{}:/usr/bin", s.dir.join("bin").display()))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let calls = std::fs::read_to_string(s.dir.join("calls")).unwrap();
    let srcinfo = std::fs::read_to_string(built.join(".SRCINFO")).unwrap();
    let needed: Vec<&str> = srcinfo
        .lines()
        .filter_map(|l| {
            l.strip_prefix("\tdepends = ")
                .or_else(|| l.strip_prefix("\tmakedepends = "))
        })
        .collect();
    assert!(needed.contains(&"pacman-contrib") && needed.contains(&"cargo"));
    let install = format!("pacman -S --needed --noconfirm -- {}\n", needed.join(" "));
    let installed = calls.find(&install);
    assert!(
        installed.is_some() && installed < calls.find("runuser -u builder"),
        "{calls}"
    );
    assert!(calls.find("runuser -u builder") < calls.find("pkill -KILL -u builder"));
    assert!(
        built
            .join("arch-os-manager-2.0.0-1-x86_64.pkg.tar.zst")
            .is_file()
    );
    let link = built.join("arch-os-manager-2.0.0-2-x86_64.pkg.tar.zst");
    assert!(link.symlink_metadata().is_err(), "a link stays behind");
}

#[test]
fn the_aur_tool_runs_only_its_own_commands() {
    let out = Command::new("tools/aur.sh")
        .arg("rm")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("usage: "));
}

#[test]
fn the_icon_outdates_a_cache_another_program_left_in_the_theme() {
    let s = Sandbox::new("icon-cache");
    s.stub("systemctl", "exit 1");
    let data = s.dir.join("data");
    let env = [("XDG_DATA_HOME", data.to_str().unwrap())];
    // GTK trusts the cache while the theme is not newer than it, and a file
    // two levels down leaves the theme's time alone.
    let theme = data.join("icons/hicolor");
    std::fs::create_dir_all(theme.join("scalable/apps")).unwrap();
    let cache = theme.join("icon-theme.cache");
    std::fs::write(&cache, "").unwrap();
    let cached = std::fs::metadata(&cache).unwrap().modified().unwrap();
    let age = |older: bool| {
        let when = if older {
            cached - std::time::Duration::from_secs(60)
        } else {
            std::fs::metadata(&theme).unwrap().modified().unwrap()
        };
        std::fs::File::open(&theme)
            .unwrap()
            .set_modified(when)
            .unwrap();
        when
    };
    age(true);
    assert_eq!(
        s.run("desktop", &["apply", "/x", "on", "off", "off"], &env)
            .code,
        0
    );
    assert!(age(false) >= cached);

    // A start that changes nothing leaves the theme alone.
    let old = age(true);
    assert_eq!(
        s.run("desktop", &["apply", "/x", "on", "off", "off"], &env)
            .code,
        0
    );
    assert_eq!(age(false), old);

    age(true);
    assert_eq!(
        s.run("desktop", &["apply", "/x", "off", "off", "off"], &env)
            .code,
        0
    );
    assert!(age(false) >= cached);
}

#[test]
fn packages_reach_the_aur_through_its_interface_a_hundred_names_at_a_time() {
    let s = Sandbox::new("aur-info");
    s.stub("curl", r#"echo '{"resultcount":0,"results":[]}'"#);
    let names: Vec<String> = (0..150).map(|i| format!("p{i}")).collect();
    let mut args = vec!["aur-info"];
    args.extend(names.iter().map(String::as_str));
    let o = s.run("packages", &args, &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    let requests: Vec<&str> = o.calls.lines().filter(|l| l.starts_with("curl")).collect();
    assert_eq!(requests.len(), 2, "{}", o.calls);
    assert_eq!(requests[0].matches("arg[]=").count(), 100);
    assert!(requests[1].contains("arg[]=p149") && requests[1].matches("arg[]=").count() == 50);
    assert!(
        requests.iter().all(|r| r.contains("--proto =https")),
        "through fetch"
    );
    assert_eq!(o.out.lines().filter(|l| !l.is_empty()).count(), 2);

    let o = s.run("packages", &["aur-search", "foo bar"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(o.calls.contains("arg=foo bar"), "{}", o.calls);
    s.stub("curl", "exit 22");
    for args in [
        &["aur-search", "x"][..],
        &["aur-info", "x"],
        &["pkgbuild", "x"],
    ] {
        assert_eq!(s.run("packages", args, &[]).code, 10, "{args:?}");
    }
}

#[test]
fn packages_install_remove_and_go_back_through_pacman_or_the_helper() {
    let s = Sandbox::new("packages-change");
    s.stub("pacman", "exit 0");
    s.stub("paru", "exit 0");
    let runs: [(&[&str], &str); 4] = [
        (
            &["install", "repo", "a", "b"],
            "pacman -S --needed -- a b\n",
        ),
        (&["install", "aur", "c"], "paru --skipreview -S -- aur/c\n"),
        (&["remove", "a", "b"], "pacman -Rns -- a b\n"),
        (
            &[
                "downgrade",
                "/var/cache/pacman/pkg/a-1-1-x86_64.pkg.tar.zst",
            ],
            "pacman -U -- /var/cache/pacman/pkg/a-1-1-x86_64.pkg.tar.zst\n",
        ),
    ];
    for (args, call) in runs {
        let o = s.run("packages", args, &[("SM_AUR", "paru")]);
        assert_eq!(o.code, 0, "{args:?}: {}", o.events);
        assert!(o.calls.ends_with(call), "{args:?}: {}", o.calls);
    }
    let o = s.run("packages", &["info", "sync", "extra/a"], &[]);
    assert!(o.calls.ends_with("pacman -Si -- extra/a\n"), "{}", o.calls);
    s.stub("pacman", "exit 1");
    assert_eq!(s.run("packages", &["info", "local", "gone"], &[]).code, 11);
    // pacman -Q answers for a name with the package that provides it, which is not installed
    // under that name.
    s.stub(
        "pacman",
        r#"case "$1" in -Qq) echo neovim-symlinks ;; -Qi) echo "Name : neovim-symlinks" ;; esac"#,
    );
    assert_eq!(s.run("packages", &["info", "local", "vim"], &[]).code, 11);
    let o = s.run("packages", &["info", "local", "neovim-symlinks"], &[]);
    assert_eq!((o.code, o.out.as_str()), (0, "Name : neovim-symlinks\n"));
}

/// The helper never reviews, as the interface shows the PKGBUILDs before. In verbose output it
/// answers on the terminal, which the runtime is told to show while it runs, also when it fails.
#[test]
fn the_aur_helper_skips_its_review_and_asks_on_the_terminal_only_in_verbose_output() {
    let s = Sandbox::new("aur-review");
    s.stub("pacman", "exit 0");
    for (helper, skip) in [
        ("paru", "--skipreview"),
        (
            "yay",
            "--answerclean None --answerdiff None --answeredit None",
        ),
    ] {
        s.stub(helper, "exit 0");
        let call = format!("{helper} {skip} -S -- aur/c\n");
        let handed = "terminal\ton\nterminal\toff\n";
        for (terminal, events) in [("off", ""), ("on", handed)] {
            let env = [("SM_AUR", helper), ("SM_TERMINAL", terminal)];
            let o = s.run("packages", &["install", "aur", "c"], &env);
            assert_eq!(o.code, 0, "{helper} {terminal}: {}", o.events);
            assert!(o.calls.ends_with(&call), "{helper} {terminal}: {}", o.calls);
            let handing: String = o
                .events
                .lines()
                .filter(|l| l.starts_with("terminal\t"))
                .map(|l| format!("{l}\n"))
                .collect();
            assert_eq!(handing, events, "{helper} {terminal}");
        }
        s.stub(helper, "exit 7");
        let env = [("SM_AUR", helper), ("SM_TERMINAL", "on")];
        let o = s.run("packages", &["install", "aur", "c"], &env);
        assert_eq!(o.code, 1, "{helper}: {}", o.events);
        assert!(
            o.events.starts_with(handed) && o.events.contains("fail\t7\tpackages.sh\t"),
            "{helper}: {}",
            o.events
        );
    }
}

/// An edited PKGBUILD is built from the snapshot with the text given, what it misses first through
/// the helper, and the helper leaves its packages out, not running where nothing is left. Of the
/// packages its base builds, those asked for or installed go in, as the helper takes them.
#[test]
fn an_edited_pkgbuild_is_built_as_edited_and_the_helper_leaves_it_out() {
    let s = Sandbox::new("aur-edited");
    let fixture = s.dir.join("fixture/foo");
    std::fs::create_dir_all(&fixture).unwrap();
    std::fs::write(fixture.join("PKGBUILD"), "pkgname=foo\n").unwrap();
    s.stub(
        "curl",
        &format!(
            "tar -czf - -C '{}' foo",
            fixture.parent().unwrap().display()
        ),
    );
    let built = s.dir.join("built");
    s.stub(
        "makepkg",
        &format!(
            r#"case "$1" in
--printsrcinfo) printf 'pkgbase = foo\n\tdepends = bar>=2\n\tmakedepends = cargo\npkgname = foo\npkgname = foo-doc\n' ;;
--packagelist) printf '/out/%s-1.0-1-any.pkg.tar.zst\n' foo foo-doc foo-debug ;;
*) cat PKGBUILD >'{}' ;;
esac"#,
            built.display()
        ),
    );
    let pacman = |installed: &str| {
        let body = format!(
            r#"case "$1" in -T) echo 'bar>=2'; exit 127 ;; -Qq) printf '%s\n' {installed} ;; esac"#
        );
        s.stub("pacman", &body);
    };
    pacman("bash");
    s.stub("paru", "exit 0");
    let run = |args: &[&str]| {
        let _ = std::fs::remove_file(s.dir.join("calls"));
        let o = s.run("packages", args, &[("SM_AUR", "paru")]);
        assert_eq!(o.code, 0, "{}", o.events);
        let calls: Vec<String> = o
            .calls
            .lines()
            .filter(|l| !l.starts_with("sudo") && !l.starts_with("curl") && !l.contains("-Qu"))
            .map(str::to_string)
            .collect();
        calls
    };
    let edited = [
        "install",
        "--pkgbuild",
        "foo",
        "pkgname=foo\nedited\n",
        "aur",
    ];
    let calls = run(&[&edited[..], &["foo", "other"]].concat());
    assert_eq!(
        std::fs::read_to_string(&built).unwrap(),
        "pkgname=foo\nedited\n"
    );
    assert_eq!(
        calls,
        [
            "makepkg --printsrcinfo",
            "pacman -T -- bar>=2 cargo",
            "paru --skipreview -S --asdeps --needed -- bar",
            "makepkg --syncdeps --noconfirm",
            "makepkg --packagelist",
            "pacman -Qq",
            "pacman -U --noconfirm -- /out/foo-1.0-1-any.pkg.tar.zst",
            "paru --skipreview -S -- aur/other",
        ]
    );
    // One of its packages that is installed is updated along, and nothing is left for the helper.
    pacman("bash foo-doc");
    let calls = run(&[&edited[..], &["foo"]].concat());
    assert_eq!(
        calls[6..],
        [
            "pacman -U --noconfirm -- /out/foo-1.0-1-any.pkg.tar.zst /out/foo-doc-1.0-1-any.pkg.tar.zst"
        ]
    );
    // Built only for what was asked for, its packages go in as dependencies.
    pacman("bash");
    let calls = run(&[&edited[..], &["other"]].concat());
    assert_eq!(
        calls[6..],
        [
            "pacman -U --asdeps --noconfirm -- /out/foo-1.0-1-any.pkg.tar.zst /out/foo-doc-1.0-1-any.pkg.tar.zst",
            "paru --skipreview -S -- aur/other",
        ]
    );
    s.stub("curl", "exit 22");
    let args = [&edited[..], &["foo"]].concat();
    assert_ne!(s.run("packages", &args, &[("SM_AUR", "paru")]).code, 0);
}

/// An update builds the AUR packages reviewed, without them all the helper finds.
#[test]
fn an_update_builds_the_aur_packages_given() {
    let s = Sandbox::new("upgrade-reviewed");
    s.stub("pacman", "exit 0");
    s.stub("paru", "exit 0");
    let o = s.run(
        "upgrade",
        &["run", "--reviewed", "a", "b"],
        &[("SM_AUR", "paru")],
    );
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(
        o.calls.ends_with("paru --skipreview -S -- aur/a aur/b\n"),
        "{}",
        o.calls
    );
    let o = s.run("upgrade", &["aur"], &[("SM_AUR", "paru")]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(o.calls.ends_with("paru -Qua\n"), "{}", o.calls);
}

/// A review that showed nothing builds nothing, whatever the helper would find by then, and an
/// AUR out of reach is still told.
#[test]
fn an_update_reviewed_builds_nothing_that_was_not_shown() {
    let s = Sandbox::new("upgrade-reviewed-none");
    s.stub("pacman", "exit 0");
    s.stub("paru", "exit 0");
    let o = s.run("upgrade", &["run", "--reviewed"], &[("SM_AUR", "paru")]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(!o.calls.contains("paru --skipreview"), "{}", o.calls);
    assert_eq!(o.events, "step\trepo\n");
    let o = s.run(
        "upgrade",
        &["run", "--reviewed", "a"],
        &[("SM_AUR", "paru")],
    );
    assert!(
        o.calls.ends_with("paru --skipreview -S -- aur/a\n"),
        "{}",
        o.calls
    );
    s.stub("paru", "echo 'error: dns error' >&2; exit 1");
    let o = s.run("upgrade", &["run", "--reviewed"], &[("SM_AUR", "paru")]);
    assert_eq!(o.code, 13, "{}", o.events);
}

/// pacman -T names what is not installed, pacman -S finds the rest in a repository, a provider
/// included, and what is left only the AUR can have.
#[test]
fn unmet_dependencies_are_neither_installed_nor_in_a_repository() {
    let s = Sandbox::new("packages-unmet");
    s.stub(
        "pacman",
        r#"case "$1" in
-T) printf '%s\n' 'b>=2' c; exit 127 ;;
-Sddp) [ "$6" = 'b>=2' ] ;;
esac"#,
    );
    let o = s.run("packages", &["unmet", "a", "b>=2", "c"], &[]);
    assert_eq!((o.code, o.out.as_str()), (0, "c\n"), "{}", o.events);
    s.stub("pacman", "exit 0");
    let o = s.run("packages", &["unmet", "a"], &[]);
    assert_eq!((o.code, o.out.as_str()), (0, ""), "{}", o.events);
    s.stub("pacman", "exit 1");
    assert_eq!(s.run("packages", &["unmet", "a"], &[]).code, 1);
}

#[test]
fn a_change_installs_first_and_removes_only_what_is_still_there_by_its_own_name() {
    let s = Sandbox::new("packages-swap");
    // After the installs b is gone, and sh is only what bash provides.
    s.stub(
        "pacman",
        r#"if [ "$1" = -Qq ]; then printf '%s\n' a bash; fi"#,
    );
    s.stub("paru", "exit 0");
    let args = [
        "change",
        "repo:extra/x",
        "aur:y",
        "remove:a",
        "remove:b",
        "remove:sh",
    ];
    let o = s.run("packages", &args, &[("SM_AUR", "paru")]);
    assert_eq!(o.code, 0, "{}", o.events);
    let calls: Vec<&str> = o
        .calls
        .lines()
        .filter(|l| !l.starts_with("sudo "))
        .collect();
    assert_eq!(
        calls,
        [
            "pacman -Qu",
            "pacman -S --needed -- extra/x",
            "paru --skipreview -S -- aur/y",
            "pacman -Qq",
            "pacman -Rns -- a",
        ]
    );
    let o = s.run("packages", &["change", "repo:extra/x", "remove:b"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(o.calls.ends_with("pacman -Qq\n"), "{}", o.calls);
}

/// An account database or sudoers is only merged, never replaced.
#[test]
fn an_account_file_is_never_replaced() {
    let s = Sandbox::new("pacnew-accounts");
    let files = [
        "/etc/passwd.pacnew",
        "/etc/group.pacnew",
        "/etc/shadow.pacnew",
        "/etc/gshadow.pacsave",
        "/etc/sudoers.pacnew",
    ];
    s.stub("pacdiff", &format!("printf '%s\\n' {}", files.join(" ")));
    for file in files {
        let o = s.run("pacnew", &["take", file], &[]);
        assert_eq!(o.code, 14, "{file}");
        assert!(!o.calls.contains("mv "), "{}", o.calls);
    }
}

/// A configuration kept as a link, as stow keeps it, becomes a file with the mode of what it
/// pointed to, never with the 777 of the link.
#[test]
fn a_merge_over_a_link_keeps_the_mode_of_its_target() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new("pacnew-link");
    s.stub("snapper", "exit 0");
    s.stub("meld", r#"echo merged >"$1""#);
    let etc = s.dir.join("etc");
    std::fs::create_dir_all(&etc).unwrap();
    let real = s.dir.join("real.conf");
    let (link, new) = (etc.join("foo.conf"), etc.join("foo.conf.pacnew"));
    std::fs::write(&real, "a=1\n").unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    std::fs::write(&new, "a=2\n").unwrap();
    s.stub("pacdiff", &format!("echo '{}'", new.display()));
    let o = s.run(
        "pacnew",
        &["merge", new.to_str().unwrap()],
        &[("SM_DIFF", "meld")],
    );
    assert_eq!(o.code, 0, "{}", o.events);
    assert_eq!(std::fs::read_to_string(&link).unwrap(), "merged\n");
    let mode = std::fs::metadata(&link).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o644);
}

/// Each diff tool saves the merge on the left, vim on the terminal handed over to the person.
/// Without one nothing changes.
#[test]
fn each_diff_tool_saves_the_merge_on_the_left() {
    let s = Sandbox::new("pacnew-tools");
    s.stub("snapper", "exit 0");
    let etc = s.dir.join("etc");
    std::fs::create_dir_all(&etc).unwrap();
    let (current, new) = (etc.join("foo.conf"), etc.join("foo.conf.pacnew"));
    let file = new.to_str().unwrap();
    s.stub("pacdiff", &format!("echo '{file}'"));
    s.stub("meld", r#"echo meld >"$1""#);
    s.stub("kdiff3", r#"[ "$3" = -o ] && echo kdiff3 >"$4""#);
    s.stub("vim", r#"[ "$1" = -d ] && echo vim >"$2""#);
    for tool in ["meld", "kdiff3", "vim"] {
        std::fs::write(&current, "a=1\n").unwrap();
        std::fs::write(&new, "a=2\n").unwrap();
        let o = s.run("pacnew", &["merge", file], &[("SM_DIFF", tool)]);
        assert_eq!(o.code, 0, "{tool}: {}{}", o.events, o.err);
        assert_eq!(
            std::fs::read_to_string(&current).unwrap(),
            format!("{tool}\n")
        );
        let handed = o.events.contains("terminal\ton\n") && o.events.contains("terminal\toff\n");
        assert_eq!(handed, tool == "vim", "{tool}: {}", o.events);
    }
    std::fs::write(&new, "a=2\n").unwrap();
    s.stub("vim", "exit 1");
    let o = s.run("pacnew", &["merge", file], &[("SM_DIFF", "vim")]);
    assert_eq!(o.code, 1);
    assert!(
        o.events.contains("terminal\toff\n"),
        "taken back: {}",
        o.events
    );
    let before = o.calls.len();
    let o = s.run("pacnew", &["merge", file], &[]);
    assert_eq!(o.code, 15);
    let calls = &o.calls[before..];
    assert!(new.exists() && !calls.contains("snapper"), "{calls}");
}

#[test]
fn a_configuration_update_is_compared_kept_or_merged_where_meld_saved() {
    let s = Sandbox::new("pacnew-merge");
    // Where this machine keeps snapshots, none is taken of the sandbox.
    s.stub("snapper", "exit 0");
    let etc = s.dir.join("etc");
    std::fs::create_dir_all(etc.join("sudoers.d")).unwrap();
    let (current, new) = (etc.join("foo.conf"), etc.join("foo.conf.pacnew"));
    std::fs::write(&current, "a=1\n").unwrap();
    std::fs::write(&new, "a=2\n").unwrap();
    let path = |p: &std::path::Path| p.to_str().unwrap().to_string();
    s.stub(
        "pacdiff",
        &format!(
            "find '{}' -name '*.pacnew' -o -name '*.pacsave*' -o -name '*.pacorig'",
            etc.display()
        ),
    );

    let o = s.run("pacnew", &["diff", &path(&new)], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(o.out.contains("-a=1\n+a=2\n"), "{}", o.out);
    let gone = path(&etc.join("gone.conf.pacnew"));
    assert_eq!(s.run("pacnew", &["diff", &gone], &[]).code, 10);
    // A configuration that is gone compares to nothing, and nothing merges into it.
    let saved = etc.join("old.conf.pacsave");
    std::fs::write(&saved, "b=1\n").unwrap();
    let o = s.run("pacnew", &["diff", &path(&saved)], &[]);
    assert!(o.code == 0 && o.out.contains("+b=1\n"), "{}", o.out);
    assert_eq!(s.run("pacnew", &["merge", &path(&saved)], &[]).code, 10);
    std::fs::remove_file(&saved).unwrap();

    // Meld closed without a change: nothing happens.
    s.stub("meld", "exit 0");
    let o = s.run("pacnew", &["merge", &path(&new)], &[("SM_DIFF", "meld")]);
    assert_eq!(o.code, 12, "{}{}", o.events, o.calls);
    assert!(new.exists());
    assert!(!o.calls.contains("snapper"), "no snapshot of nothing");
    // Saved on the left: that goes into the configuration, and the update is done.
    s.stub("meld", r#"echo merged >"$1""#);
    let o = s.run("pacnew", &["merge", &path(&new)], &[("SM_DIFF", "meld")]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert_eq!(std::fs::read_to_string(&current).unwrap(), "merged\n");
    assert!(!new.exists());
    assert!(o.calls.contains("meld "), "{}", o.calls);
    assert!(
        o.calls.contains(&format!(
            "sudo stat -L -c %a %u %g -- {}\n",
            current.display()
        )),
        "a folder closed to the user still tells owner and mode: {}",
        o.calls
    );

    // A sudoers that does not parse never replaces the one that does.
    let (sudoers, update) = (
        etc.join("sudoers.d/wheel"),
        etc.join("sudoers.d/wheel.pacnew"),
    );
    std::fs::write(&sudoers, "%wheel ALL=(ALL:ALL) ALL\n").unwrap();
    std::fs::write(&update, "x\n").unwrap();
    s.stub("visudo", "exit 1");
    let o = s.run("pacnew", &["merge", &path(&update)], &[("SM_DIFF", "meld")]);
    assert_eq!(o.code, 13);
    assert_eq!(
        std::fs::read_to_string(&sudoers).unwrap(),
        "%wheel ALL=(ALL:ALL) ALL\n"
    );

    let o = s.run("pacnew", &["keep", &path(&update)], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(!update.exists() && sudoers.exists());
    for odd in ["foo.conf.pacsave.1", "foo.conf.pacorig"] {
        let file = etc.join(odd);
        std::fs::write(&file, "").unwrap();
        assert_eq!(
            s.run("pacnew", &["keep", &path(&file)], &[]).code,
            0,
            "{odd}"
        );
    }
    assert_eq!(s.run("pacnew", &["keep", &path(&current)], &[]).code, 11);
}

/// A service changes only as the page offers it, for the system as root, for the user without.
#[test]
fn a_service_changes_only_by_the_verbs_offered() {
    let s = Sandbox::new("services-verbs");
    s.stub("systemctl", "exit 0");
    for verb in ["start", "stop", "restart", "enable", "disable"] {
        let o = s.run("services", &["system", verb, "foo.service"], &[]);
        assert_eq!(o.code, 0, "{verb}: {}", o.events);
        assert!(
            o.calls.ends_with(&format!(
                "sudo systemctl {verb} -- foo.service\nsystemctl {verb} -- foo.service\n"
            )),
            "{verb}: {}",
            o.calls
        );
    }
    let _ = std::fs::remove_file(s.dir.join("calls"));
    for (scope, verb) in [("system", "mask"), ("user", "isolate"), ("system", "--now")] {
        let o = s.run("services", &[scope, verb, "foo.service"], &[]);
        assert_eq!(o.code, 1, "{scope} {verb}");
    }
    assert_eq!(
        std::fs::read_to_string(s.dir.join("calls")).unwrap_or_default(),
        ""
    );
    let o = s.run("services", &["user", "restart", "bar.service"], &[]);
    assert!(
        o.calls
            .ends_with("systemctl --user restart -- bar.service\n"),
        "{}",
        o.calls
    );
}

#[test]
fn the_mirror_list_names_its_servers_and_a_ranking_tells_offline_from_failed() {
    let s = Sandbox::new("mirrors");
    // A start that ExecCondition skips succeeds, with every Condition of the unit met.
    s.stub(
        "systemctl",
        r#"case "$*" in *ConditionResult*) echo yes ;; *) exit 0 ;; esac"#,
    );
    let o = s.run("mirrors", &["list"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(
        o.out.starts_with("changed\t") && o.out.contains("\ntimer\ton\n"),
        "{}",
        o.out
    );
    let list = s.dir.join("mirrorlist");
    std::fs::write(&list, "Server = https://old.example/$repo\n").unwrap();
    let env = [("SM_MIRRORLIST", list.to_str().unwrap())];
    assert_eq!(s.run("mirrors", &["rank"], &env).code, 10, "skipped");
    s.stub(
        "systemctl",
        &format!(
            "echo 'Server = https://new.example/$repo' >'{}'",
            list.display()
        ),
    );
    assert_eq!(s.run("mirrors", &["rank"], &env).code, 0, "ranked");
    s.stub("systemctl", "exit 1");
    assert_eq!(s.run("mirrors", &["rank"], &env).code, 11);
}

/// The list reads as it is and is saved beside itself, then renamed over. One without a server
/// is never written.
#[test]
fn the_mirror_list_is_read_as_it_is_and_saved_only_with_a_server() {
    let s = Sandbox::new("mirrors-save");
    let list = s.dir.join("mirrorlist");
    let env = [("SM_MIRRORLIST", list.to_str().unwrap())];
    let before = "# ranked\nServer = https://a.example/$repo\n";
    std::fs::write(&list, before).unwrap();
    let o = s.run("mirrors", &["read"], &env);
    assert_eq!((o.code, o.out.as_str()), (0, before), "{}", o.events);
    s.stub("sudo", r#"exec "$@""#);
    let after = "#Server = https://a.example/$repo\n Server=https://b.example/$repo\n";
    let o = s.run("mirrors", &["save", after], &env);
    assert_eq!(o.code, 0, "{}", o.events);
    assert_eq!(std::fs::read_to_string(&list).unwrap(), after);
    assert!(!list.with_extension("new").exists() && !s.dir.join("mirrorlist.new").exists());
    let o = s.run(
        "mirrors",
        &["save", "#Server = https://a.example/$repo\n"],
        &env,
    );
    assert_eq!(o.code, 12, "{}", o.events);
    assert_eq!(std::fs::read_to_string(&list).unwrap(), after);
    assert_eq!(
        o.calls.matches("sudo").count(),
        2,
        "only the save before: {}",
        o.calls
    );
}

#[test]
fn firmware_with_nothing_to_update_is_no_failure_and_an_update_sends_no_report() {
    let s = Sandbox::new("firmware");
    s.stub(
        "fwupdmgr",
        r#"case "$1" in get-updates) echo '{"Devices": []}'; exit 2 ;; refresh) exit 0 ;; esac"#,
    );
    let o = s.run("firmware", &["list"], &[]);
    assert_eq!((o.code, o.out.as_str()), (0, "{\"Devices\": []}\n"));
    let o = s.run("firmware", &["update"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(
        o.calls
            .ends_with("fwupdmgr update --assume-yes --no-reboot-check --no-unreported-check\n"),
        "{}",
        o.calls
    );
    // Updated elsewhere since the list, or withdrawn with the refresh.
    s.stub(
        "fwupdmgr",
        r#"case "$1" in refresh) exit 0 ;; update) exit 2 ;; esac"#,
    );
    let o = s.run("firmware", &["update"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    s.stub("fwupdmgr", "exit 1");
    assert_eq!(s.run("firmware", &["update"], &[]).code, 10, "no metadata");
}

#[test]
fn services_are_listed_logged_and_changed_in_their_scope() {
    let s = Sandbox::new("services");
    s.stub("systemctl", "echo '[]'");
    s.stub("journalctl", "exit 0");
    let o = s.run("services", &["list", "user"], &[]);
    assert_eq!((o.code, o.out.as_str()), (0, "units\t[]\nfiles\t[]\n"));
    assert!(
        o.calls.contains("systemctl --user list-units"),
        "{}",
        o.calls
    );
    // The system's names what the session needs, as systemctl shows each unit apart.
    s.stub(
        "systemctl",
        r#"case "$1" in show) printf 'gdm.service\n\ndbus-broker.service\n' ;; *) echo '[]' ;; esac"#,
    );
    let o = s.run("services", &["list", "system"], &[]);
    assert_eq!(
        (o.code, o.out.as_str()),
        (
            0,
            "units\t[]\nfiles\t[]\nsession\tgdm.service\nsession\tdbus-broker.service\n"
        )
    );
    assert!(
        o.calls.contains(
            "systemctl show --property=Id --value display-manager.service dbus.service\n"
        ),
        "{}",
        o.calls
    );
    s.stub("systemctl", "echo '[]'");
    let runs: [(&[&str], &str); 4] = [
        (
            &["log", "user", "a.service"],
            "journalctl --user-unit a.service -n 30 --output=json --all --no-pager\n",
        ),
        (
            &["log", "system", "b.service"],
            "journalctl --unit b.service -n 30 --output=json --all --no-pager\n",
        ),
        (
            &["system", "restart", "b.service"],
            "systemctl restart -- b.service\n",
        ),
        (
            &["user", "stop", "a.service"],
            "systemctl --user stop -- a.service\n",
        ),
    ];
    for (args, call) in runs {
        let o = s.run("services", args, &[]);
        assert_eq!(o.code, 0, "{args:?}: {}", o.events);
        assert!(o.calls.ends_with(call), "{args:?}: {}", o.calls);
    }
}

#[test]
fn the_news_the_log_and_a_restart_ask_their_tools() {
    let s = Sandbox::new("small");
    s.stub("curl", "echo '<rss/>'");
    s.stub("journalctl", "exit 0");
    s.stub("systemctl", "exit 0");
    let o = s.run("upgrade", &["news"], &[]);
    assert_eq!((o.code, o.out.as_str()), (0, "<rss/>\n"));
    assert!(
        o.calls.contains("https://archlinux.org/feeds/news/"),
        "{}",
        o.calls
    );
    s.stub("curl", "exit 6");
    assert_eq!(s.run("upgrade", &["news"], &[]).code, 23);
    let o = s.run("system", &["errors"], &[]);
    assert!(
        o.calls
            .contains("journalctl --boot --priority=3 --lines=500 --output=json --all"),
        "{}",
        o.calls
    );
    let o = s.run("system", &["reboot"], &[]);
    assert!(
        o.code == 0 && o.calls.ends_with("systemctl reboot\n"),
        "{}",
        o.calls
    );
    // Without a time stamp from the password lib.sh hands sudo, the check says so.
    s.stub("sudo", "exit 1");
    assert_eq!(s.run("system", &["validate"], &[]).code, 10);
}

/// A configuration as packaged gets the last word appended: by speed, in the country of the time
/// zone where it has mirrors. One changed by hand stays as it is.
#[test]
fn reflector_ranks_by_speed_in_the_country_of_the_time_zone_where_it_has_mirrors() {
    let s = Sandbox::new("reflector");
    let conf = s.dir.join("reflector.conf");
    let packaged = "--save /etc/pacman.d/mirrorlist\n--protocol https\n--latest 5\n--sort age\n";
    // pacman tells a configuration changed by hand where the sandbox's differs from the package's.
    s.stub(
        "pacman",
        &format!(
            r#"if [ "$1" = -Qkk ] && [ "$(cat '{0}')" != '{1}' ]; then
echo 'backup file: reflector: /etc/xdg/reflector/reflector.conf (Modification time mismatch)'
echo 'backup file: reflector: /etc/xdg/reflector/reflector.conf (SHA256 checksum mismatch)'
fi"#,
            conf.display(),
            packaged.trim_end()
        ),
    );
    s.stub("systemctl", "exit 0");
    s.stub("tee", r#"cat >>"$HOME/reflector.conf""#);
    s.stub("readlink", "echo /usr/share/zoneinfo/Europe/Amsterdam");
    s.stub("reflector", "printf 'Country Code Count\\n------- ---- -----\\nNetherlands NL 30\\nUnited States US 200\\n'");
    std::fs::write(&conf, packaged).unwrap();
    let o = s.run("features", &["install", "reflector"], &[]);
    assert_eq!(o.code, 0, "{}{}", o.events, o.calls);
    assert_eq!(
        std::fs::read_to_string(&conf).unwrap(),
        format!("{packaged}\n# System Manager\n--age 12\n--latest 10\n--sort rate\n--country NL\n")
    );
    assert!(
        o.calls
            .contains("sudo tee -a /etc/xdg/reflector/reflector.conf\n"),
        "{}",
        o.calls
    );
    assert!(
        o.calls
            .ends_with("systemctl enable --now reflector.timer\n"),
        "{}",
        o.calls
    );

    // Changed by hand, by the lines before too: nothing is appended, the timer still runs.
    let changed = std::fs::read_to_string(&conf).unwrap();
    let o = s.run("features", &["install", "reflector"], &[]);
    assert_eq!(o.code, 0, "{}{}", o.events, o.calls);
    assert_eq!(std::fs::read_to_string(&conf).unwrap(), changed);
    assert!(
        o.out.contains("kept\t/etc/xdg/reflector/reflector.conf"),
        "{}",
        o.out
    );
    assert!(
        o.calls
            .ends_with("systemctl enable --now reflector.timer\n")
    );

    // A country without a mirror ranks them all.
    std::fs::write(&conf, packaged).unwrap();
    s.stub("readlink", "echo /usr/share/zoneinfo/Pacific/Pitcairn");
    assert_eq!(s.run("features", &["install", "reflector"], &[]).code, 0);
    let appended = std::fs::read_to_string(&conf).unwrap();
    assert!(
        appended.ends_with("--sort rate\n") && !appended.contains("--country"),
        "{appended}"
    );

    let o = s.run("features", &["remove", "reflector"], &[]);
    let (disabled, removed) = (
        o.calls.rfind("systemctl disable --now reflector.timer\n"),
        o.calls.rfind("pacman -Rns -- reflector\n"),
    );
    assert!(disabled.is_some() && disabled < removed, "{}", o.calls);
    let o = s.run("features", &["install", "fwupd"], &[]);
    assert!(
        o.calls
            .ends_with("systemctl enable --now fwupd-refresh.timer\n"),
        "{}",
        o.calls
    );
}

/// pacman, its cache and its configuration with nothing to clean up.
fn nothing_of_pacman(s: &Sandbox) {
    s.stub(
        "pacman-conf",
        &format!(
            r#"case "$1" in CacheDir) echo '{}/' ;; DBPath) echo /var/lib/pacman/ ;; esac"#,
            s.dir.join("pkg").display()
        ),
    );
    s.stub(
        "paccache",
        "echo '==> no candidate packages found for pruning'",
    );
    s.stub(
        "pacman",
        r#"case "$1" in -Qdtq) exit 1 ;; *) exec /usr/bin/pacman "$@" ;; esac"#,
    );
}

/// Unused Flatpak runtimes go only where the run is asked for them, and the plan leaves Flatpak
/// to the probe.
#[test]
fn cleanup_drops_unused_runtimes_only_when_asked() {
    let s = Sandbox::new("cleanup-flatpak");
    nothing_of_pacman(&s);
    s.stub("flatpak", "exit 0");
    let o = s.run("cleanup", &["plan"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    let o = s.run("cleanup", &["run", "orphans", "cache", "aur"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    let calls = std::fs::read_to_string(s.dir.join("calls")).unwrap_or_default();
    assert!(!calls.contains("flatpak"), "{calls}");
    let o = s.run("cleanup", &["run", "flatpak"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(
        o.calls
            .ends_with("flatpak uninstall --unused --assumeyes --noninteractive\n"),
        "{}",
        o.calls
    );
}

/// The system's Docker is asked and cleaned up only while it runs, at the socket systemd listens
/// on, and only its unused images and build cache go, never a container or a volume. An inactive
/// Docker stays as it is.
#[test]
fn docker_is_asked_only_while_it_runs_and_keeps_containers_and_volumes() {
    let s = Sandbox::new("cleanup-docker");
    nothing_of_pacman(&s);
    let socket = s.dir.join("docker.sock");
    let units = s.dir.join("units");
    std::fs::create_dir_all(&units).unwrap();
    // Each unit a file, active where it holds `active`.
    s.stub(
        "systemctl",
        &format!(
            r#"d='{}'
case "$1" in
cat) [ -e "$d/$2" ] ;;
is-active) grep -qx active "$d/$3" 2>/dev/null ;;
show) echo "$(cat "$d/listen") (Stream)" ;;
*) exit 1 ;;
esac"#,
            units.display()
        ),
    );
    // The two readings of the usage meet, so one after the other fails.
    s.stub(
        "docker",
        r#"meet() {
    touch "$HOME/$1"
    for _ in $(seq 50); do [ -e "$HOME/$2" ] && return 0; sleep 0.1; done
    return 1
}
case "$*" in
--version) echo 'Docker version 29.9.1' ;;
*" system df --format json") [ ! -e "$HOME/broken" ] && meet df du && echo '{"Type":"Images","Reclaimable":"1GB (50%)"}' ;;
*" system df --verbose --format json") { [ -e "$HOME/broken" ] || meet du df; } && echo '{"Images":[]}' ;;
*" image prune "*) [ ! -e "$HOME/broken" ] ;;
esac"#,
    );
    std::fs::write(&socket, "").unwrap();
    let set = |service: &str, others: &str, listen: &str| {
        for (unit, state) in [
            ("docker.service", service),
            ("docker.socket", others),
            ("containerd.service", others),
        ] {
            let path = units.join(unit);
            match state {
                "none" => drop(std::fs::remove_file(&path)),
                _ => std::fs::write(&path, format!("{state}\n")).unwrap(),
            }
        }
        std::fs::write(units.join("listen"), listen).unwrap();
    };
    let active = |unit: &str| std::fs::read_to_string(units.join(unit)).unwrap() == "active\n";
    let plan = |unit: &str, running: &str, listen: &str| {
        let service = match (unit, running) {
            ("no", _) => "none",
            (_, "yes") => "active",
            _ => "inactive",
        };
        set(service, "active", listen);
        let o = s.run("cleanup", &["plan"], &[]);
        assert_eq!(o.code, 0, "{}", o.events);
        o
    };
    let sock = socket.display().to_string();
    let gone = s.dir.join("gone.sock").display().to_string();
    assert!(!plan("no", "no", &sock).out.contains("docker"));
    let o = plan("yes", "no", &sock);
    assert!(o.out.ends_with("docker\tstopped\n"), "{}", o.out);
    assert!(
        !o.calls.contains("--host"),
        "a stopped Docker is not asked: {}",
        o.calls
    );
    assert!(plan("yes", "yes", &gone).out.ends_with("docker\tdenied\n"));
    let o = plan("yes", "yes", &sock);
    assert!(
        o.out.ends_with(concat!(
            "docker\tready\n",
            "docker-df\t{\"Type\":\"Images\",\"Reclaimable\":\"1GB (50%)\"}\n",
            "docker-du\t{\"Images\":[]}\n",
        )),
        "{}",
        o.out
    );
    assert!(
        o.calls.contains(&format!(
            "docker --host unix://{sock} system df --format json\n"
        )),
        "{}",
        o.calls
    );
    std::fs::write(s.dir.join("broken"), "").unwrap();
    assert!(plan("yes", "yes", &sock).out.ends_with("docker\tfailed\n"));
    std::fs::remove_file(s.dir.join("broken")).unwrap();

    let prune = format!(
        "sudo docker --host unix://{sock} image prune --all --force\nsudo docker --host unix://{sock} builder prune --all --force\n"
    );
    let sudo = |o: &Outcome| -> String {
        o.calls
            .lines()
            .filter(|l| l.starts_with("sudo "))
            .map(|l| format!("{l}\n"))
            .collect()
    };
    let run = || {
        let _ = std::fs::remove_file(s.dir.join("calls"));
        s.run("cleanup", &["run", "docker"], &[])
    };
    let o = s.run("cleanup", &["run", "orphans"], &[]);
    assert!(!o.calls.contains("prune"), "{}", o.calls);

    set("active", "active", &sock);
    let o = run();
    assert_eq!(
        (o.code, o.events.as_str()),
        (0, "step\tdocker\n"),
        "{}",
        o.calls
    );
    assert_eq!(sudo(&o), prune, "a running Docker is only pruned");
    let docker: Vec<&str> = o
        .calls
        .lines()
        .filter(|l| l.contains("docker --host"))
        .collect();
    assert!(
        docker
            .iter()
            .all(|l| !l.contains("volume") && !l.contains("container")),
        "{docker:?}"
    );

    // Socket activated or all of it off, nothing starts and nothing is pruned.
    for others in ["active", "inactive"] {
        set("inactive", others, &sock);
        let o = run();
        assert_eq!((o.code, o.events.as_str()), (0, ""), "{}", o.calls);
        assert_eq!(sudo(&o), "", "{}", o.calls);
        assert!(!active("docker.service"));
    }

    // Without the group docker the run still cleans up, as root.
    set("active", "active", &gone);
    let o = run();
    assert_eq!(sudo(&o), prune.replace(&sock, &gone), "{}", o.calls);
}

/// This user's Podman lists the images no container uses, and only those go.
#[test]
fn podman_removes_the_images_no_container_uses() {
    let s = Sandbox::new("cleanup-podman");
    nothing_of_pacman(&s);
    s.stub(
        "podman",
        r#"case "$*" in
--version) echo 'podman version 6.1.4' ;;
"system df --format {{json .}}") [ ! -e "$HOME/broken" ] && echo '{"Type":"Images","RawReclaimable":8715873}' ;;
"images --filter containers=false --format {{.Repository}}:{{.Tag}}{{\"\t\"}}{{.ID}}") printf 'docker.io/library/alpine:latest\t320994c3b997\n' ;;
esac"#,
    );
    let o = s.run("cleanup", &["plan"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(
        o.out.ends_with(concat!(
            "podman\tready\n",
            "podman-df\t{\"Type\":\"Images\",\"RawReclaimable\":8715873}\n",
            "podman-image\tdocker.io/library/alpine:latest\t320994c3b997\n",
        )),
        "{}",
        o.out
    );
    let o = s.run("cleanup", &["run", "podman"], &[]);
    assert_eq!(
        (o.code, o.events.as_str()),
        (0, "step\tpodman\n"),
        "{}",
        o.calls
    );
    assert!(
        o.calls.ends_with("podman image prune --all --force\n"),
        "{}",
        o.calls
    );
    std::fs::write(s.dir.join("broken"), "").unwrap();
    let o = s.run("cleanup", &["plan"], &[]);
    assert!(o.out.ends_with("podman\tfailed\n"), "{}", o.out);
}

/// A build that broke off leaves its package folder closed, as makepkg keeps it until it packs,
/// and a Go build leaves its modules read-only. Both are still measured and removed.
#[test]
fn cleanup_measures_and_removes_a_build_that_broke_off() {
    let s = Sandbox::new("cleanup-broken-build");
    let build = s.dir.join("cache/paru/clone/gone-pkg");
    for (dir, mode) in [("pkg", 0o111), ("src/go/mod", 0o555)] {
        let dir = build.join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("file"), "x").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    s.stub(
        "pacman-conf",
        r#"case "$1" in CacheDir) echo /nowhere/ ;; DBPath) echo /var/lib/pacman/ ;; esac"#,
    );
    s.stub(
        "pacman",
        r#"case "$1" in -Qdtq) exit 1 ;; *) exec /usr/bin/pacman "$@" ;; esac"#,
    );
    let o = s.run("cleanup", &["plan"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(
        o.out.contains(&format!("aur\t{}\t", build.display())),
        "{}",
        o.out
    );
    let o = s.run("cleanup", &["run", "aur"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(!build.exists());
}

#[test]
fn cleanup_removes_orphans_and_the_builds_of_packages_gone() {
    let s = Sandbox::new("cleanup-builds");
    let cache = s.dir.join("pkg");
    std::fs::create_dir_all(&cache).unwrap();
    let builds = s.dir.join("cache/paru/clone");
    for b in ["gone-pkg", "pacman"] {
        std::fs::create_dir_all(builds.join(b)).unwrap();
        std::fs::write(builds.join(b).join("PKGBUILD"), "x").unwrap();
    }
    s.stub(
        "pacman-conf",
        &format!(
            r#"case "$1" in CacheDir) echo '{}/' ;; DBPath) echo /var/lib/pacman/ ;; esac"#,
            cache.display()
        ),
    );
    s.stub(
        "paccache",
        "echo '==> no candidate packages found for pruning'",
    );
    s.stub(
        "pacman",
        r#"case "$1" in
-Qdtq) echo orphan-lib ;;
-Qi) printf 'Name            : orphan-lib\nInstalled Size  : 1.50 MiB\n' ;;
-Rns) exit 0 ;;
*) exec /usr/bin/pacman "$@" ;;
esac"#,
    );
    let o = s.run("cleanup", &["plan"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(
        o.out.contains("orphan\torphan-lib\t1.50 MiB\n"),
        "{}",
        o.out
    );
    assert!(
        o.out
            .contains(&format!("aur\t{}/gone-pkg\t", builds.display())),
        "{}",
        o.out
    );
    assert!(
        !o.out.contains("clone/pacman"),
        "an installed package keeps its build"
    );
    // Only the parts given.
    let o = s.run("cleanup", &["run", "cache"], &[]);
    assert_eq!(
        (o.code, o.events.as_str()),
        (0, "step\tcache\n"),
        "{}",
        o.calls
    );
    assert!(!o.calls.contains("-Rns") && builds.join("gone-pkg").exists());
    let o = s.run("cleanup", &["run", "orphans", "aur"], &[]);
    assert_eq!(o.code, 0, "{}", o.events);
    assert!(
        o.calls.contains("pacman -Rns --noconfirm -- orphan-lib\n"),
        "{}",
        o.calls
    );
    assert!(!builds.join("gone-pkg").exists() && builds.join("pacman").exists());
    // A part no plan knows stops the run before anything goes.
    let o = s.run("cleanup", &["run", "trash"], &[]);
    assert_eq!(o.code, 1, "{}", o.events);
    assert!(o.events.starts_with("fail\t"), "{}", o.events);
}
