//! Pending updates of every source.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Repo,
    Aur,
    Flatpak,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Update {
    pub source: Source,
    /// The package, or the Flatpak's id, as `id//branch` where it is pending in two branches.
    pub name: String,
    /// Empty where the source does not say.
    pub old: String,
    pub new: String,
    /// The name Flatpak shows, and the branch. Empty for a package.
    pub title: String,
    pub branch: String,
}

/// The updates found, and the sources that could not be asked.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub updates: Vec<Update>,
    pub failed: Vec<Source>,
}

impl Pending {
    /// Nothing is pending, as every source said.
    pub fn none(&self) -> bool {
        self.updates.is_empty() && self.failed.is_empty()
    }
}

/// checkupdates format for `system-manager check`, an AUR package as `aur/name`, a Flatpak as
/// `flatpak/id`. An unknown version is `?`, as arch-update counts only lines with a word on each
/// side of the arrow.
pub fn checkupdates_format(updates: &[Update]) -> String {
    fn known(v: &str) -> &str {
        if v.is_empty() { "?" } else { v }
    }
    updates
        .iter()
        .map(|u| {
            let source = match u.source {
                Source::Repo => "",
                Source::Aur => "aur/",
                Source::Flatpak => "flatpak/",
            };
            format!(
                "{source}{} {} -> {}\n",
                u.name,
                known(&u.old),
                known(&u.new)
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(source: Source, name: &str, old: &str, new: &str) -> Update {
        Update {
            source,
            name: name.into(),
            old: old.into(),
            new: new.into(),
            title: String::new(),
            branch: String::new(),
        }
    }

    #[test]
    fn prints_all_sources_and_an_unknown_version_as_a_question_mark() {
        let u = [
            update(Source::Repo, "linux-zen", "7.2.8.zen1-1", "7.2.9.zen1-1"),
            update(Source::Aur, "paru", "2.0.0-1", "2.1.0-1"),
            Update {
                title: "App One".into(),
                branch: "stable".into(),
                ..update(Source::Flatpak, "com.x.App", "", "")
            },
        ];
        assert_eq!(
            checkupdates_format(&u),
            "linux-zen 7.2.8.zen1-1 -> 7.2.9.zen1-1\naur/paru 2.0.0-1 -> 2.1.0-1\nflatpak/com.x.App ? -> ?\n"
        );
    }

    #[test]
    fn a_source_that_could_not_be_asked_is_told_beside_the_others() {
        let pending = Pending {
            updates: vec![update(Source::Repo, "linux", "1-1", "2-1")],
            failed: vec![Source::Aur, Source::Flatpak],
        };
        let told = serde_json::to_string(&pending).unwrap();
        assert_eq!(
            told,
            r#"{"updates":[{"source":"repo","name":"linux","old":"1-1","new":"2-1","title":"","branch":""}],"failed":["aur","flatpak"]}"#
        );
        assert_eq!(serde_json::from_str::<Pending>(&told).unwrap(), pending);
    }
}
