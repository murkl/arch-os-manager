//! What the clean-up would remove, part by part, as cleanup.sh lists it.

use serde::Deserialize;

use super::parse_size;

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
#[derive(Clone, Debug, PartialEq)]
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub orphans: Vec<(String, u64)>,
    pub cache: Vec<(String, u64)>,
    pub aur: Vec<(String, u64)>,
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

impl Plan {
    pub fn parse(out: &str) -> Plan {
        let mut plan = Plan::default();
        let (mut docker, mut podman) = (Found::default(), Found::default());
        for line in out.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f.as_slice() {
                ["orphan", name, size] => plan.orphans.push((name.to_string(), parse_size(size))),
                ["cache", path, bytes] => plan
                    .cache
                    .push((path.to_string(), bytes.parse().unwrap_or(0))),
                ["aur", path, bytes] => plan
                    .aur
                    .push((path.to_string(), bytes.parse().unwrap_or(0))),
                ["docker", state] => docker.state = Some(state.to_string()),
                ["docker-df", json] => {
                    docker.read(serde_json::from_str::<DockerUsage>(json).map(|u| {
                        match u.r#type.as_str() {
                            // Pruning the images, then the build cache.
                            "Images" | "Build Cache" => {
                                let size = u.reclaimable.split(" (").next().unwrap_or_default();
                                decimal_size(size)
                            }
                            _ => Some(0),
                        }
                    }))
                }
                ["docker-du", json] => match serde_json::from_str::<DockerImages>(json) {
                    Ok(du) => docker.unused.extend(
                        du.images
                            .iter()
                            .filter(|i| i.containers == "0")
                            .map(|i| image(&i.repository, &i.tag, &i.id)),
                    ),
                    Err(_) => docker.broken = true,
                },
                ["podman", state] => podman.state = Some(state.to_string()),
                ["podman-df", json] => {
                    podman.read(serde_json::from_str::<PodmanUsage>(json).map(|u| {
                        Some(if u.r#type == "Images" {
                            u.raw_reclaimable
                        } else {
                            0
                        })
                    }))
                }
                ["podman-image", name, id] => {
                    let (repository, tag) = name.rsplit_once(':').unwrap_or((name, "<none>"));
                    podman.unused.push(image(repository, tag, id));
                }
                _ => {}
            }
        }
        plan.docker = docker.engine();
        plan.podman = podman.engine();
        plan
    }

    /// The space a part frees, `None` where only the removal itself tells.
    pub fn bytes(&self, part: Part) -> Option<u64> {
        let sum = |v: &[(String, u64)]| v.iter().map(|(_, b)| b).sum();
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

/// What the plan said of one engine, until all of it is read.
#[derive(Default)]
struct Found {
    state: Option<String>,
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

    fn engine(self) -> Option<Engine> {
        Some(match self.state?.as_str() {
            "ready" if !self.broken => Engine::Ready {
                unused: self.unused,
                bytes: (!self.unknown).then_some(self.bytes),
            },
            "stopped" => Engine::Stopped,
            "denied" => Engine::Denied,
            _ => Engine::Failed,
        })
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
        let steps: Vec<&str> = crate::script::op::CLEANUP_RUN
            .meta()
            .steps
            .keys()
            .map(String::as_str)
            .collect();
        let mut ids: Vec<&str> = Part::ALL.into_iter().map(Part::id).collect();
        ids.sort();
        assert_eq!(steps, ids);
    }
}
