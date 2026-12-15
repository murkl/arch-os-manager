//! The versions a package can be put back to: in the cache, or in the Arch Linux Archive.

#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub version: String,
    /// A path in the cache or an address in the archive, which pacman -U is given.
    pub location: String,
    pub cached: bool,
}

/// The versions `packages versions` lists, newest first.
pub fn parse(out: &str) -> Vec<Version> {
    out.lines()
        .filter_map(|l| {
            let mut parts = l.split('\t');
            let (version, place, location) = (parts.next()?, parts.next()?, parts.next()?);
            Some(Version {
                version: version.to_string(),
                location: location.to_string(),
                cached: place == "cache",
            })
        })
        .collect()
}

/// Whether the archive could not be asked, so only the cache is listed.
pub fn unreachable(out: &str) -> bool {
    out.lines().any(|l| l == "failed\tarchive")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_versions_and_whether_the_archive_answered() {
        let out = "1:1.18.4-1\tcache\t/var/cache/pacman/pkg/flatpak-1:1.18.4-1-x86_64.pkg.tar.zst\n\
                   1.12.0-1\tarchive\thttps://archive.archlinux.org/packages/f/flatpak/flatpak-1.12.0-1-x86_64.pkg.tar.xz\n";
        let v = parse(out);
        assert_eq!((v[0].version.as_str(), v[0].cached), ("1:1.18.4-1", true));
        assert_eq!((v[1].version.as_str(), v[1].cached), ("1.12.0-1", false));
        assert!(!unreachable(out));
        let offline = "1.0-1\tcache\t/pkg/foo-1.0-1-any.pkg.tar.zst\nfailed\tarchive\n";
        assert!(unreachable(offline) && parse(offline).len() == 1);
    }
}
