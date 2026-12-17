//! The configured two-file diff tool runs as the user on private copies.
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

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
impl Sandbox {
    fn new(test: &str) -> Self {
        let temp = Command::new("mktemp")
            .args(["-d", "-t", &format!("{test}.XXXXXXXX")])
            .output()
            .unwrap();
        assert!(temp.status.success());
        let dir = PathBuf::from(std::str::from_utf8(&temp.stdout).unwrap().trim_end());
        std::fs::create_dir(dir.join("bin")).unwrap();
        let s = Self { dir };
        s.stub("sudo", r#"exec "$@""#);
        s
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
        let events = self.dir.join("events");
        let o = Command::new("bash")
            .arg("-c")
            .arg(r#"exec 3>"$SM_EVENTS"; exec bash --noprofile --norc "$0" "$@""#)
            .arg(format!(
                "{}/scripts/{script}.sh",
                env!("CARGO_MANIFEST_DIR")
            ))
            .args(args)
            .env(
                "PATH",
                format!("{}:/usr/bin", self.dir.join("bin").display()),
            )
            .env("SM_EVENTS", &events)
            .env_remove("SM_PASSWORD")
            .env_remove("SM_RUN")
            .env_remove("SM_TERMINAL")
            .env_remove("BASH_ENV")
            .env_remove("DIFFTOOL")
            .env_remove("SM_DIFF")
            .envs(env.iter().copied())
            .env("HOME", &self.dir)
            .output()
            .unwrap();
        Outcome {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into(),
            err: String::from_utf8_lossy(&o.stderr).into(),
            events: std::fs::read_to_string(events).unwrap(),
            calls: std::fs::read_to_string(self.dir.join("calls")).unwrap_or_default(),
        }
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn configured_merge_tool_uses_private_copies_and_applies_only_a_successful_save() {
    let s = Sandbox::new("pacnew-difftool");
    let current = s.dir.join("test config");
    let pending = current.with_extension("pacnew");
    let pending = pending.to_str().unwrap();
    std::fs::write(&current, "current\n").unwrap();
    std::fs::write(pending, "pending\n").unwrap();
    s.stub("pacdiff", &format!("printf '%s\\n' '{pending}'"));
    s.stub("snapper", "exit 0");
    s.stub("meld", "exit 99");
    std::fs::create_dir(s.dir.join("bin/merge tools")).unwrap();
    let editor = s.dir.join("bin/merge tools/vim");
    let tool = editor.to_str().unwrap();
    let run = |configured| {
        s.run(
            "pacnew",
            &["merge", pending],
            &[("DIFFTOOL", configured), ("SM_DIFF", "meld")],
        )
    };
    let probe = |configured| {
        s.run(
            "features",
            &["probe", "@difftool"],
            &[("DIFFTOOL", configured)],
        )
    };

    assert_eq!(probe("missing editor").out, "@difftool\tmissing\n");
    assert_eq!(run("missing editor").code, 15);
    assert_eq!(run("meld --version").code, 15);

    s.stub("merge tools/vim", "exit 0");
    assert_eq!(probe(tool).out, "@difftool\tok\n");
    assert_eq!(run(tool).code, 12);
    for code in [130, 3] {
        s.stub(
            "merge tools/vim",
            &format!("printf partial >\"$1\"; exit {code}"),
        );
        let o = run(tool);
        assert_ne!(o.code, 0);
        assert_eq!(std::fs::read_to_string(&current).unwrap(), "current\n");
        assert_eq!(std::fs::read_to_string(pending).unwrap(), "pending\n");
    }

    s.stub(
        "merge tools/vim",
        r#"[[ $# == 2 && $(<"$1") == current && $(<"$2") == pending && ! -v LC_ALL ]] || exit 9
[[ ! -e /proc/self/fd/3 && ! -e /proc/self/fd/6 ]] || exit 9
cat "$2" > "$1""#,
    );
    let o = run(tool);
    assert_eq!(o.code, 0, "{} {}", o.err, o.events);
    assert_eq!(std::fs::read_to_string(current).unwrap(), "pending\n");
    assert!(!std::path::Path::new(pending).exists());
    assert!(
        !o.calls
            .lines()
            .any(|l| l.starts_with("meld ") || l.starts_with("sudo merge tools/vim"))
    );
}

/// The tools selected in Settings keep their expected arguments. Without one nothing changes.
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
    }
    std::fs::write(&new, "a=2\n").unwrap();
    s.stub("vim", "exit 1");
    let o = s.run("pacnew", &["merge", file], &[("SM_DIFF", "vim")]);
    assert_eq!(o.code, 1);
    assert_eq!(std::fs::read_to_string(&current).unwrap(), "vim\n");
    assert!(new.exists());
    let before = o.calls.len();
    let o = s.run("pacnew", &["merge", file], &[]);
    assert_eq!(o.code, 15);
    let calls = &o.calls[before..];
    assert!(new.exists() && !calls.contains("snapper"), "{calls}");
}
