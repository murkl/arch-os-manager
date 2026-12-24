//! The mirror list pacman downloads from.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mirrors {
    /// When the list was written, in seconds since the epoch.
    pub changed: i64,
    /// reflector.timer ranks them weekly.
    pub timer: bool,
    /// Each by its host.
    pub servers: Vec<String>,
}

impl Mirrors {
    pub fn changed(&self) -> Option<jiff::Timestamp> {
        jiff::Timestamp::from_second(self.changed).ok()
    }
}

/// `https://mirror.example.org/archlinux/$repo/os/$arch` as `mirror.example.org`.
pub fn host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split('/').next().unwrap_or(rest).to_string()
}
