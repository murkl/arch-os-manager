//! The scripts against stand-ins for the system's commands, and the read-only ones against the
//! real pacman of the machine the tests run on.

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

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
        // No build of the machine's own runs, unless a test starts one.
        let pgrep = sandbox.dir.join("bin/pgrep");
        std::fs::write(&pgrep, "#!/bin/bash\nexit 1\n").unwrap();
        std::fs::set_permissions(&pgrep, std::fs::Permissions::from_mode(0o755)).unwrap();
        sandbox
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

    fn run(&self, script: &str, args: &[&str], env: &[(&str, &str)]) -> Outcome {
        self.run_input(script, args, env, b"")
    }

    fn run_input(
        &self,
        script: &str,
        args: &[&str],
        env: &[(&str, &str)],
        input: &[u8],
    ) -> Outcome {
        let scripts = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts");
        let events = self.dir.join("events");
        let mut child = Command::new("bash")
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
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        Outcome {
            code: output.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&output.stdout).into(),
            err: String::from_utf8_lossy(&output.stderr).into(),
            events: std::fs::read_to_string(events).unwrap_or_default(),
            calls: std::fs::read_to_string(self.dir.join("calls")).unwrap_or_default(),
        }
    }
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
fn a_screened_review_pins_makepkg_and_refuses_an_additional_build() {
    let s = Sandbox::new("screened-pin");
    local_aur(&s);
    recipe(
        &s,
        "good",
        "pkgbase = good\npkgver = 2\npkgrel = 1\npkgname = good\n",
    );
    s.stub("checkupdates", "exit 2");
    s.stub("makepkg", r#"printf '%s\n' "$PWD" >> "$HOME/built""#);
    s.stub(
        "paru",
        r#"set -eu
if [[ $1 == -Qua ]]; then printf '%s\n' 'good 1-1 -> 2-1'; exit 0; fi
dir=${!#}
while [[ $1 != --makepkg ]]; do shift; done
wrapper=$2
cd "$dir"
"$wrapper" --packagelist
mkdir -p "$HOME/unreviewed"
cd "$HOME/unreviewed"
"$wrapper" --packagelist
"#,
    );
    let o = s.run_input(
        "upgrade",
        &["run", "screened", "good", "2-1", "good"],
        &[("SM_AUR", "paru"), ("SM_AUR_REVIEW", "on")],
        b"y\n",
    );
    assert_eq!(o.code, 25, "{} {}", o.err, o.events);
    let built = std::fs::read_to_string(s.dir.join("built")).unwrap();
    assert_eq!(built.lines().count(), 1);
    assert!(built.trim_end().ends_with("/recipes/good"));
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
