//! Services of the system and of the user, from systemctl's JSON.

use std::collections::HashMap;

use serde::Deserialize;

#[derive(Clone, Debug, PartialEq)]
pub struct Service {
    pub user: bool,
    pub unit: String,
    pub description: String,
    /// active, inactive, failed, activating, empty for a unit file never loaded.
    pub active: String,
    /// enabled, disabled, static, masked, …, empty for a unit without a file.
    pub enabled: String,
    /// The graphical session cannot do without it, as the display manager and the bus.
    pub session: bool,
}

impl Service {
    pub fn failed(&self) -> bool {
        self.active == "failed"
    }

    pub fn running(&self) -> bool {
        self.active == "active"
    }
}

#[derive(Deserialize)]
struct Unit {
    unit: String,
    #[serde(default)]
    load: String,
    #[serde(default)]
    active: String,
    #[serde(default)]
    description: String,
}

#[derive(Deserialize)]
struct File {
    unit_file: String,
    state: String,
}

/// services.sh output: loaded units and unit files, joined, failed first, then running.
pub fn parse(out: &str, user: bool) -> Result<Vec<Service>, String> {
    let (mut units, mut files): (Vec<Unit>, Vec<File>) = (Vec::new(), Vec::new());
    let mut session = Vec::new();
    for line in out.lines() {
        match line.split_once('\t') {
            Some(("session", unit)) => session.push(unit),
            Some(("units", json)) => {
                units = serde_json::from_str(json).map_err(|e| e.to_string())?
            }
            Some(("files", json)) => {
                files = serde_json::from_str(json).map_err(|e| e.to_string())?
            }
            _ => {}
        }
    }
    let state: HashMap<&str, &str> = files
        .iter()
        .map(|f| (f.unit_file.as_str(), f.state.as_str()))
        .collect();
    // A unit only named somewhere, with no file behind it, is nothing to start.
    let mut all: Vec<Service> = units
        .iter()
        .filter(|u| u.load != "not-found")
        .map(|u| Service {
            user,
            unit: u.unit.clone(),
            description: u.description.clone(),
            active: u.active.clone(),
            enabled: state.get(u.unit.as_str()).unwrap_or(&"").to_string(),
            session: session.contains(&u.unit.as_str()),
        })
        .collect();
    // A template is no service until it has an instance, an alias is listed under its unit.
    for f in files
        .iter()
        .filter(|f| !f.unit_file.ends_with("@.service") && f.state != "alias")
    {
        if !all.iter().any(|s| s.unit == f.unit_file) {
            all.push(Service {
                user,
                unit: f.unit_file.clone(),
                description: String::new(),
                active: String::new(),
                enabled: f.state.clone(),
                session: session.contains(&f.unit_file.as_str()),
            });
        }
    }
    all.sort_by_key(|s| (!s.failed(), !s.running(), s.unit.clone()));
    Ok(all)
}
