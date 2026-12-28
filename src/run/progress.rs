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
        } else if line.starts_with(":: Running pre-transaction hooks")
            || line.starts_with(":: Running post-transaction hooks")
        {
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
            };
        }
    }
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
