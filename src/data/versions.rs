//! The versions a package can be put back to: in the cache, or in the Arch Linux Archive.

use serde::{Deserialize, Serialize};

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
}
