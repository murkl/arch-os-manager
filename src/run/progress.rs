//! What pacman, makepkg and their helpers are doing, read from their lines.

use crate::i18n::t;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Sync,
    Download,
    Verify,
    Install,
    Remove,
    Hooks,
    Build,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Sync => t("Syncing the package databases"),
            Phase::Download => t("Downloading"),
            Phase::Verify => t("Checking the packages"),
            Phase::Install => t("Installing"),
            Phase::Remove => t("Removing"),
            Phase::Hooks => t("Finishing"),
            Phase::Build => t("Building"),
        }
    }

    /// Where it lies in a transaction, as long as it takes in a usual update.
    fn span(self) -> (f64, f64) {
        match self {
            Phase::Sync => (0.0, 0.1),
            Phase::Download | Phase::Build => (0.1, 0.6),
            Phase::Verify => (0.6, 0.65),
            Phase::Install | Phase::Remove => (0.65, 0.95),
            Phase::Hooks => (0.95, 1.0),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub phase: Option<Phase>,
    /// How many of `total` are through. pacman ends the line of a package at 100 %, but names
    /// a hook as it starts.
    pub done: u32,
    pub total: u32,
    /// The package being worked on, where the line names one.
    pub item: String,
    /// The share of the bytes in a download, which tells more than its packages.
    bytes: Option<f64>,
    /// Among the hooks before the packages change.
    early: bool,
}

impl Progress {
    pub fn feed(&mut self, line: &str) {
        let line = line.trim();
        let section = |p: Phase| Progress {
            phase: Some(p),
            ..Progress::default()
        };
        if line.starts_with(":: Synchronizing package databases") {
            *self = section(Phase::Sync);
        } else if line.starts_with(":: Retrieving packages") {
            *self = section(Phase::Download);
        } else if line.starts_with(":: Running pre-transaction hooks") {
            *self = Progress {
                early: true,
                ..section(Phase::Hooks)
            };
        } else if line.starts_with(":: Running post-transaction hooks") {
            *self = section(Phase::Hooks);
        } else if line.starts_with(":: Processing package changes") {
            *self = section(Phase::Install);
        } else if let Some(rest) = line.strip_prefix("==> Making package: ") {
            *self = Progress {
                item: rest.split_whitespace().next().unwrap_or_default().into(),
                ..section(Phase::Build)
            };
        } else if let Some(i) = line.find("Total (") {
            if let Some((done, total, _)) = counter(&line[i + 6..]) {
                *self = Progress {
                    done,
                    total,
                    bytes: percent(line),
                    ..section(Phase::Download)
                };
            }
        } else if let Some((done, total, rest)) = counter(line) {
            let mut words = rest.split_whitespace();
            let verb = words.next().unwrap_or_default();
            let phase = match verb {
                "checking" | "loading" => Phase::Verify,
                "installing" | "upgrading" | "reinstalling" | "downgrading" => Phase::Install,
                "removing" => Phase::Remove,
                _ if self.phase == Some(Phase::Hooks) => Phase::Hooks,
                _ => return,
            };
            let item = match phase {
                Phase::Install | Phase::Remove => words
                    .next()
                    .unwrap_or_default()
                    .trim_end_matches("...")
                    .to_string(),
                _ => String::new(),
            };
            *self = Progress {
                phase: Some(phase),
                done: match phase {
                    Phase::Hooks => done.saturating_sub(1),
                    _ => done,
                },
                total,
                item,
                early: self.early && phase == Phase::Hooks,
                bytes: None,
            };
        }
    }

    /// How much of the transaction is through, none before its first phase.
    pub fn share(&self) -> Option<f64> {
        let (from, to) = self.phase?.span();
        if self.early {
            return Some(Phase::Install.span().0);
        }
        let within = self.bytes.or(share(self.done, self.total));
        Some(from + (to - from) * within.unwrap_or(0.0))
    }
}

/// The share a line ends with, such as `[####  ]  37%`.
fn percent(line: &str) -> Option<f64> {
    let last = line.split_whitespace().next_back()?;
    let percent: f64 = last.strip_suffix('%')?.parse().ok()?;
    Some((percent / 100.0).clamp(0.0, 1.0))
}

/// How much of `total` is through, none without a count.
pub fn share(done: u32, total: u32) -> Option<f64> {
    (total > 0).then(|| f64::from(done.min(total)) / f64::from(total))
}

/// `( 3/45) rest` as 3, 45 and the rest.
fn counter(s: &str) -> Option<(u32, u32, &str)> {
    let inner = s.strip_prefix('(')?;
    let (count, rest) = inner.split_once(')')?;
    let (done, total) = count.split_once('/')?;
    Some((
        done.trim().parse().ok()?,
        total.trim().parse().ok()?,
        rest.trim(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transaction_fills_once_from_its_first_line_to_its_last() {
        let mut progress = Progress::default();
        assert_eq!(progress.share(), None);
        let mut last = 0.0;
        // What pacman says, with the share of the download from its bytes.
        for (line, percent) in [
            (":: Synchronizing package databases...", 0),
            (":: Starting full system upgrade...", 0),
            (":: Retrieving packages...", 10),
            (
                " Total ( 0/29)    0.0   B  0.00   B/s 00:00 [Co  o  o  ]   0%",
                10,
            ),
            (
                " Total ( 2/29)   12.1 MiB  2045 KiB/s 00:10 [--c o  o  ]  38%",
                29,
            ),
            (
                " Total (29/29)   32.3 MiB  1963 KiB/s 00:17 [---------] 100%",
                60,
            ),
            ("(29/29) checking keys in keyring     [---------] 100%", 65),
            (":: Running pre-transaction hooks...", 65),
            ("(1/1) Performing snapper pre snapshots", 65),
            (":: Processing package changes...", 65),
            ("(10/30) upgrading fzf                [---------] 100%", 75),
            ("(30/30) upgrading zsh                [---------] 100%", 95),
            (":: Running post-transaction hooks...", 95),
            ("(3/5) Updating fontconfig cache...", 97),
        ] {
            progress.feed(line);
            let share = progress.share().unwrap();
            assert_eq!((share * 100.0).round(), f64::from(percent), "{line}");
            assert!(share >= last, "{line}");
            last = share;
        }
    }
}
