//! The machine at a glance: name, a pending restart, what runs.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct System {
    pub hostname: String,
    /// The running kernel's modules are gone: a kernel update waits for a restart.
    pub reboot: bool,
    pub kernel: String,
    /// The boot, in seconds since the epoch.
    pub booted: Option<i64>,
    pub pacman: String,
    /// The desktop of the session, and the session's kind: wayland, x11, tty.
    pub desktop: Option<String>,
    pub session: Option<String>,
}

impl System {
    pub fn booted(&self) -> Option<jiff::Timestamp> {
        jiff::Timestamp::from_second(self.booted?).ok()
    }
}
