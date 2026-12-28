//! The machine at a glance: name, a pending restart, what runs.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct System {
    pub hostname: String,
    /// The running kernel's modules are gone: a kernel update waits for a restart, unless none would
    /// start.
    pub reboot: bool,
    /// An update was stopped, and the system may not start until it is finished.
    pub unfinished: bool,
    pub kernel: String,
    /// The boot, in seconds since the epoch.
    pub booted: Option<i64>,
    pub pacman: String,
    /// The desktop of the session, and the session's kind: wayland, x11, tty.
    pub desktop: Option<String>,
    pub session: Option<String>,
}

impl System {
    pub fn booted(&self) -> Option<jiff::Timestamp> {
        jiff::Timestamp::from_second(self.booted?).ok()
    }
}

/// The packages that `pacman -Syu` has to take again by the log of pacman, none where every update
/// finished: those of stopped transactions, for their scriptlets and hooks, and each kernel whose
/// boot image is missing, with what waits for that image. A kernel leaves /boot before its
/// transaction and comes back after it. Only root can read /boot. `kernels` are those installed,
/// `started` is the running one with its boot, which proves that it was there.
pub fn unfinished<'a>(
    log: &'a str,
    kernels: &'a [String],
    started: Option<(i64, &str)>,
) -> BTreeSet<&'a str> {
    let mut left = Left {
        kernels,
        ..Left::default()
    };
    let lines: Vec<&str> = log.lines().collect();
    let older = |line: &&str| {
        at(line)
            .zip(started)
            .is_some_and(|(at, (boot, _))| at < boot)
    };
    let before = lines.iter().rposition(older).map_or(0, |last| last + 1);
    let (before, since) = lines.split_at(before);
    before.iter().for_each(|line| left.read(line));
    left.settle();
    if let Some((_, running)) = started {
        left.whole(running);
        left.stopped.remove(running);
    }
    since.iter().for_each(|line| left.read(line));
    left.settle();
    left.stopped.append(&mut left.imageless);
    left.stopped.append(&mut left.waiting);
    left.stopped
}

/// The seconds since the epoch of a line of pacman: `[2026-12-28T00:34:51+0100] [ALPM] ...`.
fn at(line: &str) -> Option<i64> {
    let (time, _) = line.strip_prefix('[')?.split_once("] ")?;
    Some(time.parse::<jiff::Timestamp>().ok()?.as_second())
}

/// What the log of pacman leaves open up to a line, in names of packages.
#[derive(Default)]
struct Left<'a> {
    kernels: &'a [String],
    /// Those of stopped transactions.
    stopped: BTreeSet<&'a str>,
    /// Those of completed ones, while an image is missing.
    waiting: BTreeSet<&'a str>,
    /// The kernels without their image.
    imageless: BTreeSet<&'a str>,
    /// The kernel an image is built for, and the first of its images, which it starts from.
    building: (&'a str, &'a str),
    /// The one being built only stands in for the first.
    spare: bool,
    /// Those of the transaction the line belongs to.
    changed: BTreeSet<&'a str>,
    /// It took kernels out of /boot, and the log does not name them.
    removing: bool,
    started: bool,
    completed: bool,
}

impl<'a> Left<'a> {
    fn read(&mut self, line: &'a str) {
        let Some((_, said)) = line.split_once(' ') else {
            return;
        };
        if let Some(event) = said.strip_prefix("[ALPM] ") {
            self.event(event);
        } else if let Some(step) = said.strip_prefix("[ALPM-SCRIPTLET] ==> ") {
            self.build(step);
        } else if said.starts_with("[PACMAN] Running ") && !self.started {
            // One that was killed logs no end. Beside a transaction another pacman only fails.
            self.settle();
        }
    }

    fn event(&mut self, event: &'a str) {
        match event {
            "running '60-mkinitcpio-remove.hook'..." => {
                self.settle();
                self.removing = true;
            }
            "transaction started" => {
                if self.started {
                    self.settle();
                }
                self.started = true;
            }
            "transaction completed" => {
                self.completed = true;
                // Without a kernel in its place it was removed for good.
                self.lose(|name, changed| changed.contains(name));
            }
            "transaction interrupted" | "transaction failed" => self.settle(),
            _ => {
                let mut words = event.split(' ');
                match (words.next(), words.next()) {
                    (Some("installed" | "upgraded" | "reinstalled" | "downgraded"), Some(name)) => {
                        self.changed.insert(name);
                    }
                    (Some("removed"), Some(name)) => {
                        self.stopped.remove(name);
                        self.waiting.remove(name);
                        self.whole(name);
                    }
                    _ => {}
                }
            }
        }
    }

    /// Takes a step of mkinitcpio.
    fn build(&mut self, step: &'a str) {
        if let Some(preset) = step.strip_prefix("Building image from preset: ") {
            let (file, image) = preset.split_once(".preset: ").unwrap_or_default();
            let kernel = file.rsplit('/').next().unwrap_or_default();
            self.spare = self.building.0 == kernel && self.building.1 != image;
            if !self.spare {
                self.building = (kernel, image);
            }
        }
        // A preset may outlive its kernel.
        let (kernel, _) = self.building;
        if self.spare || !self.kernels.iter().any(|name| name == kernel) {
            return;
        }
        if step.starts_with("Building image") || step.starts_with("Creating unified kernel image") {
            self.imageless.insert(kernel);
        } else if step.ends_with("mage generation successful")
            || step.starts_with("WARNING: errors were encountered")
        {
            self.whole(kernel);
        }
    }

    /// Of the kernels the transaction took away, those `lost` stay without an image until one is
    /// built.
    fn lose(&mut self, lost: impl Fn(&str, &BTreeSet<&str>) -> bool) {
        if std::mem::take(&mut self.removing) {
            let names = self.kernels.iter().map(String::as_str);
            self.imageless
                .extend(names.filter(|name| lost(name, &self.changed)));
        }
    }

    /// Nothing waits for an image once each kernel has one.
    fn whole(&mut self, kernel: &str) {
        self.imageless.remove(kernel);
        if self.imageless.is_empty() {
            self.waiting.clear();
        }
    }

    /// Ends the transaction, which was stopped where the log does not say otherwise.
    fn settle(&mut self) {
        self.lose(|_, _| true);
        if self.completed {
            self.stopped.retain(|name| !self.changed.contains(name));
            if self.imageless.is_empty() {
                self.changed.clear();
            }
            self.waiting.append(&mut self.changed);
        } else {
            self.stopped.append(&mut self.changed);
        }
        (self.started, self.completed) = (false, false);
        self.building = Default::default();
    }
}

#[cfg(test)]
mod tests {
    use super::unfinished;

    const PACMAN: &str = "[PACMAN] Running 'pacman -Syu'";
    const REMOVES: &str = "[ALPM] running '60-mkinitcpio-remove.hook'...";
    const STARTED: &str = "[ALPM] transaction started";
    const TREE: &str = "[ALPM] upgraded tree (2.3.1-1 -> 2.3.2-1)";
    const LINUX: &str = "[ALPM] upgraded linux (7.3.6.arch1-2 -> 7.3.11.arch1-2)";
    const COMPLETED: &str = "[ALPM] transaction completed";
    const INTERRUPTED: &str = "[ALPM] transaction interrupted";
    const PRESET: &str = "[ALPM-SCRIPTLET] ==> Building image from preset: /etc/mkinitcpio.d/linux.preset: 'default'";
    const EARLY: &str = "[ALPM-SCRIPTLET]   -> Early uncompressed CPIO image generation successful";
    const IMAGE: &str = "[ALPM-SCRIPTLET] ==> Initcpio image generation successful";
    const UNIFIES: &str = "[ALPM-SCRIPTLET] ==> Creating unified kernel image: '/boot/a.efi'";
    const UNIFIED: &str = "[ALPM-SCRIPTLET] ==> Unified kernel image generation successful";
    const HOOK: &str = "[ALPM] running 'dbus-reload.hook'...";

    /// A whole update of a kernel.
    const WHOLE: &[&str] = &[
        PACMAN, REMOVES, STARTED, TREE, LINUX, COMPLETED, PRESET, EARLY, IMAGE, UNIFIES, UNIFIED,
        HOOK,
    ];

    /// The second all lines are logged at.
    const LOGGED: i64 = 1_798_414_491;

    fn left_of(kernels: &[&str], started: Option<(i64, &str)>, lines: &[&str]) -> Vec<String> {
        let stamped = lines
            .iter()
            .map(|line| format!("[2026-12-28T00:34:51+0100] {line}\n"));
        let log = stamped.collect::<String>();
        let kernels: Vec<String> = kernels.iter().map(|kernel| kernel.to_string()).collect();
        let left = unfinished(&log, &kernels, started);
        left.into_iter().map(str::to_string).collect()
    }

    #[track_caller]
    fn assert_left(lines: &[&str], expected: &[&str]) {
        assert_eq!(left_of(&["linux"], None, lines), expected, "{lines:?}");
    }

    #[test]
    fn an_update_is_unfinished_from_a_stop_anywhere_in_it() {
        assert_left(&[], &[]);
        assert_left(WHOLE, &[]);
        // Killed before the kernel, after it, before its images and while each of them is built.
        for (lines, expected) in [
            (2, &["linux"][..]),
            (3, &["linux"]),
            (4, &["linux", "tree"]),
            (5, &["linux", "tree"]),
            (6, &["linux", "tree"]),
            (7, &["linux", "tree"]),
            (8, &["linux", "tree"]),
            (10, &["linux", "tree"]),
        ] {
            assert_left(&WHOLE[..lines], expected);
        }
        for end in [INTERRUPTED, "[ALPM] transaction failed"] {
            assert_left(&[STARTED, TREE, end], &["tree"]);
        }
        // Stopped while the image is built, pacman goes on with the next hook.
        assert_left(&[&WHOLE[..8], &[HOOK]].concat(), &["linux", "tree"]);
        // The image of one kernel is not that of the other.
        assert_left(&[&WHOLE[..9], &[PRESET]].concat(), &["linux", "tree"]);
    }

    #[test]
    fn a_stop_before_the_first_package_leaves_nothing() {
        assert_left(&[STARTED, INTERRUPTED], &[]);
        assert_left(&[STARTED], &[]);
    }

    #[test]
    fn only_completed_transactions_cover_a_stopped_one() {
        let stopped = [REMOVES, STARTED, TREE, LINUX, INTERRUPTED];
        let after = |lines: &[&'static str]| [&stopped[..], lines].concat();
        let other = "[ALPM] installed vim (9.2-1)";
        assert_left(
            &after(&[STARTED, other, COMPLETED]),
            &["linux", "tree", "vim"],
        );
        let again = "[ALPM] reinstalled linux (7.3.11.arch1-2)";
        let kernel = after(&[STARTED, again, COMPLETED, PRESET, IMAGE]);
        assert_left(&kernel, &["tree"]);
        assert_left(&[&kernel[..], &[STARTED, TREE]].concat(), &["tree"]);
        let rest = [&kernel[..], &[STARTED, TREE, COMPLETED]].concat();
        assert_left(&rest, &[]);
        let removed = [
            &kernel[..],
            &[STARTED, "[ALPM] removed tree (2.3.2-1)", COMPLETED],
        ];
        assert_left(&removed.concat(), &[]);
    }

    #[test]
    fn an_image_covers_what_completed_without_it() {
        let keyring = [
            STARTED,
            "[ALPM] upgraded archlinux-keyring (1-1 -> 2-1)",
            COMPLETED,
        ];
        let stopped = [&[PACMAN, REMOVES, PACMAN], &keyring[..]].concat();
        assert_left(&stopped, &["archlinux-keyring", "linux"]);
        let whole = [&stopped, WHOLE].concat();
        assert_left(&whole, &[]);
        assert_left(&[&whole, &WHOLE[..7]].concat(), &["linux", "tree"]);
    }

    #[test]
    fn no_image_is_awaited_that_never_comes() {
        let removed = "[ALPM] removed linux-lts (6.18.9-1)";
        assert_left(&[REMOVES, STARTED, removed, COMPLETED], &[]);
        let flawed = "[ALPM-SCRIPTLET] ==> WARNING: errors were encountered during the build. The image may not be complete.";
        assert_left(&[&WHOLE[..7], &[flawed]].concat(), &[]);
        // Of a preset without its kernel, whatever mkinitcpio says of it.
        for step in [FAILED, UNIFIES] {
            assert_left(&[WHOLE, &[OTHER, step]].concat(), &[]);
        }
    }

    #[test]
    fn the_first_image_of_a_kernel_decides_whether_it_starts() {
        let built = |steps: &[&'static str]| [&WHOLE[..6], steps].concat();
        for spare in [&[FAILED][..], &[UNIFIES, FAILED], &[]] {
            let spare = [&[PRESET, IMAGE, FALLBACK], spare].concat();
            assert_left(&built(&spare), &[]);
            assert_left(&built(&[&spare[..], &[HOOK]].concat()), &[]);
        }
        let missing = ["linux", "tree"];
        assert_left(&built(&[PRESET, FAILED, FALLBACK, IMAGE]), &missing);
        // Another hook builds them once more.
        let again = built(&[PRESET, IMAGE, FALLBACK, IMAGE, PRESET, FAILED]);
        assert_left(&again, &missing);
        let again = built(&[PRESET, FAILED, FALLBACK, IMAGE, PRESET, IMAGE]);
        assert_left(&again, &[]);
        // Of the next update, whose first may have another name.
        let next = [WHOLE, &built(&[FALLBACK, IMAGE])].concat();
        assert_left(&next, &[]);
    }

    const FALLBACK: &str = "[ALPM-SCRIPTLET] ==> Building image from preset: /etc/mkinitcpio.d/linux.preset: 'fallback'";
    const FAILED: &str = "[ALPM-SCRIPTLET] ==> ERROR: Initcpio image generation FAILED: 'bsdtar (write)' reported an error";
    const LTS: &str = "[ALPM] upgraded linux-lts (6.18.8-1 -> 6.18.9-1)";
    const VIM: &str = "[ALPM] removed vim (9.2-1)";
    const OTHER: &str = "[ALPM-SCRIPTLET] ==> Building image from preset: /etc/mkinitcpio.d/linux-lts.preset: 'default'";

    #[test]
    fn a_kernel_without_its_image_stays_unfinished_whatever_follows() {
        // Completed, and stopped before its image.
        let stopped = &WHOLE[..6];
        let after = |lines: &[&'static str]| [stopped, lines].concat();
        let removal = [PACMAN, STARTED, VIM, COMPLETED];
        assert_left(&after(&removal), &["linux", "tree"]);
        assert_left(&after(&removal).repeat(2), &["linux", "tree"]);
        let both = ["linux", "linux-lts"];
        let lts = after(&[PACMAN, REMOVES, STARTED, LTS, COMPLETED, OTHER, IMAGE]);
        let left = left_of(&both, None, &lts);
        assert!(left.contains(&"linux".into()), "{left:?}");
        // The other kernel gone for good.
        let gone = "[ALPM] removed linux-lts (6.18.9-1)";
        let gone = after(&[PACMAN, REMOVES, STARTED, gone, COMPLETED]);
        assert_left(&gone, &["linux", "tree"]);
        assert_left(&[&gone, WHOLE].concat(), &[]);
    }

    #[test]
    fn the_image_of_one_kernel_does_not_bring_back_another() {
        let both = ["linux", "linux-lts"];
        let left = |lines: &[&str]| left_of(&both, None, lines);
        let stopped = [REMOVES, STARTED, LINUX, INTERRUPTED];
        let others = [&stopped[..], &[STARTED, TREE, COMPLETED, OTHER, IMAGE]].concat();
        assert_eq!(left(&others)[0], "linux");
        // The log does not say which the hook took, so the other one may be gone as well.
        let again = [STARTED, LINUX, COMPLETED, PRESET, IMAGE];
        for end in [INTERRUPTED, "[ALPM] transaction failed"] {
            for stopped in [&[REMOVES, STARTED, LINUX, end][..], &[REMOVES, end]] {
                let one = [stopped, &again].concat();
                assert_eq!(left(&one), both);
                assert_eq!(left(&[&one[..], &[OTHER, IMAGE]].concat()), [""; 0]);
            }
        }
    }

    #[test]
    fn a_stop_before_the_first_package_names_the_kernels() {
        for stopped in [&[PACMAN, REMOVES][..], &[PACMAN, REMOVES, INTERRUPTED]] {
            assert_left(stopped, &["linux"]);
            let removal = [stopped, &[PACMAN, STARTED, VIM, COMPLETED]].concat();
            assert_left(&removal, &["linux"]);
            assert_left(&[stopped, WHOLE].concat(), &[]);
        }
        // mkinitcpio takes none where no kernel is installed.
        assert_eq!(left_of(&[], None, &[REMOVES, INTERRUPTED]), [""; 0]);
    }

    #[test]
    fn a_kernel_that_started_since_was_there() {
        let both = ["linux", "linux-lts"];
        for stopped in [&WHOLE[..5], &WHOLE[..6], &WHOLE[..2]] {
            let since = |boot, running| left_of(&both, Some((boot, running)), stopped);
            let missing = |left: &[String]| left.contains(&"linux".into());
            assert!(!missing(&since(LOGGED + 60, "linux")), "{stopped:?}");
            assert!(missing(&since(LOGGED - 60, "linux")), "{stopped:?}");
            assert!(missing(&since(LOGGED + 60, "linux-lts")), "{stopped:?}");
        }
        let started = left_of(&["linux"], Some((LOGGED + 60, "linux")), &WHOLE[..6]);
        assert_eq!(started, [""; 0]);
    }

    #[test]
    fn another_pacman_beside_an_update_does_not_stop_it() {
        let both = ["linux", "linux-lts"];
        let beside = [&WHOLE[..4], &[PACMAN], &WHOLE[4..]].concat();
        assert_eq!(left_of(&both, None, &beside), [""; 0]);
    }
}
