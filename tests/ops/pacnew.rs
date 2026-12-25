use super::*;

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

    let pending = ["a.conf.pacnew", "b.pacnew.pacsave"].map(|file| format!("{dir}/etc/{file}"));
    sandbox.stand_in("pacdiff", &format!("printf '%s\\n' {}", pending.join(" ")));
    sandbox.stand_in("diff", r#"/usr/bin/diff "$@""#);
    let gone = sandbox.op(&format!("pacnew diff {dir}/etc/gone.pacnew"), &[]);
    assert_eq!(gone.out, "");
    assert_eq!(gone.events, NONE);
    assert_eq!(gone.calls, ["pacdiff --output"]);
    assert_eq!(gone.code, Some(11));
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
    assert_eq!(differs.calls, ["pacdiff --output", &*compared]);

    sandbox.file("etc/a.conf", "one\ntwo\n");
    let same = sandbox.op(&format!("pacnew diff {dir}/etc/a.conf.pacnew"), &[]);
    assert_eq!(same.events, NONE);
    assert_eq!(
        same.calls,
        [
            "pacdiff --output",
            &*format!("diff --unified --new-file -- {dir}/etc/a.conf {dir}/etc/a.conf.pacnew")
        ]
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
        [
            "pacdiff --output",
            &*format!("diff --unified --new-file -- {dir}/etc/b.pacnew {dir}/etc/b.pacnew.pacsave")
        ]
    );

    sandbox.stand_in("diff", "echo partly; exit 2");
    let unread = sandbox.op(&format!("pacnew diff {dir}/etc/a.conf.pacnew"), &[]);
    assert_eq!(unread.events, NONE);
    assert_eq!(
        unread.calls,
        [
            "pacdiff --output",
            &*format!("diff --unified --new-file -- {dir}/etc/a.conf {dir}/etc/a.conf.pacnew")
        ]
    );
    assert_eq!(
        (unread.code, &*unread.out, unread.events.len()),
        (Some(10), "partly\n", 0)
    );
}

/// A path may name any file behind a folder that looks like a configuration update.
#[test]
fn only_what_pacdiff_lists_is_compared() {
    let sandbox = Sandbox::new("pacnew-unlisted");
    let dir = sandbox.dir.display().to_string();
    sandbox.stand_in("pacdiff", "echo /etc/a.pacnew");
    sandbox.stand_in("diff", r#"/usr/bin/diff "$@""#);
    sandbox.file("secret", "secret\n");
    sandbox.file("x.pac/file", "");
    let unlisted = sandbox.op(&format!("pacnew diff {dir}/x.pac/../secret"), &[]);
    assert_eq!((unlisted.code, &*unlisted.out), (Some(11), ""));
    assert_eq!(unlisted.calls, ["pacdiff --output"]);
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
fn a_named_program_merges_both_files_on_the_terminal_of_the_run() {
    let sandbox = Sandbox::new("pacnew-named");
    let file = sandbox.path("etc/a.conf.pacnew");
    sandbox.stand_in("sudo", AS_ROOT);
    sandbox.stand_in("pacdiff", &format!("echo {file}"));
    let merged_by = |tool: &str, body: &str| {
        sandbox.file("etc/a.conf", "current\n");
        sandbox.file("etc/a.conf.pacnew", "new\n");
        diff_tool(&sandbox, "my tool", body);
        sandbox.op_of("pacnew merge", &[&file], &[("diff", tool)])
    };
    let path = sandbox.path("bin/my tool");
    for tool in ["my tool", &path] {
        let merged = merged_by(tool, r#"[ $# = 2 ] && /usr/bin/cat "$2" >"$1""#);
        assert_eq!(merged.code, Some(0), "{merged:?}");
        assert_eq!(merged.events, ["terminal\ton", "terminal\toff"]);
        assert!(merged.calls.iter().any(|call| call == "LC_ALL=unset"));
        let new = ("etc/a.conf".to_string(), "new\n".to_string());
        assert_eq!(sandbox.tree(), [new]);
    }
    // What a failed program saved is not taken.
    let failed = merged_by("my tool", r#"echo half >"$1"; exit 3"#);
    assert_eq!(failed.code, Some(1));
    assert_eq!(sandbox.tree().len(), 2);
    assert_eq!(sandbox.tree()[0].1, "current\n");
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
    // Named by its path, it keeps its arguments.
    pending();
    let by_path = sandbox.op_of(&merge, &[], &[("diff", &sandbox.path("bin/vim"))]);
    assert_eq!(
        (by_path.code, &by_path.calls[4..]),
        (Some(0), &merged.calls[4..])
    );
    assert_eq!(by_path.events, merged.events);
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
