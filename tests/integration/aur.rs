use super::*;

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
    assert_eq!((stays.code, &*stays.out), (Some(1), ""));
    assert_eq!(stays.calls, [call]);
    assert_eq!(sandbox.tree(), left(&[kept[0], kept[1], ready]));
    sandbox.stand_in("makepkg", r#"echo "$PWD/a b.pkg.tar"; exit 3"#);
    let unlisted = as_makepkg(&sandbox, &[], &list, &env, &|| built(false));
    assert_eq!((unlisted.code, &*unlisted.out), (Some(3), ""));
    assert_eq!(unlisted.calls, [call]);
    assert_eq!(sandbox.tree(), left(&[kept[0], kept[1], ready]));
    sandbox.stand_in("makepkg", r#"echo "$PWD/folder"; exit 3"#);
    let neither = as_makepkg(&sandbox, &[], &list, &env, &|| built(false));
    assert_eq!((neither.code, &*neither.out), (Some(1), ""));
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
