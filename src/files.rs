//! How a file is replaced whole and held while it changes.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

/// As `replace`, but a link, as dotfiles keep settings, is written through.
pub fn write_atomic(path: &Path, content: &[u8]) -> io::Result<()> {
    let real = fs::canonicalize(path);
    replace(real.as_deref().unwrap_or(path), content)
}

/// Writes beside the target and renames over it, so a crash never leaves half a file. The copy
/// is named by the process: the window and the timer may write the same file at once.
pub fn replace(path: &Path, content: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("{}.new", std::process::id()));
    let written = File::create(&tmp)
        .and_then(|mut f| f.write_all(content).and_then(|()| f.sync_all()))
        .and_then(|()| fs::rename(&tmp, path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// The value of a YAML text. The error names the place alone, as the lines there may be private.
pub fn yaml<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, String> {
    serde_saphyr::from_str(text).map_err(|e| e.without_snippet().to_string())
}

/// The lock beside a file, held exclusively until it is dropped. Without one, as on a folder that
/// cannot be written, the update goes ahead unguarded.
#[must_use = "dropped, the lock is free again"]
pub fn hold(path: &Path) -> Option<File> {
    let lock = path.with_extension("lock");
    if let Some(dir) = lock.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock)
        .inspect_err(|e| crate::warn!("{}: {e}", lock.display()))
        .ok()?;
    rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive)
        .inspect_err(|e| crate::warn!("{}: {e}", lock.display()))
        .ok()?;
    Some(file)
}

#[cfg(test)]
pub mod testing {
    use super::{Path, fs};

    /// A path of its own for a test to put a file or a folder at, named by the test and the
    /// process as tests run at once. It goes with the test, also where an assert fails.
    pub struct TestPath(std::path::PathBuf);

    impl TestPath {
        pub fn new(name: &str) -> TestPath {
            let name = format!("sm-{name}-{}", std::process::id());
            let path = TestPath(std::env::temp_dir().join(name));
            path.clear();
            path
        }

        /// A link goes as a file does, so nothing behind it is touched.
        fn clear(&self) {
            let _ = fs::remove_file(&self.0).or_else(|_| fs::remove_dir_all(&self.0));
        }
    }

    impl std::ops::Deref for TestPath {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestPath {
        fn drop(&mut self) {
            self.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::TestPath;
    use super::*;

    #[test]
    fn an_atomic_write_replaces_the_file_and_leaves_nothing_beside_it() {
        let dir = TestPath::new("atomic");
        let path = dir.join("state.yaml");
        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 1);
        // A folder in the way: the copy is written, the rename refused.
        std::fs::create_dir_all(dir.join("taken/inside")).unwrap();
        assert!(write_atomic(&dir.join("taken"), b"x").is_err());
        assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 2);
    }

    #[test]
    fn an_atomic_write_through_a_link_keeps_the_link() {
        let dir = TestPath::new("atomic-link");
        std::fs::create_dir_all(dir.join("dotfiles")).unwrap();
        let (real, link) = (
            dir.join("dotfiles/settings.yaml"),
            dir.join("settings.yaml"),
        );
        std::fs::write(&real, "one").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_atomic(&link, b"two").unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read(&real).unwrap(), b"two");
    }
}
