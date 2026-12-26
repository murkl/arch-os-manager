use super::*;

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
    // Only looked up, never started.
    sandbox.stand_in("reflector", "exit 9");
    let versions = r#"shift 2; code=0
        for name; do case "$name" in
            paru) echo 'paru-bin 2.0.1-1' ;;
            vim) echo 'neovim-symlinks 5-1' ;;
            libnotify) echo 'libnotify 1-1'; echo 'warning: database file missing' >&2 ;;
            *) echo "error: package '$name' was not found" >&2; code=1 ;;
        esac; done; exit $code"#;
    sandbox.stand_in("pacman", versions);
    sandbox.file(&format!("{EXTENSION}/metadata.json"), "{}");
    let probed = sandbox.op_at_once("features probe", TRACED);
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
            ["gnome-arch-update", {"Ok": ""}],
            ["libnotify", {"Ok": "1-1"}],
            ["kdiff3", "Missing"],
            ["meld", {"Ok": ""}],
            ["vim", {"Ok": "5-1"}],
            ["flatpak", "Broken"],
            ["fwupd", {"Ok": ""}],
            ["paru", {"Ok": "2.0.1-1"}],
            ["reflector", {"Ok": ""}],
            ["yay", "Broken"],
        ],
        "facts": facts,
    });
    assert_eq!(told(&probed.out), [found]);
    let asked = |command: &str| format!("timeout 10 {command}");
    let mut traced = vec![
        asked("paru --version"),
        asked("yay --version"),
        asked("flatpak --version"),
        asked("fwupdmgr --version"),
        asked("notify-send --version"),
        asked("vim --version"),
        "pacman -Q -- gnome-arch-update libnotify meld vim fwupd paru reflector".to_string(),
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
    let silent = sandbox.op_at_once("features probe", &[]);
    assert_eq!((silent.code, silent.events), (Some(0), Vec::new()));
    let found = told(&silent.out).remove(0);
    let list = found["list"].as_array().unwrap();
    assert!(list.contains(&json!(["vim", "Broken"])));
    assert!(list.contains(&json!(["gnome-arch-update", "Missing"])));
    assert!(found["facts"].as_array().unwrap().contains(&json!("gnome")));
    // One a package installed for every user counts as this user's does.
    sandbox.file(&format!("{PACKAGED}/metadata.json"), "{}");
    let packaged = told(&sandbox.op_at_once("features probe", &[]).out).remove(0);
    let list = packaged["list"].as_array().unwrap();
    assert!(list.contains(&json!(["gnome-arch-update", {"Ok": ""}])));
    // DIFFTOOL names a program, by a path as one from where the program starts, as in a shell.
    sandbox.file("etc/note", "");
    sandbox.cwd = Some(sandbox.dir.join("etc"));
    let named = |tool: &str| {
        let probed = sandbox.op_at_once("features probe", &[("DIFFTOOL", tool)]);
        told(&probed.out)[0].get("named_tool").cloned()
    };
    assert_eq!(named("vim"), Some(json!("vim")));
    let path = sandbox.path("etc/../bin/vim");
    for given in [&*path, "../bin/vim"] {
        assert_eq!(named(given), Some(json!(path)), "{given}");
    }
    for none in ["", "nothing", "vim -d", "bin/vim"] {
        assert_eq!(named(none), None, "{none}");
    }
}

#[test]
fn a_probe_of_named_packages_asks_no_other() {
    let sandbox = Sandbox::new("features-named");
    sandbox.stand_in("timeout", r#"shift; "$@""#);
    for there in ["paru", "flatpak", "fwupdmgr", "reflector", "vim"] {
        sandbox.stand_in(there, "exit 0");
    }
    sandbox.stand_in("pacman", r#"shift 2; for name; do echo "$name 1-1"; done"#);
    let probed = sandbox.op_at_once("features probe paru yay flatpak", &[]);
    assert_eq!((probed.code, &*probed.err), (Some(0), ""));
    let ok = json!({"Ok": "1-1"});
    assert_eq!(
        told(&probed.out)[0]["list"],
        json!([["flatpak", ok], ["paru", ok], ["yay", "Missing"]])
    );
    assert_eq!(
        probed.calls,
        [
            "flatpak --version",
            "pacman -Q -- flatpak paru",
            "paru --version",
            "timeout 10 flatpak --version",
            "timeout 10 paru --version",
        ]
    );

    let unknown = sandbox.op("features probe paru nothing", &[]);
    assert_eq!((unknown.code, &*unknown.out), (Some(1), ""));
    assert_eq!(unknown.calls, NONE);
    assert_eq!(unknown.events, ["fail\t1"]);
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
        assert_eq!((kept.code, &*kept.out), (Some(0), ""), "{changed}");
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
fn helper_cloned(work: &str, commit: &str) -> Vec<String> {
    let head = cloned(work, EMPTY_TREE).replace("foo", "paru");
    if commit == "HEAD" {
        return vec![head];
    }
    let checked_out = format!(
        "env GIT_CONFIG_GLOBAL=/dev/null git -C {work}/paru --attr-source={EMPTY_TREE} \
         -c core.attributesFile=/dev/null reset --quiet --hard {commit}"
    );
    let whole = head.replace("--depth 1 --revision HEAD", "--no-checkout");
    vec![whole, checked_out]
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
        let mut calls = vec![
            "pacman -Qu".to_string(),
            "sudo pacman -S --needed base-devel".to_string(),
            format!("git -C {work} hash-object -t tree /dev/null"),
        ];
        calls.extend(helper_cloned(&work, commit));
        calls.extend([
            "makepkg --force --syncdeps --install --rmdeps --noconfirm".to_string(),
            format!("in paru, auth none, pins {pins}"),
        ]);
        calls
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
    assert_eq!(pinned.events, traced(&pinned.calls[..6]));
    assert_eq!(sandbox.tree(), []);

    let edited = install(&[
        "--pin",
        "foo",
        "c0ffee0000000000000000000000000000000000",
        "",
        "--pin",
        "paru",
        &shown,
        &mine,
        "paru",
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
    let other = [
        "--pin",
        "foo",
        "c0ffee0000000000000000000000000000000000",
        "",
        "paru",
    ];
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

/// The AUR keeps the commits of all packages in one store and serves each under every address.
#[test]
fn a_helper_is_never_built_from_a_commit_of_another_package() {
    let mut sandbox = Sandbox::new("features-foreign");
    let hostile = aur_package(
        &mut sandbox,
        r#"echo own >PKGBUILD
        commit
        echo foreign >PKGBUILD
        commit
        git tag foreign
        git reset --quiet --hard HEAD~
        ln -s foo.git ../paru.git"#,
    );
    let foreign = commit_of(&sandbox, "foreign");
    let refs = sandbox.dir.join("aur/foo.git/.git/refs/tags/foreign");
    std::fs::remove_file(refs).unwrap();
    sandbox.stand_in("sudo", "exit 0");
    sandbox.stand_in("makepkg", BUILDS);
    up_to_date(&sandbox, "exit 1");
    let args = ["--pin", "paru", &foreign, "", "paru"];
    let refused = sandbox.op_of("features install", &args, &with(&hostile, &[]));
    assert_eq!((refused.code, &*refused.out), (Some(10), ""));
    assert!(refused.err.contains(&foreign), "{}", refused.err);
    assert!(!refused.calls.iter().any(|c| c.starts_with("makepkg")));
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
    assert_eq!(built.calls.len(), 7, "{:?}", built.calls);
    assert_eq!(
        built.calls[..2],
        ["pacman -Qu", "sudo pacman -S --needed base-devel"]
    );
    assert!(
        built.calls[4].ends_with(&format!(" --hard {shown}")),
        "{}",
        built.calls[4]
    );
    assert_eq!(
        built.calls[5],
        "makepkg --force --syncdeps --install --rmdeps --noconfirm"
    );
    assert!(built.calls[6].starts_with(pins) && built.calls[6].ends_with("/pins"));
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
        /usr/bin/sleep 30 &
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
    assert!(started.elapsed() < LONG);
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
        (Some(1), "", &["fail\t127".to_string()][..])
    );
    assert_eq!(sandbox.tree(), []);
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
