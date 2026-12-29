//! The .pacnew and .pacsave files pacman left beside a changed configuration.

use std::path::Path;

use super::exec::{OrFail, Scratch, arg, which};
use super::{Area, Cx, Op, Operation, Query, Result, exit};

pub static AREA: Area = Area {
    expected: &[12],
    errors: &[
        (10, "Files not comparable"),
        (11, "Configuration update not found"),
        (12, "Nothing merged\nThe new version stays pending.\n"),
        (
            13,
            "Merged configuration invalid\nvisudo check failed. Nothing changed.\n",
        ),
        (14, "Merge required"),
        (15, "Diff tool not installed"),
    ],
    ..Area::new(
        "pacnew",
        &[
            Operation::new("list", "Finding configuration updates", list),
            Operation::new("diff", "Comparing the configuration", diff),
            Operation {
                sudo: true,
                steps: &[("snapshot", "Taking a snapshot", 1)],
                confirm: Some("Use the new or saved version?\nReplaces the current version.\n"),
                ..Operation::new("take", "Applying the configuration update", take)
            },
            Operation {
                sudo: true,
                confirm: Some("Keep the current version?\nDeletes the new or saved version.\n"),
                ..Operation::new("keep", "Applying the configuration update", keep)
            },
            Operation {
                sudo: true,
                private: true,
                steps: &[("snapshot", "Taking a snapshot", 1)],
                ..Operation::new("merge", "Merging the configuration", merge)
            },
        ],
    )
};

pub const LIST: Query<Vec<String>> = AREA.query("list");
pub const DIFF: Op = AREA.op("diff");
pub const TAKE: Op = AREA.op("take");
pub const KEEP: Op = AREA.op("keep");
pub const MERGE: Op = AREA.op("merge");

/// An account database or sudoers as packaged locks the people out who are in the own one, so
/// it is merged only.
pub const MERGE_ONLY: [&str; 5] = [
    "/etc/passwd",
    "/etc/group",
    "/etc/shadow",
    "/etc/gshadow",
    "/etc/sudoers",
];

/// The configuration a .pacnew or .pacsave file lies beside.
fn configuration(file: &str) -> &str {
    file.rfind(".pac").map_or(file, |at| &file[..at])
}

/// The files pacdiff finds, each by its path.
fn list(cx: &mut Cx, _: &[String]) -> Result {
    let found = cx.cmd("pacdiff", ["--output"]).out()?;
    LIST.tell(&found.lines().map(str::to_string).collect())
}

/// diff ends with 1 when the files differ, 2 when one cannot be read. A .pacsave whose
/// configuration is gone compares to nothing.
fn diff(cx: &mut Cx, args: &[String]) -> Result {
    let file = arg(args, 0)?;
    pending(cx, file)?;
    let compared = ["--unified", "--new-file", "--", configuration(file), file];
    match cx.cmd("diff", compared).status() {
        0 | 1 => Ok(()),
        _ => exit(10),
    }
}

/// The new version in place of the current one.
fn take(cx: &mut Cx, args: &[String]) -> Result {
    let file = arg(args, 0)?;
    pending(cx, file)?;
    let target = configuration(file);
    if MERGE_ONLY.contains(&target) {
        return exit(14);
    }
    snapshot(cx, target)?;
    cx.sudo("mv", ["-f", "--", file, target]).run()
}

/// The current one stays, the new version goes.
fn keep(cx: &mut Cx, args: &[String]) -> Result {
    let file = arg(args, 0)?;
    pending(cx, file)?;
    cx.sudo("rm", ["-f", "--", file]).run()
}

/// The diff tool runs as the user on copies, so it opens on Wayland and never edits as root, in
/// the person's language. What is saved on the left goes into the configuration, which keeps its
/// owner and mode.
fn merge(cx: &mut Cx, args: &[String]) -> Result {
    let file = arg(args, 0)?;
    pending(cx, file)?;
    let target = configuration(file);
    if !cx.sudo("test", ["-e", target]).ok() {
        return exit(10);
    }
    let work = Scratch::new()?;
    let (current, new, before) = (work.file("current"), work.file("new"), work.file("before"));
    let user = rustix::process::geteuid().as_raw().to_string();
    let group = rustix::process::getegid().as_raw().to_string();
    for (from, copy) in [(target, &current), (file, &new)] {
        let own = ["-m", "0600", "-o", &user, "-g", &group, "--", from, copy];
        cx.sudo("install", own).run()?;
    }
    std::fs::copy(&current, &before).or_fail(&before)?;
    diff_tool(cx, &current, &new)?;
    // A copy the tool took away counts as changed, and installing it then fails.
    if let (Ok(merged), Ok(before)) = (std::fs::read(&current), std::fs::read(&before))
        && merged == before
    {
        return exit(12);
    }
    // sudo refuses to start with a sudoers that does not parse.
    let sudoers = target.ends_with("/sudoers") || target.contains("/sudoers.d/");
    let check = ["--check", "--file", &current];
    if sudoers && !cx.sudo("visudo", check).mute().ok() {
        return exit(13);
    }
    // The snapshot comes only now, where something changes.
    snapshot(cx, target)?;
    replace(cx, target, &current)?;
    cx.sudo("rm", ["-f", "--", file]).run()
}

/// Writes the merged copy beside the configuration with its owner and mode, then renames it
/// over it, so nothing reads half a configuration. A link gives the owner and mode of its
/// target, its own mode is 777.
fn replace(cx: &Cx, target: &str, merged: &str) -> Result {
    let meta = cx
        .sudo("stat", ["-L", "-c", "%a %u %g", "--", target])
        .out()?;
    let mut meta = meta.split_whitespace();
    let mut next = || meta.next().unwrap_or_default();
    let as_before = ["-m", next(), "-o", next(), "-g", next()];
    let beside = format!("{target}.sm-new");
    let copy = ["--", merged, &beside];
    cx.sudo("install", as_before.into_iter().chain(copy))
        .run()?;
    cx.sudo("mv", ["-f", "--", &beside, target]).run()
}

/// A program that merges a new file into the current one, given in this order after the command
/// that starts it.
pub struct DiffTool {
    pub name: &'static str,
    merge: fn(&Cx, &str, &str, &str) -> Result,
}

/// The diff tools, the one taken first when none is chosen first.
pub const DIFF_TOOLS: [DiffTool; 3] = [
    DiffTool {
        name: "meld",
        merge: |cx, meld, current, new| cx.cmd(meld, [current, new]).localized().run(),
    },
    DiffTool {
        name: "kdiff3",
        merge: |cx, kdiff3, current, new| {
            let saved = [current, new, "-o", current];
            cx.cmd(kdiff3, saved).localized().run()
        },
    },
    DiffTool {
        name: "vim",
        merge: |cx, vim, current, new| {
            let vim = cx.cmd(vim, ["-d", current, new]).localized();
            vim.on_terminal().run()
        },
    },
];

pub fn diff_tool_names() -> [&'static str; DIFF_TOOLS.len()] {
    DIFF_TOOLS.map(|tool| tool.name)
}

/// The name of a diff tool that may be given by its path and with arguments.
pub fn tool_name(tool: &str) -> &str {
    let program = tool.split_whitespace().next().unwrap_or(tool);
    program.rsplit('/').next().unwrap_or(program)
}

/// The diff tool given. What DIFFPROG names gets the files in the order of pacdiff, and the
/// terminal.
fn diff_tool(cx: &Cx, current: &str, new: &str) -> Result {
    let given = &*cx.given.diff;
    if let Some(tool) = DIFF_TOOLS.iter().find(|tool| tool.name == given) {
        return (tool.merge)(cx, given, current, new);
    }
    let mut words = given.split_whitespace();
    let Some(program) = words.next() else {
        return exit(15);
    };
    let named = cx.cmd(program, words.chain([new, current])).localized();
    named.on_terminal().run()
}

/// Where snapper keeps the root, a snapshot holds the configuration before it changes, pruned
/// by snapper's own number limit, so nothing is left beside it.
fn snapshot(cx: &Cx, target: &str) -> Result {
    if !keeps_root(
        which("snapper").is_some(),
        Path::new("/etc/snapper/configs"),
    ) {
        return Ok(());
    }
    cx.step("snapshot");
    let description = format!("system-manager: {target}");
    let create = ["-c", "root", "create", "--cleanup-algorithm", "number"];
    let described = ["--description", &description];
    cx.sudo("snapper", create.into_iter().chain(described))
        .run()
}

/// Whether snapper is there and keeps the root, by the folder of its configurations.
fn keeps_root(installed: bool, configs: &Path) -> bool {
    installed && configs.join("root").exists()
}

/// Nothing but what pacdiff lists right now is ever shown, moved or removed.
fn pending(cx: &Cx, file: &str) -> Result {
    let listed = cx.cmd("pacdiff", ["--output"]).out()?;
    if listed.split('\n').any(|line| line == file) {
        return Ok(());
    }
    exit(11)
}

#[cfg(test)]
mod tests {
    use super::configuration;

    #[test]
    fn a_configuration_is_named_without_the_last_ending_of_pacman() {
        assert_eq!(configuration("/etc/pacman.conf.pacnew"), "/etc/pacman.conf");
        assert_eq!(configuration("/etc/fstab.pacsave"), "/etc/fstab");
        assert_eq!(configuration("/etc/a.pacsave.1"), "/etc/a");
        assert_eq!(configuration("/etc/a.pacnew.pacsave"), "/etc/a.pacnew");
        assert_eq!(configuration("/etc/hosts"), "/etc/hosts");
    }

    #[test]
    fn a_snapshot_is_taken_only_where_snapper_keeps_the_root() {
        let configs = crate::files::testing::TestPath::new("snapper");
        std::fs::create_dir_all(&*configs).unwrap();
        assert!(!super::keeps_root(true, &configs));
        std::fs::write(configs.join("root"), "").unwrap();
        assert!(super::keeps_root(true, &configs));
        assert!(!super::keeps_root(false, &configs));
    }
}
