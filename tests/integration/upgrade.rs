use super::*;

/// What a check for updates answers, from a line for each update, with its source, name, old
/// and new version and for Flatpak its title and branch between tabs, and a line `failed` with
/// the source for each that could not be asked.
fn checked(lines: &str) -> Vec<Value> {
    let (mut updates, mut failed) = (Vec::new(), Vec::new());
    for line in lines.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let field = |at: usize| fields.get(at).copied().unwrap_or_default();
        match fields[..] {
            ["failed", from] => failed.push(from),
            _ => updates.push(json!({
                "source": field(0),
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
        let calls = std::fs::read_to_string(sandbox.path("calls"));
        assert_eq!(calls.unwrap_or_default(), "");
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
    assert_eq!(offline.calls, [&*fetched]);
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
            assert!(started.elapsed() < LONG, "{wait}");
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
    assert!(
        (3..LONG.as_secs()).contains(&waited.as_secs()),
        "{waited:?}"
    );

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
            &*format!("{FETCH} https://archlinux.org/feeds/news/"),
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
            "paru --skipreview --noupgrademenu -Sua",
            "pins none",
            "flatpak update --assumeyes --noninteractive"
        ]
    );
    assert_eq!((all.code, &*all.out), (Some(0), ""));
    let calls = [
        REPO,
        BUILDING,
        "paru --skipreview --noupgrademenu -Sua",
        APPS,
    ];
    assert_eq!(all.calls[1..4], calls[..3]);
    assert_eq!(all.calls[4..], ["pins none", APPS]);
    assert_eq!(all.events, noted(&calls));

    let yay =
        "yay --answerclean None --answerdiff None --answeredit None --answerupgrade None -Sua";
    let other = sandbox.op("upgrade run", &[RUN, &[("aur", "yay")]].concat());
    assert_eq!((other.code, &*other.out), (Some(0), ""));
    assert_eq!(
        other.calls,
        [
            "systemd-inhibit --list",
            "sudo pacman -Syu",
            "pgrep -x makepkg",
            "yay --answerclean None --answerdiff None --answeredit None --answerupgrade None -Sua",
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
            "paru --skipreview --noupgrademenu -S -- aur/foo aur/core/bar",
            "pins none",
            "flatpak update --assumeyes --noninteractive"
        ]
    );
    let sync = "paru --skipreview --noupgrademenu -S -- aur/foo aur/core/bar";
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

    let yay = sandbox.op("upgrade run", &[&asking[..2], &[("aur", "yay")]].concat());
    let asks = "yay --answerclean None --answerdiff None --answeredit None -Sua";
    assert_eq!((yay.code, &*yay.calls[3]), (Some(0), asks));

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
            "cmd\tparu --skipreview --noupgrademenu -Sua",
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
            "paru --skipreview --noupgrademenu -Sua",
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
            "paru --skipreview --noupgrademenu -Sua",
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
    let sync = "paru --skipreview --noupgrademenu -Sua";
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
            "paru --skipreview --noupgrademenu -S -- aur/foo",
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
            "paru --skipreview --noupgrademenu -S -- aur/foo",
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
            "paru --skipreview --noupgrademenu --makepkg {dir}/tmp/tmp.*/makepkg --redownload=all -S -- {packages}"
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

    let seen = update(&[
        "--pin",
        "foo",
        "c0ffee0000000000000000000000000000000000",
        "",
        "--reviewed",
        "foo",
    ]);
    assert_eq!(
        (seen.code, &*seen.out),
        (Some(0), "built foo\n"),
        "{}",
        seen.err
    );
    assert_eq!(seen.calls[..4], unseen.calls);
    let built = [
        "git reset --quiet --hard c0ffee0000000000000000000000000000000000",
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

    let beside = update(&[
        "--pin",
        "foo",
        "c0ffee0000000000000000000000000000000000",
        "",
        "--reviewed",
        "foo",
        "bar",
    ]);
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
        let refused = update(&[
            "--pin",
            "foo",
            "c0ffee0000000000000000000000000000000000",
            "",
            "--reviewed",
            "foo",
        ]);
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
