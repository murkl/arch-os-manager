//! Answers of the AUR's RPC interface.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Package {
    #[serde(alias = "Name")]
    pub name: String,
    #[serde(alias = "PackageBase")]
    pub package_base: String,
    #[serde(alias = "Version")]
    pub version: String,
    #[serde(alias = "Description", default)]
    pub description: Option<String>,
    #[serde(alias = "URL", default)]
    pub url: Option<String>,
    #[serde(alias = "NumVotes", default)]
    pub num_votes: u32,
    #[serde(alias = "Popularity", default)]
    pub popularity: f64,
    /// When it was flagged out of date, seconds since the epoch.
    #[serde(alias = "OutOfDate", default)]
    pub out_of_date: Option<i64>,
    #[serde(alias = "Maintainer", default)]
    pub maintainer: Option<String>,
    #[serde(alias = "LastModified", default)]
    pub last_modified: i64,
    /// Only in an answer to info, as the next three.
    #[serde(alias = "Depends", default)]
    pub depends: Option<Vec<String>>,
    #[serde(alias = "MakeDepends", default)]
    pub make_depends: Option<Vec<String>>,
    #[serde(alias = "CheckDepends", default)]
    pub check_depends: Option<Vec<String>>,
}

impl Package {
    /// What building it needs, with the versions asked for.
    pub fn needs(&self) -> impl Iterator<Item = &String> {
        [&self.depends, &self.make_depends, &self.check_depends]
            .into_iter()
            .flatten()
            .flatten()
    }
}

/// The name in a dependency such as `foo>=1.2`.
pub fn bare(dependency: &str) -> &str {
    dependency.split(['<', '>', '=']).next().unwrap_or_default()
}

#[derive(Deserialize)]
struct Response {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    results: Vec<Package>,
}

/// The packages of the answers of the RPC interface, one JSON answer per line.
pub fn parse(out: &str) -> Result<Vec<Package>, String> {
    let mut all = Vec::new();
    for line in out.lines().filter(|l| !l.trim().is_empty()) {
        let r: Response = serde_json::from_str(line).map_err(|e| e.to_string())?;
        if r.kind == "error" {
            return Err(r.error.unwrap_or_default());
        }
        all.extend(r.results);
    }
    Ok(all)
}

/// Of `names`, those the AUR did not answer with.
pub fn unknown(names: &[String], found: &[Package]) -> Vec<String> {
    names
        .iter()
        .filter(|n| !found.iter().any(|p| &p.name == *n))
        .cloned()
        .collect()
}

/// A file of an AUR package, without text where it is binary.
#[derive(Serialize)]
pub struct File {
    pub name: String,
    pub text: Option<String>,
    /// Else the text is read as Latin-1, which has a character for every byte.
    pub utf8: bool,
}

/// The commit of the files `packages pkgbuild` prints.
pub fn commit(out: &[u8]) -> &str {
    out.split(|b| *b == b'\n')
        .find_map(|l| l.strip_prefix(b"commit\t"))
        .and_then(|l| std::str::from_utf8(l).ok())
        .unwrap_or_default()
}

/// The lines of a file as Bash reads them, with a CR at the end, which `str::lines` drops.
pub fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split_terminator('\n')
}

/// The files `packages pkgbuild` prints, the PKGBUILD first.
pub fn files(out: &[u8]) -> Vec<File> {
    let mut files: Vec<(&[u8], Option<Vec<u8>>)> = Vec::new();
    for line in out.split_inclusive(|b| *b == b'\n') {
        if let Some(name) = line.strip_prefix(b"file\t") {
            files.push((name.strip_suffix(b"\n").unwrap_or(name), Some(Vec::new())));
        } else if let Some((_, bytes)) = files.last_mut() {
            match (line.strip_prefix(b"\t"), bytes) {
                (Some(line), Some(bytes)) => bytes.extend(line),
                (_, bytes) => *bytes = None,
            }
        }
    }
    files.into_iter().map(file).collect()
}

fn file((name, bytes): (&[u8], Option<Vec<u8>>)) -> File {
    let text = bytes.map(String::from_utf8);
    File {
        name: String::from_utf8_lossy(name).into_owned(),
        utf8: !matches!(text, Some(Err(_))),
        text: text.map(|text| {
            text.unwrap_or_else(|e| e.as_bytes().iter().map(|b| char::from(*b)).collect())
        }),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_the_files_of_a_package() {
        let out = b"commit\t6a21\nfile\tPKGBUILD\n\tpkgname=foo\n\t\n\tfile\tx\nfile\tlogo.png\nbinary\nfile\tempty\n";
        assert_eq!(super::commit(out), "6a21");
        let files = super::files(out);
        let texts: Vec<_> = files.iter().map(|f| f.text.as_deref()).collect();
        assert_eq!(texts, [Some("pkgname=foo\n\nfile\tx\n"), None, Some("")]);
        assert_eq!(files[1].name, "logo.png");
    }

    #[test]
    fn a_file_in_latin_1_stays_readable_and_is_told_from_utf_8() {
        let files =
            super::files(b"file\tfix.patch\n\t+M\xfcller\nfile\tPKGBUILD\n\t# M\xc3\xbcller\n");
        let read: Vec<_> = files.iter().map(|f| (f.text.as_deref(), f.utf8)).collect();
        assert_eq!(
            read,
            [(Some("+Müller\n"), false), (Some("# Müller\n"), true)]
        );
    }
}
