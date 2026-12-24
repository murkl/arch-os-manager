use super::*;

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
    let item = |name: &str, bytes: u64| json!({"name": name, "bytes": bytes});
    // 1.50 MiB and 12.00 KiB as bytes.
    let sized = |cache: &str| {
        planned(json!({
            "orphans": [item("lib-a", 1572864), item("lib-b", 12288)],
            "cache": [
                item(&format!("{dir}/pkg/a-1.pkg.tar.zst"), 3),
                item(&format!("{dir}/pkg/b-1.pkg.tar.zst"), 5),
            ],
            "aur": [item(&format!("{cache}paru/clone/old"), old), item(&format!("{cache}yay/gone"), 0)],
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
    assert_eq!(
        told(&stopped.out),
        planned(json!({"docker": {"state": "stopped"}}))
    );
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
    assert_eq!(
        told(&denied.out),
        planned(json!({"docker": {"state": "denied"}}))
    );
    let listens = "systemctl show --property=Listen --value docker.socket";
    assert_eq!(denied.calls[5], listens, "{:?}", denied.calls);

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
    let unused = json!({"state": "ready", "unused": ["a:b", "0123456789ab", "untagged"], "bytes": 2000000000});
    assert_eq!(told(&ready.out), planned(json!({"docker": unused})));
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
            (Some(0), planned(json!({"docker": {"state": "failed"}})))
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
    let found = |unused: Value| {
        planned(json!({"podman": {"state": "ready", "unused": unused, "bytes": 100}}))
    };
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
    let unasked = planned(json!({"podman": {"state": "failed"}}));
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
