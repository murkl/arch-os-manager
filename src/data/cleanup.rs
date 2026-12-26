//! What the clean-up would remove, part by part.

use serde::{Deserialize, Serialize};

/// `Part` from a row per part.
macro_rules! parts {
    ($($part:ident => ($id:literal, $default:literal),)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Part {
            $($part,)*
        }

        impl Part {
            pub const ALL: [Part; [$($id,)*].len()] = [$(Part::$part,)*];

            pub const fn id(self) -> &'static str {
                match self {
                    $(Part::$part => $id,)*
                }
            }

            pub fn default(self) -> bool {
                match self {
                    $(Part::$part => $default,)*
                }
            }
        }
    };
}

// What the clean-up can remove, in the order it removes it, each part with the id `cleanup run`
// takes it by and whether it is taken unless chosen otherwise: what the system no longer needs.
// Images are pulled or built on purpose, as packages are installed, so no engine is taken by
// default.
parts! {
    Orphans => ("orphans", true),
    Cache => ("cache", true),
    Aur => ("aur", true),
    Flatpak => ("flatpak", true),
    Docker => ("docker", false),
    Podman => ("podman", false),
}

impl Part {
    pub fn from_id(id: &str) -> Option<Part> {
        Part::ALL.into_iter().find(|p| p.id() == id)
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

/// What the plan holds of a part.
enum Holds<'a> {
    Removed(&'a [Removed]),
    /// None where it is not installed.
    Engine(Option<&'a Engine>),
    /// Only the removal itself tells.
    Unknown,
}

impl Plan {
    fn holds(&self, part: Part) -> Holds<'_> {
        match part {
            Part::Orphans => Holds::Removed(&self.orphans),
            Part::Cache => Holds::Removed(&self.cache),
            Part::Aur => Holds::Removed(&self.aur),
            Part::Flatpak => Holds::Unknown,
            Part::Docker => Holds::Engine(self.docker.as_ref()),
            Part::Podman => Holds::Engine(self.podman.as_ref()),
        }
    }

    /// The space a part frees, `None` where only the removal itself tells.
    pub fn bytes(&self, part: Part) -> Option<u64> {
        match self.holds(part) {
            Holds::Removed(list) => Some(list.iter().map(|removed| removed.bytes).sum()),
            Holds::Engine(Some(Engine::Ready { bytes, .. })) => *bytes,
            _ => None,
        }
    }

    /// Whether a part has something to remove, none where only removing tells. A package or a
    /// folder of no size counts.
    pub fn any(&self, part: Part) -> Option<bool> {
        match self.holds(part) {
            Holds::Removed(list) => Some(!list.is_empty()),
            _ => self.bytes(part).map(|b| b > 0),
        }
    }

    pub fn engine(&self, part: Part) -> Option<&Engine> {
        match self.holds(part) {
            Holds::Engine(engine) => engine,
            _ => None,
        }
    }

    /// Whether a part can be cleaned up now: an engine that runs, asked or not.
    pub fn ready(&self, part: Part) -> bool {
        match self.holds(part) {
            Holds::Engine(engine) => matches!(engine, Some(Engine::Ready { .. } | Engine::Denied)),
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
    fn a_plan_tells_of_each_part_what_it_frees_and_whether_it_can_go() {
        let sized = |bytes| {
            let name = String::from("a");
            vec![Removed { name, bytes }]
        };
        let ready = |bytes| {
            let unused = Vec::new();
            Some(Engine::Ready { unused, bytes })
        };
        let told = |plan: &Plan| Part::ALL.map(|p| (plan.bytes(p), plan.any(p), plan.ready(p)));
        let plan = Plan {
            orphans: sized(0),
            cache: sized(5),
            aur: Vec::new(),
            docker: ready(Some(7)),
            podman: Some(Engine::Denied),
        };
        assert_eq!(
            told(&plan),
            [
                (Some(0), Some(true), true),
                (Some(5), Some(true), true),
                (Some(0), Some(false), true),
                (None, None, true),
                (Some(7), Some(true), true),
                (None, None, true),
            ]
        );
        assert_eq!(plan.frees(|_| true), 12);
        assert_eq!(plan.frees(|part| part != Part::Docker), 5);
        let engines = |plan: &Plan| Part::ALL.map(|p| plan.engine(p).cloned());
        let (docker, podman) = (plan.docker.clone(), plan.podman.clone());
        assert_eq!(engines(&plan), [None, None, None, None, docker, podman]);

        let plan = Plan {
            docker: Some(Engine::Stopped),
            podman: ready(None),
            ..Plan::default()
        };
        assert_eq!(told(&plan)[4..], [(None, None, false), (None, None, true)]);
        let plan = Plan {
            docker: ready(Some(0)),
            podman: Some(Engine::Failed),
            ..Plan::default()
        };
        assert_eq!(
            told(&plan)[4..],
            [(Some(0), Some(false), true), (None, None, false)]
        );
        // An engine that is not installed is none to clean up.
        assert_eq!(
            told(&Plan::default())[4..],
            [(None, None, false), (None, None, false)]
        );
    }
}
