//! Installed packages, repository search results and package details from pacman.

use std::collections::HashSet;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Installed {
    pub name: String,
    pub version: String,
    pub explicit: bool,
    /// In no configured repository: from the AUR or built by hand.
    pub foreign: bool,
}

pub fn parse_installed(out: &str) -> Vec<Installed> {
    let mut all: Vec<Installed> = Vec::new();
    let (mut explicit, mut foreign) = (Vec::new(), Vec::new());
    for line in out.lines() {
        let mut f = line.split('\t');
        match (f.next(), f.next(), f.next()) {
            (Some("pkg"), Some(name), Some(version)) => all.push(Installed {
                name: name.into(),
                version: version.into(),
                ..Installed::default()
            }),
            (Some("explicit"), Some(name), _) => explicit.push(name),
            (Some("foreign"), Some(name), _) => foreign.push(name),
            _ => {}
        }
    }
    let (explicit, foreign): (HashSet<&str>, HashSet<&str>) = (
        explicit.into_iter().collect(),
        foreign.into_iter().collect(),
    );
    for p in &mut all {
        p.explicit = explicit.contains(p.name.as_str());
        p.foreign = foreign.contains(p.name.as_str());
    }
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}

#[derive(Clone, Debug, PartialEq)]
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
