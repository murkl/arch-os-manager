//! Installed packages, repository search results and package details from pacman, and the
//! versions of a package.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Installed {
    pub name: String,
    pub version: String,
    pub explicit: bool,
    /// In no configured repository: from the AUR or built by hand.
    pub foreign: bool,
}

impl Installed {
    /// From what `pacman -Q` lists, `name version` a line, and the names `-Qqe` and `-Qqm` list
    /// of the explicit and the foreign ones, by name.
    pub fn list(all: &str, explicit: &str, foreign: &str) -> Vec<Installed> {
        let explicit: HashSet<&str> = explicit.lines().collect();
        let foreign: HashSet<&str> = foreign.lines().collect();
        let installed = |line: &str| {
            let (name, version) = line.split_once(' ')?;
            Some(Installed {
                name: name.into(),
                version: version.into(),
                explicit: explicit.contains(name),
                foreign: foreign.contains(name),
            })
        };
        let mut all: Vec<Installed> = all.lines().filter_map(installed).collect();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        all
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Found {
    pub repo: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub installed: bool,
}

/// `pacman -Ss`: a `repo/name version [installed]` line, then the indented description.
pub fn parse_search(out: &str) -> Vec<Found> {
    let mut found: Vec<Found> = Vec::new();
    for line in out.lines() {
        if let Some(description) = line.strip_prefix("    ") {
            if let Some(last) = found.last_mut() {
                if !last.description.is_empty() {
                    last.description.push(' ');
                }
                last.description.push_str(description.trim());
            }
            continue;
        }
        let mut words = line.split_whitespace();
        let (Some(id), Some(version)) = (words.next(), words.next()) else {
            continue;
        };
        let Some((repo, name)) = id.split_once('/') else {
            continue;
        };
        found.push(Found {
            repo: repo.into(),
            name: name.into(),
            version: version.into(),
            description: String::new(),
            installed: line.contains("[installed"),
        });
    }
    found
}

/// `pacman -Si` and `-Qi`: `Key : value`, a value continued on indented lines.
pub fn parse_info(out: &str) -> Vec<(String, String)> {
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in out.lines() {
        match line.split_once(" : ") {
            Some((key, value)) if !line.starts_with(' ') => {
                fields.push((key.trim().into(), value.trim().into()))
            }
            _ => {
                if let Some(last) = fields.last_mut()
                    && !line.trim().is_empty()
                {
                    last.1 = format!("{} {}", last.1, line.trim());
                }
            }
        }
    }
    fields
}

pub fn field<'a>(fields: &'a [(String, String)], key: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .filter(|v| *v != "None")
}

/// A date as pacman prints it in the C locale, `Sat Oct 24 15:09:41 2026`, as the day
/// `2026-10-24`. Any other wording stays as it is.
pub fn day(text: &str) -> String {
    jiff::civil::DateTime::strptime("%a %b %e %H:%M:%S %Y", text)
        .map_or_else(|_| text.to_string(), |d| d.strftime("%Y-%m-%d").to_string())
}

/// What someone typed, as a literal for pacman's regular expression search.
pub fn escape_regex(q: &str) -> String {
    q.chars().fold(String::new(), |mut s, c| {
        if r"\.+*?()|[]{}^$".contains(c) {
            s.push('\\');
        }
        s.push(c);
        s
    })
}

/// A version a package can be put back to: in the cache, or in the Arch Linux Archive.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Version {
    pub version: String,
    /// A path in the cache or an address in the archive, which pacman -U is given.
    pub location: String,
    pub cached: bool,
}

/// The versions `packages versions` lists, newest first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Versions {
    pub versions: Vec<Version>,
    /// The archive could not be asked, so only the cache is listed.
    pub unreachable: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_versions_and_whether_the_archive_answered() {
        let told = r#"{"versions":[
            {"version":"1:1.18.4-1","location":"/var/cache/pacman/pkg/flatpak-1:1.18.4-1-x86_64.pkg.tar.zst","cached":true},
            {"version":"1.12.0-1","location":"https://archive.archlinux.org/packages/f/flatpak/flatpak-1.12.0-1-x86_64.pkg.tar.xz","cached":false}
        ],"unreachable":false}"#;
        let all: Versions = serde_json::from_str(told).unwrap();
        let v = &all.versions;
        assert_eq!((v[0].version.as_str(), v[0].cached), ("1:1.18.4-1", true));
        assert_eq!((v[1].version.as_str(), v[1].cached), ("1.12.0-1", false));
        assert!(!all.unreachable);
        let offline = Versions {
            versions: vec![v[0].clone()],
            unreachable: true,
        };
        let told = serde_json::to_string(&offline).unwrap();
        assert_eq!(serde_json::from_str::<Versions>(&told).unwrap(), offline);
    }

    #[test]
    fn a_date_of_pacman_reads_as_its_day() {
        assert_eq!(day("Thu Jan 15 12:00:00 2026"), "2026-01-15");
        assert_eq!(day("Mon Feb  2 08:30:00 2026"), "2026-02-02");
        // In another language it stays as pacman wrote it.
        let german = "Do 15 Jan 2026 12:00:00 CET";
        assert_eq!(day(german), german);
    }

    #[test]
    fn what_someone_typed_is_searched_as_it_stands() {
        for (typed, literal) in [
            ("linux-zen", "linux-zen"),
            ("libc++", r"libc\+\+"),
            ("gtk.", r"gtk\."),
            ("^(a|b)$", r"\^\(a\|b\)\$"),
            ("x[0-9]{2}*?", r"x\[0-9\]\{2\}\*\?"),
            (r"a\b", r"a\\b"),
        ] {
            assert_eq!(escape_regex(typed), literal);
        }
    }
}
