//! Services of the system and of the user, from systemctl's JSON.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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

/// What `systemctl list-units` and `list-unit-files` answer as JSON, joined, failed first, then
/// running. `session` names the units the graphical session cannot do without.
pub fn parse(
    units: &str,
    files: &str,
    session: &[&str],
    user: bool,
) -> Result<Vec<Service>, String> {
    let units: Vec<Unit> = serde_json::from_str(units).map_err(|e| e.to_string())?;
    let files: Vec<File> = serde_json::from_str(files).map_err(|e| e.to_string())?;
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
