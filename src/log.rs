//! One log for the runtime and every operation it runs, rotated at 2 MiB.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static LOG: Mutex<Option<Log>> = Mutex::new(None);

const ROTATE_AT: u64 = 2 * 1024 * 1024;

/// A full log, moved aside.
fn rotated(path: &Path) -> PathBuf {
    path.with_extension("log.1")
}

struct Log {
    path: PathBuf,
    file: File,
}

impl Log {
    /// Moves a full log aside first, unless another process did so already.
    fn open(path: &Path) -> std::io::Result<Log> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if std::fs::metadata(path).is_ok_and(|m| m.len() > ROTATE_AT) {
            let _ = std::fs::rename(path, rotated(path));
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Log {
            path: path.to_path_buf(),
            file,
        })
    }

    /// Whole lines in one write, so the lines of the interface and the timer do not interleave.
    /// Past the limit, also in a long session, the log starts anew.
    fn write(&mut self, level: &str, msg: &str) {
        let now = jiff::Timestamp::now().to_zoned_datetime(crate::data::zone().clone());
        let now = now.strftime("%Y-%m-%d %H:%M:%S");
        let text: String = neutral(msg)
            .lines()
            .map(|line| format!("{now} {level:<5} {line}\n"))
            .collect();
        let _ = self.file.write_all(text.as_bytes());
        if self.file.metadata().is_ok_and(|m| m.len() > ROTATE_AT)
            && let Ok(fresh) = Log::open(&self.path)
        {
            *self = fresh;
        }
    }
}

pub fn init(path: &Path) -> std::io::Result<()> {
    *LOG.lock().unwrap_or_else(|e| e.into_inner()) = Some(Log::open(path)?);
    Ok(())
}

/// The text with the home as `~`, so a log passed on does not name the person.
fn neutral(text: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match home.trim_end_matches('/') {
        "" => text.into(),
        home => text.replace(home, "~"),
    }
}

/// The last lines, also from before the log was rotated.
pub fn recent(path: &Path, lines: usize) -> std::io::Result<String> {
    let mut text = std::fs::read(rotated(path)).unwrap_or_default();
    text.extend(std::fs::read(path)?);
    let text = neutral(&String::from_utf8_lossy(&text));
    let skipped = text.lines().count().saturating_sub(lines);
    Ok(text.split_inclusive('\n').skip(skipped).collect())
}

pub fn write(level: &str, msg: &str) {
    if let Some(log) = LOG.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        log.write(level, msg);
    }
}

#[macro_export]
macro_rules! info {
    ($($arg:tt)*) => { $crate::log::write("INFO", &format!($($arg)*)) };
}

#[macro_export]
macro_rules! warn {
    ($($arg:tt)*) => { $crate::log::write("WARN", &format!($($arg)*)) };
}

#[macro_export]
macro_rules! error {
    ($($arg:tt)*) => { $crate::log::write("ERROR", &format!($($arg)*)) };
}
