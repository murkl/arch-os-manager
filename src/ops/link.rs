//! What the interface and an operation, a process of its own, tell each other: what it is given
//! at its start and the events it writes to fd 3, both as JSON.

use std::panic::Location;

use serde::{Deserialize, Serialize};

/// What an operation is given, in one variable of its environment. Without it, as by hand,
/// nothing.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Given {
    /// The AUR helper chosen in the settings, empty for none.
    pub aur: String,
    /// The diff tool chosen in the settings, empty for none.
    pub diff: String,
    /// Whether the settings have Flatpak updated and it is there.
    pub flatpak: bool,
    /// The settings let the AUR be built without a review.
    pub unreviewed: bool,
    /// Verbose output: tools prompt, and programs are named on the terminal.
    pub verbose: bool,
    /// A page shows it on a terminal, as a run and not as a query.
    pub shown: bool,
    /// What it holds shutdown and its lock for, empty for neither.
    pub holds: String,
    /// sudo is asked before it begins, and takes the password from fd 4.
    pub password: bool,
}

impl Given {
    pub const NAME: &str = "SM_GIVEN";

    pub fn text(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn read() -> Result<Given, serde_json::Error> {
        match std::env::var(Given::NAME) {
            Ok(text) => serde_json::from_str(&text),
            Err(_) => Ok(Given::default()),
        }
    }
}

/// What an operation tells while it runs, a line each.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Event {
    /// The phase it is in, a key of its steps.
    Step(String),
    /// The program it starts.
    Program(String),
    /// What it found, for what may come after it.
    Found(String),
    /// Whether the person has the terminal.
    Terminal(bool),
    /// sudo waits for the password, again after one it refused.
    Password {
        rejected: bool,
    },
    /// sudo needs no other password, and the work begins.
    Begun,
    Failed(Failed),
}

/// Where an operation failed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Failed {
    pub code: i32,
    pub file: String,
    pub line: u32,
    pub command: String,
    /// The program that failed, none for a file or an answer, and for one a person names.
    pub program: Option<String>,
}

impl Failed {
    pub fn new(code: i32, at: &Location, command: &str, program: Option<String>) -> Failed {
        let file = at.file().rsplit('/').next().unwrap_or_default();
        Failed {
            code,
            file: file.to_string(),
            line: at.line(),
            command: command.to_string(),
            program,
        }
    }
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let Failed {
            code,
            file,
            line,
            command,
            program: _,
        } = self;
        write!(f, "{file}:{line}: {command} (exit {code})")
    }
}

impl Event {
    pub fn line(&self) -> String {
        serde_json::to_string(self).unwrap_or_default() + "\n"
    }

    /// None for a line that is no event, which the log names.
    pub fn read(line: &[u8]) -> Option<Event> {
        serde_json::from_slice(line)
            .inspect_err(|e| {
                crate::error!("event not read: {e}: {}", String::from_utf8_lossy(line))
            })
            .ok()
    }
}
