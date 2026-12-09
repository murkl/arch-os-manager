//! Which optional packages are there and working, and what of the system they need.

use std::collections::BTreeSet;

use crate::script::{Failure, Optional, meta, op, query};
use crate::settings::{AUR_HELPERS, DIFF_TOOLS};

/// Every optional package as group, name and what the yaml says of it, by group and then by
/// name.
pub fn packages() -> impl Iterator<Item = (&'static str, &'static str, &'static Optional)> {
    meta("features")
        .optional
        .iter()
        .flat_map(|(group, packages)| {
            packages
                .iter()
                .map(move |(name, package)| (group.as_str(), name.as_str(), package))
        })
}

/// The group of an optional package and what the yaml says of it.
pub fn package(name: &str) -> Option<(&'static str, &'static Optional)> {
    packages()
        .find(|(_, n, _)| *n == name)
        .map(|(group, _, package)| (group, package))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Working, with the installed version where pacman knows it.
    Ok(String),
    Missing,
    /// Installed, but it did not answer.
    Broken,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Features {
    pub list: Vec<(String, Status)>,
    /// The facts of the system that hold, such as a desktop.
    pub facts: BTreeSet<String>,
}

impl Features {
    pub fn load() -> Result<Features, Failure> {
        let args: Vec<String> = packages()
            .map(|(_, p, _)| p.to_string())
            .chain(meta("features").facts.keys().map(|f| format!("@{f}")))
            .collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        Ok(Features::parse(&query(op::FEATURES_PROBE, &args)?))
    }

    pub fn parse(out: &str) -> Features {
        let mut features = Features::default();
        for line in out.lines() {
            let mut f = line.split('\t');
            let (Some(name), Some(status)) = (f.next(), f.next()) else {
                continue;
            };
            if let Some(fact) = name.strip_prefix('@') {
                if status == "ok" {
                    features.facts.insert(fact.to_string());
                }
                continue;
            }
            let status = match status {
                "ok" => Status::Ok(f.next().unwrap_or_default().to_string()),
                "broken" => Status::Broken,
                _ => Status::Missing,
            };
            features.list.push((name.to_string(), status));
        }
        features
    }

    /// Why something that needs a fact is not offered, untranslated, none while it holds.
    pub fn lacks(&self, fact: &str) -> Option<&'static str> {
        if self.facts.contains(fact) {
            return None;
        }
        meta("features").facts.get(fact).map(String::as_str)
    }

    /// Why a package is not offered, untranslated, none when it is.
    pub fn unmet(&self, package: &str) -> Option<&'static str> {
        let fact = self::package(package)?.1.fact.as_deref()?;
        self.lacks(fact)
    }

    pub fn ok(&self, package: &str) -> bool {
        self.list
            .iter()
            .any(|(p, s)| p == package && matches!(s, Status::Ok(_)))
    }

    /// Whether a package is installed but did not answer.
    pub fn broken(&self, package: &str) -> bool {
        self.list
            .iter()
            .any(|(p, s)| p == package && *s == Status::Broken)
    }

    /// The helper scripts get: the chosen one where installed, else the first that works, else
    /// the first installed. One that no longer starts, as after a pacman update until it is
    /// rebuilt, still counts, so the AUR fails with its error instead of being left out.
    pub fn aur_helper(&self, chosen: Option<&str>) -> Option<&'static str> {
        let installed = |h: &&str| self.ok(h) || self.broken(h);
        match chosen {
            Some("none") => None,
            Some(h) => AUR_HELPERS.into_iter().filter(installed).find(|x| *x == h),
            None => AUR_HELPERS
                .into_iter()
                .find(|x| self.ok(x))
                .or_else(|| AUR_HELPERS.into_iter().find(installed)),
        }
    }

    /// The diff tool scripts get: the chosen one where it works, else the first that works.
    pub fn diff_tool(&self, chosen: Option<&str>) -> Option<&'static str> {
        DIFF_TOOLS
            .into_iter()
            .filter(|t| self.ok(t))
            .find(|t| chosen.is_none_or(|c| c == *t))
    }

    /// Whether scripts update Flatpak: as chosen where it is there.
    pub fn flatpak(&self, updates: bool) -> bool {
        updates && self.ok("flatpak")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shown as a sentence above the package's state.
    #[test]
    fn every_package_says_in_a_sentence_what_it_adds() {
        for (_, name, package) in packages() {
            let adds = &package.adds;
            let first = adds.chars().next().unwrap_or(' ');
            assert!(
                first.is_uppercase() && adds.ends_with('.'),
                "{name}: {adds}"
            );
        }
    }

    #[test]
    fn the_pkgbuild_offers_exactly_the_probed_packages() {
        let pkgbuild = include_str!("../../aur/PKGBUILD");
        let block = pkgbuild
            .split("optdepends=(")
            .nth(1)
            .and_then(|b| b.split(')').next())
            .unwrap();
        let mut offered: Vec<&str> = block
            .lines()
            .filter_map(|l| {
                l.trim()
                    .strip_prefix('\'')
                    .and_then(|l| l.split(':').next())
            })
            .collect();
        offered.sort();
        let mut probed: Vec<&str> = packages()
            .filter(|(_, _, package)| !package.extension)
            .map(|(_, name, _)| name)
            .collect();
        probed.sort();
        assert_eq!(offered, probed);
        assert!(pkgbuild.contains(&format!("url='{}'", env!("CARGO_PKG_REPOSITORY"))));
    }

    #[test]
    fn names_each_package_once_in_one_of_three_groups() {
        let mut names: Vec<&str> = packages().map(|(_, name, _)| name).collect();
        names.sort();
        let all = names.len();
        names.dedup();
        assert_eq!(names.len(), all, "a package under two groups: {names:?}");
        for helper in AUR_HELPERS {
            assert!(packages().any(|(group, name, _)| group == "packages" && name == helper));
        }
        let mut diff: Vec<&str> = packages()
            .filter(|(group, ..)| *group == "diff")
            .map(|(_, name, _)| name)
            .collect();
        let mut tools = DIFF_TOOLS.to_vec();
        diff.sort();
        tools.sort();
        assert_eq!(diff, tools);
        assert!(packages().all(|(group, ..)| ["packages", "desktop", "diff"].contains(&group)));
        assert_eq!(packages().filter(|(_, _, p)| p.extension).count(), 1);
    }

    #[test]
    fn offers_a_package_only_where_what_it_needs_holds() {
        let on_a_desktop = Features::parse("meld\tmissing\n@desktop\tok\n@gnome\tmissing\n");
        assert_eq!(on_a_desktop.unmet("meld"), None);
        assert_eq!(on_a_desktop.unmet("fwupd"), None);
        assert_eq!(on_a_desktop.lacks("gnome"), Some("needs GNOME"));
        assert!(on_a_desktop.list.iter().all(|(p, _)| !p.starts_with('@')));
        let headless = Features::parse("meld\tmissing\n@desktop\tmissing\n");
        assert_eq!(headless.unmet("meld"), Some("needs a desktop"));
    }

    #[test]
    fn reads_the_probe_and_picks_paru_first() {
        let f =
            Features::parse("paru\tok\t2.1.0-1\nyay\tok\t12.5.0-1\nmeld\tmissing\nfwupd\tbroken\n");
        assert!(f.ok("paru") && f.ok("yay") && !f.ok("meld") && !f.ok("fwupd"));
        assert_eq!(f.aur_helper(None), Some("paru"));
        assert_eq!(f.aur_helper(Some("yay")), Some("yay"));
        assert_eq!(f.aur_helper(Some("none")), None);
        let only_yay = Features::parse("paru\tmissing\nyay\tok\t12\n");
        assert_eq!(only_yay.aur_helper(Some("paru")), None);
        assert_eq!(only_yay.aur_helper(None), Some("yay"));
        let flatpak = Features::parse("flatpak\tok\t1:1.18.4-1\n");
        assert!(flatpak.flatpak(true) && !flatpak.flatpak(false));
        assert!(!f.flatpak(true), "without flatpak nothing is updated");
    }

    /// Meld first, a chosen one only where it works.
    #[test]
    fn takes_the_chosen_diff_tool_else_the_first_that_works() {
        let f = Features::parse("meld\tok\t3.22-1\nkdiff3\tmissing\nvim\tok\t9.1-1\n");
        assert_eq!(f.diff_tool(None), Some("meld"));
        assert_eq!(f.diff_tool(Some("vim")), Some("vim"));
        assert_eq!(f.diff_tool(Some("kdiff3")), None);
        let only_vim = Features::parse("meld\tbroken\nvim\tok\t9.1-1\n");
        assert_eq!(only_vim.diff_tool(None), Some("vim"));
        assert_eq!(Features::parse("").diff_tool(None), None);
    }

    /// A helper that no longer starts, as after a pacman update until it is rebuilt, is still
    /// given, so the AUR fails with its error instead of being left out.
    #[test]
    fn a_helper_that_no_longer_starts_is_still_given() {
        let broken = Features::parse("paru\tbroken\nyay\tmissing\n");
        assert!(broken.broken("paru") && !broken.broken("yay"));
        assert_eq!(broken.aur_helper(None), Some("paru"));
        assert_eq!(broken.aur_helper(Some("paru")), Some("paru"));
        assert_eq!(broken.aur_helper(Some("yay")), None);
        assert_eq!(broken.aur_helper(Some("none")), None);
        let both = Features::parse("paru\tbroken\nyay\tok\t12.5.0-1\n");
        assert_eq!(both.aur_helper(None), Some("yay"), "a working one first");
        assert_eq!(both.aur_helper(Some("paru")), Some("paru"));
    }
}
