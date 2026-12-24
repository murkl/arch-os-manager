//! Which optional packages are there and working, and what of the system they need.

use std::collections::BTreeSet;

use crate::ops;
use crate::ops::features::{FACTS, OPTIONAL, Optional};
use crate::run::{Failure, query};
use crate::settings::{AUR_HELPERS, DIFF_TOOLS};

/// Every optional package as group, name and what is declared of it, by group and then by name.
pub fn packages() -> impl Iterator<Item = (&'static str, &'static str, &'static Optional)> {
    OPTIONAL.iter().flat_map(|(group, packages)| {
        let named = |package: &'static Optional| (*group, package.name, package);
        packages.iter().map(named)
    })
}

/// The group of an optional package and what is declared of it.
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
            .chain(FACTS.iter().map(|fact| format!("@{}", fact.name)))
            .collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        Ok(Features::parse(&query(ops::features::PROBE, &args)?))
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
        let declared = FACTS.iter().find(|declared| declared.name == fact);
        declared.map(|declared| declared.why)
    }

    /// Why a package is not offered, untranslated, none when it is.
    pub fn unmet(&self, package: &str) -> Option<&'static str> {
        let fact = self::package(package)?.1.fact?;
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

    /// The helper operations get: the chosen one, none where it is not installed. With none
    /// chosen the first that works, else the first installed. One that no longer starts, as
    /// after a pacman update until it is rebuilt, still counts, so the AUR fails with its error
    /// instead of being left out.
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

    /// The diff tool operations get: the chosen one where it works, else the first that works.
    pub fn diff_tool(&self, chosen: Option<&str>) -> Option<&'static str> {
        let works = || DIFF_TOOLS.into_iter().filter(|t| self.ok(t));
        works()
            .find(|t| chosen == Some(*t))
            .or_else(|| works().next())
    }

    /// Whether operations update Flatpak: as chosen where it is there.
    pub fn flatpak(&self, updates: bool) -> bool {
        updates && self.ok("flatpak")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chosen_diff_tool_that_does_not_work_gives_way_to_the_first_that_does() {
        let of = |out| Features::parse(out);
        let all = of("meld\tbroken\nkdiff3\tok\nvim\tok");
        assert_eq!(all.diff_tool(Some("vim")), Some("vim"));
        assert_eq!(all.diff_tool(None), Some("kdiff3"));
        assert_eq!(all.diff_tool(Some("meld")), Some("kdiff3"));
        assert_eq!(of("meld\tbroken").diff_tool(Some("meld")), None);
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
}
