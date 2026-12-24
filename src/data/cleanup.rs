//! What the clean-up would remove, part by part.

use serde::{Deserialize, Serialize};

/// What the clean-up can remove, in the order it removes it. `cleanup run` takes each by its id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Part {
    Orphans,
    Cache,
    Aur,
    Flatpak,
    Docker,
    Podman,
}

impl Part {
    pub const ALL: [Part; 6] = [
        Part::Orphans,
        Part::Cache,
        Part::Aur,
        Part::Flatpak,
        Part::Docker,
        Part::Podman,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Part::Orphans => "orphans",
            Part::Cache => "cache",
            Part::Aur => "aur",
            Part::Flatpak => "flatpak",
            Part::Docker => "docker",
            Part::Podman => "podman",
        }
    }

    pub fn from_id(id: &str) -> Option<Part> {
        Part::ALL.into_iter().find(|p| p.id() == id)
    }

    /// Taken unless chosen otherwise: what the system no longer needs. Images are pulled or built
    /// on purpose, as packages are installed, so no engine is taken by default.
    pub fn default(self) -> bool {
        !matches!(self, Part::Docker | Part::Podman)
    }
}

/// A container engine as the plan found it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Engine {
    /// The images no container uses, and what pruning frees by the engine's own count.
    Ready {
        unused: Vec<String>,
        bytes: Option<u64>,
    },
    /// Docker's service is not running, and asking or cleaning it up would start it, with every
    /// container set to restart.
    Stopped,
    /// This user may not write to Docker's socket.
    Denied,
    /// It did not answer, or not in a way that could be read.
    Failed,
}

/// What a part removes: a package, or a file or folder by its path.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Removed {
    pub name: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub orphans: Vec<Removed>,
    pub cache: Vec<Removed>,
    pub aur: Vec<Removed>,
    /// Only where it is installed.
    pub docker: Option<Engine>,
    pub podman: Option<Engine>,
}

/// A line of `docker system df --format json`.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DockerUsage {
    r#type: String,
    reclaimable: String,
}

/// `docker system df --verbose --format json`, of which only the images.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DockerImages {
    images: Vec<DockerImage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DockerImage {
    repository: String,
    tag: String,
    #[serde(rename = "ID")]
    id: String,
    /// How many containers use it, as text.
    containers: String,
}

/// A line of `podman system df --format '{{json .}}'`.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PodmanUsage {
    r#type: String,
    raw_reclaimable: u64,
}

impl Engine {
    /// From what `docker system df --format json` answers, and the same with `--verbose`.
    pub fn docker(usage: &str, images: &str) -> Engine {
        let mut found = Found::default();
        for line in usage.split('\n') {
            found.read(serde_json::from_str::<DockerUsage>(line).map(|u| {
                match u.r#type.as_str() {
                    // Pruning the images, then the build cache.
                    "Images" | "Build Cache" => {
                        let size = u.reclaimable.split(" (").next().unwrap_or_default();
                        decimal_size(size)
                    }
                    _ => Some(0),
                }
            }));
        }
        for line in images.split('\n') {
            match serde_json::from_str::<DockerImages>(line) {
                Ok(du) => found.unused.extend(
                    du.images
                        .iter()
                        .filter(|i| i.containers == "0")
                        .map(|i| image(&i.repository, &i.tag, &i.id)),
                ),
                Err(_) => found.broken = true,
            }
        }
        found.engine()
    }

    /// From what `podman system df --format '{{json .}}'` answers, and the images no container
    /// uses, each as `repository:tag`, a tab and its id.
    pub fn podman(usage: &str, images: &str) -> Engine {
        let mut found = Found::default();
        for line in usage.split('\n') {
            found.read(serde_json::from_str::<PodmanUsage>(line).map(|u| {
                Some(if u.r#type == "Images" {
                    u.raw_reclaimable
                } else {
                    0
                })
            }));
        }
        for line in images.split('\n') {
            if let [name, id] = line.split('\t').collect::<Vec<_>>()[..] {
                let (repository, tag) = name.rsplit_once(':').unwrap_or((name, "<none>"));
                found.unused.push(image(repository, tag, id));
            }
        }
        found.engine()
    }
}

impl Plan {
    /// The space a part frees, `None` where only the removal itself tells.
    pub fn bytes(&self, part: Part) -> Option<u64> {
        let sum = |v: &[Removed]| v.iter().map(|removed| removed.bytes).sum();
        match part {
            Part::Orphans => Some(sum(&self.orphans)),
            Part::Cache => Some(sum(&self.cache)),
            Part::Aur => Some(sum(&self.aur)),
            Part::Flatpak => None,
            Part::Docker | Part::Podman => match self.engine(part)? {
                Engine::Ready { bytes, .. } => *bytes,
                _ => None,
            },
        }
    }

    /// Whether a part has something to remove, none where only removing tells. A package or a
    /// folder of no size counts.
    pub fn any(&self, part: Part) -> Option<bool> {
        match part {
            Part::Orphans => Some(!self.orphans.is_empty()),
            Part::Cache => Some(!self.cache.is_empty()),
            Part::Aur => Some(!self.aur.is_empty()),
            _ => self.bytes(part).map(|b| b > 0),
        }
    }

    pub fn engine(&self, part: Part) -> Option<&Engine> {
        match part {
            Part::Docker => self.docker.as_ref(),
            Part::Podman => self.podman.as_ref(),
            _ => None,
        }
    }

    /// Whether a part can be cleaned up now: an engine that runs, asked or not.
    pub fn ready(&self, part: Part) -> bool {
        match part {
            Part::Docker | Part::Podman => {
                matches!(
                    self.engine(part),
                    Some(Engine::Ready { .. } | Engine::Denied)
                )
            }
            _ => true,
        }
    }

    /// What the parts taken free together, as far as it is known before.
    pub fn frees(&self, takes: impl Fn(Part) -> bool) -> u64 {
        Part::ALL
            .into_iter()
            .filter(|p| takes(*p) && self.ready(*p))
            .filter_map(|p| self.bytes(p))
            .sum()
    }
}

/// What an engine said of itself, until all of it is read.
#[derive(Default)]
struct Found {
    unused: Vec<String>,
    bytes: u64,
    /// A size could not be read, so the sum is not known.
    unknown: bool,
    /// A line that should have been JSON was not.
    broken: bool,
}

impl Found {
    /// Adds a usage line: what it frees, `None` for a size that could not be read.
    fn read(&mut self, usage: Result<Option<u64>, serde_json::Error>) {
        match usage {
            Ok(Some(b)) => self.bytes += b,
            Ok(None) => self.unknown = true,
            Err(_) => self.broken = true,
        }
    }

    fn engine(self) -> Engine {
        if self.broken {
            return Engine::Failed;
        }
        Engine::Ready {
            unused: self.unused,
            bytes: (!self.unknown).then_some(self.bytes),
        }
    }
}

/// An image by its name and tag, one without either by the start of its id, as engines list it.
fn image(repository: &str, tag: &str, id: &str) -> String {
    match (repository, tag) {
        ("<none>", _) => id.trim_start_matches("sha256:").chars().take(12).collect(),
        (_, "<none>") => repository.to_string(),
        _ => format!("{repository}:{tag}"),
    }
}

/// A size as Docker prints it, decimal: `5.278GB`, `76.64MB`, `0B`.
fn decimal_size(s: &str) -> Option<u64> {
    let at = s.find(|c: char| c.is_ascii_alphabetic())?;
    let value: f64 = s[..at].parse().ok()?;
    let power = ["B", "kB", "MB", "GB", "TB", "PB"]
        .iter()
        .position(|u| *u == &s[at..])?;
    Some((value * 1000f64.powi(power as i32)).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_part_is_a_step_of_the_run_and_every_step_a_part() {
        let steps = crate::ops::cleanup::RUN.operation.steps;
        let mut steps: Vec<&str> = steps.iter().map(|(key, _)| *key).collect();
        steps.sort();
        let mut ids: Vec<&str> = Part::ALL.into_iter().map(Part::id).collect();
        ids.sort();
        assert_eq!(steps, ids);
    }
}
