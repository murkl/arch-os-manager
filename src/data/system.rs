//! The machine at a glance: name, a pending restart, what runs.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct System {
    pub hostname: String,
    /// The running kernel's modules are gone: a kernel update waits for a restart, unless none would
    /// start.
    pub reboot: bool,
    /// A stopped transaction left no kernel in /boot: the system does not start again.
    pub kernel_missing: bool,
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

/// Whether the log of pacman tells of a kernel that did not come back into /boot, which only root
/// can read. The first hook of an update takes the old one away, one after it builds the image of
/// the new one, and a stop leaves that out, as does every later update without a kernel.
/// `kernels` are the packages of those installed, `started` the running one and its boot, which
/// proves that it was there.
pub fn kernel_missing(log: &str, kernels: &[String], started: Option<(i64, &str)>) -> bool {
    let mut missing: BTreeSet<&str> = BTreeSet::new();
    // What the running transaction may have taken away, and what it brought anew.
    let (mut removing, mut replaced) = (Vec::new(), Vec::new());
    // The kernel an image is built for, and whether the unified one that holds it may follow.
    let (mut building, mut unfinished) = ("", false);
    for line in log.lines() {
        let Some((time, said)) = line.split_once(' ') else {
            continue;
        };
        if said.starts_with("[PACMAN] Running ") {
            // One that was killed logs no end.
            missing.extend(removing.drain(..));
        } else if let Some(event) = said.strip_prefix("[ALPM] ") {
            let changed = event.split(' ').nth(1).unwrap_or_default();
            match event {
                "running '60-mkinitcpio-remove.hook'..." => {
                    let since = started.filter(|(boot, _)| at(time).is_some_and(|at| at < *boot));
                    let kernels = kernels.iter().map(String::as_str);
                    removing = kernels
                        .filter(|kernel| since.is_none_or(|(_, running)| running != *kernel))
                        .collect();
                    replaced.clear();
                }
                // Without a kernel in its place it was removed for good.
                "transaction completed" => {
                    let lost = removing
                        .drain(..)
                        .filter(|kernel| replaced.contains(kernel));
                    missing.extend(lost);
                }
                // The hook does not name what it took, so before the first kernel it may be any.
                "transaction interrupted" | "transaction failed" => {
                    let lost = removing.drain(..);
                    missing.extend(lost.filter(|k| replaced.is_empty() || replaced.contains(k)));
                }
                _ if event.starts_with("removed ") => {}
                _ if kernels.iter().any(|kernel| kernel == changed) => replaced.push(changed),
                _ => {}
            }
        } else if let Some(step) = said.strip_prefix("[ALPM-SCRIPTLET] ==> ") {
            if let Some(preset) = step.strip_prefix("Building image from preset: ") {
                let file = preset.split(".preset").next().unwrap_or_default();
                building = file.rsplit('/').next().unwrap_or_default();
            } else if step == "Initcpio image generation successful"
                || step.starts_with("WARNING: errors were encountered during the build.")
            {
                unfinished = missing.remove(building);
            } else if step.starts_with("Creating unified kernel image") && unfinished {
                missing.insert(building);
            } else if step == "Unified kernel image generation successful" {
                unfinished = false;
                missing.remove(building);
            }
        }
    }
    !missing.is_empty() || !removing.is_empty()
}

/// The seconds since the epoch of a time as pacman logs it: `[2026-12-28T00:34:51+0100]`.
fn at(time: &str) -> Option<i64> {
    let time = time.strip_prefix('[')?.strip_suffix(']')?;
    Some(time.parse::<jiff::Timestamp>().ok()?.as_second())
}

#[cfg(test)]
mod tests {
    use super::kernel_missing;

    const REMOVES: &str = "[ALPM] running '60-mkinitcpio-remove.hook'...";
    const BUILDS: &str = "[ALPM] running '90-mkinitcpio-install.hook'...";
    const UPGRADES: &str = "[ALPM] upgraded linux (7.3.8.arch1-1 -> 7.3.11.arch1-2)";
    const COMPLETED: &str = "[ALPM] transaction completed";
    const INTERRUPTED: &str = "[ALPM] transaction interrupted";
    const PRESET: &str = "[ALPM-SCRIPTLET] ==> Building image from preset: /etc/mkinitcpio.d/linux.preset: 'default'";
    const IMAGE: &str = "[ALPM-SCRIPTLET] ==> Initcpio image generation successful";
    const UNIFIES: &str = "[ALPM-SCRIPTLET] ==> Creating unified kernel image: '/boot/a.efi'";
    const UNIFIED: &str = "[ALPM-SCRIPTLET] ==> Unified kernel image generation successful";
    const PACMAN: &str = "[PACMAN] Running 'pacman -Su'";
    const OTHER: &str = "[ALPM] upgraded linux-firmware (1-1 -> 2-1)";

    /// The second all lines are logged at.
    const LOGGED: i64 = 1_798_414_491;

    fn missing_of(kernels: &[&str], started: Option<(i64, &str)>, lines: &[&str]) -> bool {
        let stamped = lines
            .iter()
            .map(|l| format!("[2026-12-28T00:34:51+0100] {l}\n"));
        let kernels: Vec<String> = kernels.iter().map(|k| k.to_string()).collect();
        kernel_missing(&stamped.collect::<String>(), &kernels, started)
    }

    fn missing(lines: &[&str]) -> bool {
        missing_of(&["linux"], None, lines)
    }

    #[test]
    fn a_kernel_is_missing_from_a_stop_until_its_image_is_built() {
        for (lines, expected) in [
            (&[][..], false),
            (&[OTHER, COMPLETED], false),
            (&[OTHER, INTERRUPTED], false),
            (
                &[REMOVES, UPGRADES, COMPLETED, BUILDS, PRESET, IMAGE],
                false,
            ),
            // Stopped before the kernel, after it and while its image is built.
            (&[REMOVES, INTERRUPTED], true),
            (&[REMOVES, UPGRADES, INTERRUPTED], true),
            (&[REMOVES, UPGRADES, "[ALPM] transaction failed"], true),
            (&[REMOVES, UPGRADES, COMPLETED], true),
            (&[REMOVES, UPGRADES, COMPLETED, BUILDS], true),
            // Killed, alone and before another update.
            (&[REMOVES, UPGRADES], true),
            (&[REMOVES, UPGRADES, PACMAN, OTHER, COMPLETED], true),
        ] {
            assert_eq!(missing(lines), expected, "{lines:?}");
        }
    }

    #[test]
    fn an_update_without_a_kernel_does_not_bring_it_back() {
        let stopped = [
            PACMAN,
            REMOVES,
            UPGRADES,
            INTERRUPTED,
            PACMAN,
            OTHER,
            COMPLETED,
        ];
        assert!(missing(&stopped));
        let again = "[ALPM] reinstalled linux (7.3.11.arch1-2)";
        let repaired = [
            &stopped[..],
            &[PACMAN, again, COMPLETED, BUILDS, PRESET, IMAGE],
        ]
        .concat();
        assert!(!missing(&repaired));
    }

    #[test]
    fn a_unified_image_counts_once_it_is_whole() {
        let built = [REMOVES, UPGRADES, COMPLETED, BUILDS, PRESET, IMAGE, UNIFIES];
        assert!(missing(&built));
        // The fallback image after it is one more.
        let whole = [&built[..], &[UNIFIED]].concat();
        assert!(!missing(&whole));
        assert!(!missing(&[&whole[..], &[IMAGE, UNIFIES]].concat()));
    }

    #[test]
    fn a_kernel_removed_for_good_is_not_missing() {
        let removed = "[ALPM] removed linux-lts (6.18.9-1)";
        assert!(!missing(&[REMOVES, removed, COMPLETED]));
    }

    #[test]
    fn a_kernel_that_started_since_was_there() {
        for stopped in [&[REMOVES, UPGRADES, INTERRUPTED][..], &[REMOVES, UPGRADES]] {
            let since = |boot, running| missing_of(&["linux"], Some((boot, running)), stopped);
            assert!(!since(LOGGED + 60, "linux"));
            assert!(since(LOGGED - 60, "linux"));
            let both = ["linux", "linux-lts"];
            assert!(missing_of(&both, Some((LOGGED + 60, "linux-lts")), stopped));
        }
    }

    #[test]
    fn the_image_of_one_kernel_does_not_bring_back_another() {
        let both = ["linux", "linux-lts"];
        let other = PRESET.replace("linux.preset", "linux-lts.preset");
        let stopped = [REMOVES, UPGRADES, INTERRUPTED];
        let others = [&stopped[..], &[OTHER, COMPLETED, BUILDS, &other, IMAGE]].concat();
        assert!(missing_of(&both, None, &others));
        // The other one was not part of the stopped update.
        let own = [&stopped[..], &[BUILDS, PRESET, IMAGE]].concat();
        assert!(!missing_of(&both, None, &own));
        // Before the first of them, it may be either.
        let early = [REMOVES, INTERRUPTED, BUILDS, PRESET, IMAGE];
        assert!(missing_of(&both, None, &early));
        assert!(!missing_of(
            &both,
            None,
            &[&early[..], &[&other, IMAGE]].concat()
        ));
    }
}
