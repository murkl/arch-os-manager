//! Updates the firmware of the device as `fwupdmgr get-updates --json` lists them.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Firmware {
    pub device: String,
    pub current: String,
    pub new: String,
    pub summary: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Answer {
    #[serde(default)]
    devices: Vec<Device>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Device {
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    releases: Vec<Release>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Release {
    #[serde(default)]
    version: String,
    #[serde(default)]
    summary: String,
}

/// Empty output is what fwupdmgr leaves when nothing is to update.
pub fn parse(out: &str) -> Result<Vec<Firmware>, String> {
    if out.trim().is_empty() {
        return Ok(Vec::new());
    }
    let a: Answer = serde_json::from_str(out).map_err(|e| e.to_string())?;
    Ok(a.devices
        .into_iter()
        .filter_map(|d| {
            let r = d.releases.into_iter().next()?;
            Some(Firmware {
                device: d.name,
                current: d.version,
                new: r.version,
                summary: r.summary,
            })
        })
        .collect())
}
