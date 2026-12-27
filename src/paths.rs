//! Where the program keeps its files: `~/.arch-os`, or `$SM_HOME` for a throwaway run.

use std::path::PathBuf;
use std::sync::OnceLock;

static HOME: OnceLock<PathBuf> = OnceLock::new();

pub fn home() -> &'static PathBuf {
    HOME.get_or_init(|| match std::env::var_os("SM_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        // A unit test never writes into the home of who runs it.
        #[cfg(test)]
        _ => PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/target/test-home")),
        #[cfg(not(test))]
        _ => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".arch-os"),
    })
}

/// Whether the files lie apart from those of the session.
pub fn throwaway() -> bool {
    std::env::var_os("SM_HOME").is_some_and(|dir| !dir.is_empty())
}

pub fn settings() -> PathBuf {
    home().join("settings.yaml")
}

pub fn state() -> PathBuf {
    home().join("state.yaml")
}

pub fn themes() -> PathBuf {
    home().join("themes")
}

pub fn log() -> PathBuf {
    home().join("logs").join("system-manager.log")
}

pub fn report() -> PathBuf {
    home().join("logs").join("report.txt")
}

pub fn news_archive() -> PathBuf {
    home().join("news.json")
}

/// A path for people, the home as `~`.
pub fn shown(path: &std::path::Path) -> String {
    tilde(path, std::env::var_os("HOME").map(PathBuf::from).as_deref())
}

fn tilde(path: &std::path::Path, home: Option<&std::path::Path>) -> String {
    match home
        .filter(|h| h.is_absolute())
        .and_then(|h| path.strip_prefix(h).ok())
    {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

static PROGRAM: OnceLock<Result<PathBuf, String>> = OnceLock::new();

/// This program where it lay at the start. An update replaces the file while it runs, and the
/// kernel then names the running one as deleted, while the new one lies at the old path.
pub fn program() -> std::io::Result<PathBuf> {
    PROGRAM
        .get_or_init(|| std::env::current_exe().map_err(|e| e.to_string()))
        .clone()
        .map_err(std::io::Error::other)
}
