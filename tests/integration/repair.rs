use super::*;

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

#[test]
fn the_kernel_comes_with_every_pending_update() {
    let sandbox = Sandbox::new("repair-kernel");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.kernel(&[]);
    sandbox.stand_in("pacman", "printf '%s\\n' bash linux");
    let repaired = sandbox.op("repair kernel", &[]);
    assert_eq!(repaired.code, Some(0));
    assert!(repaired.calls.contains(&"sudo pacman -Syu -- linux".into()));
    // One from elsewhere is not theirs to reinstall.
    sandbox.stand_in("pacman", "echo bash");
    let foreign = sandbox.op("repair kernel", &[]);
    assert_eq!(foreign.code, Some(14));
    assert!(!foreign.calls.iter().any(|call| call.starts_with("sudo")));
}

#[test]
fn the_kernels_are_those_of_the_root_wherever_it_runs() {
    let mut sandbox = Sandbox::new("repair-kernel-root");
    sandbox.file("usr/lib/modules/7/pkgbase", "linux-elsewhere\n");
    sandbox.stand_in("pacman-conf", "echo /");
    sandbox.stand_in("pacman", "echo linux-elsewhere");
    sandbox.stand_in("sudo", "exit 0");
    sandbox.cwd = Some(sandbox.dir.clone());
    assert_eq!(sandbox.op("repair kernel", &[]).code, Some(14));
}
