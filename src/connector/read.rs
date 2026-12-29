//! What clients may ask for: the operations, the readings as data, and what needs attention.

use dbus_crossroads::MethodErr;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{exceeded, invalid, said};
use crate::data;
use crate::data::updates::Pending;
use crate::i18n::{self, t};
use crate::ops::features::{Features, Status};
use crate::ops::{self, Op, Query};
use crate::run::{self, Failure, query_bytes_up_to};
use crate::settings::Settings;
use crate::state::State;
use crate::target::Target;

/// What only the program itself calls, or needs a terminal.
const REFUSED: &[Op] = &[
    ops::desktop::CLOSE,
    ops::desktop::INDICATOR,
    ops::desktop::METERED.op,
    ops::desktop::NOTIFY.op,
    ops::desktop::OPEN,
    ops::desktop::TIMER,
    ops::pacnew::MERGE,
    ops::upgrade::IDLE,
];

/// The answer of a reading as the bus gets it.
type Shape = fn(&[u8]) -> Result<Value, String>;

/// What changes something, each with the arguments it takes at most. One more would only show in
/// the question for the password.
const RUNS: &[(Op, usize)] = &[
    (ops::cleanup::RUN, ANY),
    (ops::desktop::EXTENSION_INSTALL, 0),
    (ops::desktop::EXTENSION_REMOVE, 0),
    (ops::features::INSTALL, 1),
    (ops::features::REMOVE, 1),
    (ops::firmware::UPDATE, 0),
    (ops::mirrors::RANK, 0),
    (ops::mirrors::SAVE, 1),
    (ops::packages::CHANGE, ANY),
    (ops::packages::DOWNGRADE, 1),
    (ops::packages::INSTALL, ANY),
    (ops::packages::REASON, 2),
    (ops::packages::REMOVE, ANY),
    (ops::pacnew::KEEP, 1),
    (ops::pacnew::TAKE, 1),
    (ops::repair::FILES, 0),
    (ops::repair::KEYRING, 0),
    (ops::repair::REINSTALL, ANY),
    (ops::repair::RUN, 0),
    (ops::services::SYSTEM, 2),
    (ops::services::USER, 2),
    (ops::system::REBOOT, 0),
    (ops::upgrade::RUN, ANY),
];
const ANY: usize = usize::MAX;

/// The runs that build from the AUR and take what was reviewed.
const BUILDS: &[Op] = &[
    ops::features::INSTALL,
    ops::packages::CHANGE,
    ops::packages::INSTALL,
    ops::upgrade::RUN,
];

/// The readings that are given the AUR helper and Flatpak.
pub const SOURCED: &[Op] = &[ops::upgrade::AUR.op, ops::upgrade::LIST.op];

/// The bytes all arguments may take, each with the one that ends it. The log names them, and Linux starts no program with one
/// longer than this.
const LONGEST: usize = 128 * 1024;
/// The bytes a reading may answer with. The bus throws out who sends more than 128 MiB.
const LARGEST: usize = 32 * 1024 * 1024;

/// What only reads.
pub const READS: &[(Op, Shape)] = &[
    (ops::cleanup::PLAN.op, json),
    (ops::features::PROBE.op, |o| Ok(features(from(o)?))),
    (ops::features::REMOVAL.op, json),
    (ops::firmware::LIST.op, json),
    (ops::mirrors::LIST.op, json),
    (ops::mirrors::READ, text),
    (ops::packages::AUR_INFO.op, json),
    (ops::packages::AUR_SEARCH.op, json),
    (ops::packages::INFO.op, |o| {
        let fields: Vec<(String, String)> = from(o)?;
        to(fields.into_iter().collect::<BTreeMap<_, _>>())
    }),
    (ops::packages::INSTALLED.op, json),
    (ops::packages::PKGBUILD, |o| {
        to(json!({"commit": data::aur::commit(o), "files": data::aur::files(o)}))
    }),
    (ops::packages::REMOVAL.op, json),
    (ops::packages::SEARCH.op, json),
    (ops::packages::UNMET.op, json),
    (ops::packages::VERSIONS.op, json),
    (ops::pacnew::DIFF, text),
    (ops::pacnew::LIST.op, json),
    (ops::services::LIST.op, json),
    (ops::services::LOG.op, json),
    (ops::system::ERRORS.op, json),
    (ops::system::STATE.op, json),
    (ops::upgrade::AUR.op, json),
    (ops::upgrade::LIST.op, json),
    (ops::upgrade::NEWS.op, json),
];

fn from<T: DeserializeOwned>(answer: &[u8]) -> Result<T, String> {
    serde_json::from_slice(answer).map_err(|e| e.to_string())
}

fn to(data: impl Serialize) -> Result<Value, String> {
    serde_json::to_value(data).map_err(|e| e.to_string())
}

fn json(answer: &[u8]) -> Result<Value, String> {
    from(answer)
}

fn text(answer: &[u8]) -> Result<Value, String> {
    Ok(String::from_utf8_lossy(answer).into())
}

fn features(features: Features) -> Value {
    let package = |(name, status): &(String, Status)| {
        let (state, version) = match status {
            Status::Ok(version) => ("ok", Some(version)),
            Status::Missing => ("missing", None),
            Status::Broken => ("broken", None),
        };
        json!({"name": name, "state": state, "version": version})
    };
    let packages: Vec<Value> = features.list.iter().map(package).collect();
    json!({"packages": packages, "facts": features.facts})
}

fn shape(op: Op) -> Option<Shape> {
    READS
        .iter()
        .find(|(o, _)| *o == op)
        .map(|(_, shape)| *shape)
}

fn named(name: &str, args: &[String]) -> Result<Op, MethodErr> {
    let op = ops::all().find(|op| op.to_string() == name);
    let op = op.ok_or_else(|| invalid(format!("{name:?} is no operation for a client")))?;
    if args.iter().map(|arg| arg.len() + 1).sum::<usize>() > LONGEST {
        return Err(exceeded(format!("{op} takes {LONGEST} bytes")));
    }
    Ok(op)
}

pub fn reading(name: &str, args: &[String]) -> Result<Op, MethodErr> {
    let op = named(name, args)?;
    match shape(op) {
        Some(_) => Ok(op),
        None => Err(invalid(format!("{op} is no reading"))),
    }
}

/// The run a client names. A changed PKGBUILD would be the client's own code, built and installed
/// as root, so only the commit of a review is taken.
pub fn runnable(name: &str, args: &[String]) -> Result<Op, MethodErr> {
    let op = named(name, args)?;
    let run = RUNS.iter().find(|(run, _)| *run == op);
    let (_, most) = run.ok_or_else(|| invalid(format!("{op} is no run")))?;
    if pins(args).any(|pin| pin.len() < 4 || !pin[3].is_empty()) {
        return Err(invalid("--pin takes a base, a commit and an empty text"));
    }
    // Only the last would count, and the password question could show another.
    let mut bases = HashSet::new();
    if let Some(pin) = pins(args).find(|pin| !bases.insert(&pin[1])) {
        return Err(invalid(format!("{:?} has more than one --pin", pin[1])));
    }
    if pins(args).next().is_some() && !BUILDS.contains(&op) {
        return Err(invalid(format!("{op} takes no --pin")));
    }
    let own = args.get(4 * pins(args).count()..).unwrap_or_default();
    if own.len() > *most {
        return Err(invalid(format!("{op} takes {most} arguments")));
    }
    if op == ops::packages::DOWNGRADE
        && let Some(file) = own.first().filter(|file| file.starts_with('/'))
        && !of_root(Path::new(file))
    {
        return Err(invalid(format!("{file:?} could be changed by others")));
    }
    Ok(op)
}

/// Whether only root changes a file, and every folder and link on the way to it. As Arch configures
/// it, pacman takes a local package without a signature.
fn of_root(file: &Path) -> bool {
    file.exists()
        && only_root(file, 8, &|path| {
            let found = std::fs::symlink_metadata(path).ok()?;
            Some((found.uid(), found.mode(), std::fs::read_link(path).ok()))
        })
}

/// The owner, the mode and, of a link, the target of a path.
type Look = dyn Fn(&Path) -> Option<(u32, u32, Option<PathBuf>)>;

/// As `of_root`, through no more than `links` links.
fn only_root(file: &Path, links: usize, look: &Look) -> bool {
    file.ancestors().all(|path| match look(path) {
        Some((0, _, Some(target))) => {
            let target = path.parent().unwrap_or(path).join(target);
            links > 0 && only_root(&target, links - 1, look)
        }
        Some((0, mode, None)) => mode & 0o022 == 0,
        _ => false,
    })
}

/// What was reviewed, which comes first, each as `--pin <base> <commit> <PKGBUILD>`.
pub fn pins(args: &[String]) -> impl Iterator<Item = &[String]> {
    args.chunks(4).take_while(|c| c[0] == "--pin")
}

pub fn operations() -> Vec<Value> {
    ops::all()
        .filter(|op| !REFUSED.contains(op))
        .map(|op| {
            json!({
                "operation": op.to_string(),
                "title": op.title(),
                "run": shape(op).is_none(),
                "confirm": op.operation.confirm.map(|c| t(c).trim_end()),
                "needs": op.operation.needs,
            })
        })
        .collect()
}

/// The settings as they are, in their language. Nobody types into a terminal here, so the output
/// is compact whatever they say.
pub fn settings() -> Settings {
    let (settings, unusable) = Settings::load();
    if let Some(e) = unusable {
        crate::warn!("settings.yaml not used: {e}");
    }
    i18n::set(settings.language());
    compact(settings)
}

pub fn compact(settings: Settings) -> Settings {
    Settings {
        output: None,
        ..settings
    }
}

/// The settings and the optional packages, for every operation from here on.
fn setup() -> (Settings, Result<Features, Failure>) {
    let settings = settings();
    let features = run::features();
    run::configure(&settings, features.as_ref().ok());
    (settings, features)
}

/// A reading a client asks for, with the settings as they are. Only one of `SOURCED` waits for
/// a probe.
pub fn asked(op: Op, args: &[String]) -> Result<Value, Failure> {
    let settings = settings();
    match SOURCED.contains(&op) {
        true => run::configure_sources(&settings)?,
        false => run::configure(&settings, None),
    }
    read(op, args)
}

fn read(op: Op, args: &[String]) -> Result<Value, Failure> {
    let shape = shape(op).ok_or_else(|| Failure::new(op, "not a reading"))?;
    let given: Vec<&str> = args.iter().map(String::as_str).collect();
    let answer = query_bytes_up_to(op, &given, LARGEST)?;
    shape(&answer).map_err(|e| {
        let failure = Failure::new(op, e).why("answer not read");
        failure.log(None);
        failure
    })
}

/// The area whose run another process holds the lock of. A run that ended holds it for up to a
/// second more.
pub fn elsewhere() -> Option<&'static str> {
    let held = |area: &str| {
        let lock = ops::lock_path(area);
        let lock = lock.and_then(|lock| std::fs::File::open(lock).ok());
        lock.is_some_and(|lock| {
            rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive).is_err()
        })
    };
    let find = || {
        let mut elevates = ops::all().filter(|op| op.operation.sudo);
        elevates
            .find(|op| held(op.area.name))
            .map(|op| op.area.name)
    };
    let since = Instant::now();
    loop {
        // Another check looks the same way, which one free moment tells from a run.
        let found = find();
        if found.is_none() || since.elapsed() > Duration::from_millis(1100) {
            return found;
        }
        std::thread::sleep(super::BEAT);
    }
}

/// What needs attention, in the words of the start page. `own` is the area of the run going on
/// here. What could not be read is named instead of a guess.
pub fn check(own: Option<&'static str>) -> Value {
    let (settings, features) = setup();
    let mut sources = Sources {
        features: features.as_ref().ok(),
        unknown: Default::default(),
    };
    if let Err(f) = &features {
        sources.fail(f);
    }
    let (mut state, mut news, mut files, mut firmware) = (Ok(None), Ok(None), Ok(None), Ok(None));
    let mut services = [Ok(None), Ok(None)];
    // A source may take its 120 s, so the check waits for the slowest of them alone. Their
    // threads end with this one, which stays the one reading the engine counts.
    std::thread::scope(|at_once| {
        let sources = &sources;
        at_once.spawn(|| state = sources.read(ops::system::STATE, &[]));
        at_once.spawn(|| news = sources.read(ops::upgrade::NEWS, &[]));
        for (scope, services) in ["system", "user"].into_iter().zip(&mut services) {
            at_once.spawn(move || *services = sources.read(ops::services::LIST, &[scope]));
        }
        at_once.spawn(|| files = sources.read(ops::pacnew::LIST, &[]));
        firmware = sources.read(ops::firmware::LIST, &[]);
    });
    let state = sources.known(state).unwrap_or_default();
    let news = sources.known(news).unwrap_or_default();
    let news = data::news::unread(&news, State::load().news_read.as_deref()).len();
    let services = services.map(|read| sources.known(read));
    let failed = services.iter().flatten().flatten();
    let failed = failed.filter(|service| service.failed()).count();
    let files = sources.known(files).map_or(0, |all| all.len());
    let firmware = sources.known(firmware).map_or(0, |all| all.len());
    let notices: Vec<Value> = [
        (Target::Finish, usize::from(state.unfinished)),
        (Target::Reboot, usize::from(state.reboot)),
        (Target::News, news),
        (Target::Services, failed),
        (Target::Pacnew, files),
        (Target::Firmware, firmware),
    ]
    .into_iter()
    .filter(|(_, n)| *n > 0)
    .map(|(target, n)| notice(target, n))
    .collect();
    let running = own.or_else(elsewhere);
    // During an update the list is half of the truth, and without the optional packages known the
    // AUR and Flatpak would be missing from it.
    let updates = match running.is_none() && features.is_ok() {
        true => sources.known(sources.read(ops::upgrade::LIST, &[])),
        false => None,
    };
    if updates.as_ref().is_some_and(Pending::none) {
        crate::integration::withdraw();
    }
    json!({
        "updates": updates.as_ref().map(|pending| &pending.updates),
        "failed": updates.as_ref().map(|pending| &pending.failed),
        "running": running,
        "review": settings.aur_review.unwrap_or(true),
        "unknown": sources.unknown,
        "notices": notices,
    })
}

/// What a source of the check answered: none where an optional package it needs is missing.
type Answer<T> = Result<Option<T>, Failure>;

/// What a check reads, by the optional packages there are.
struct Sources<'a> {
    features: Option<&'a Features>,
    /// Each operation that could not be read, with the reason.
    unknown: serde_json::Map<String, Value>,
}

impl Sources<'_> {
    fn read<T: DeserializeOwned>(&self, query: Query<T>, args: &[&str]) -> Answer<T> {
        let missing = |features| run::missing(query.op, features).is_some();
        if self.features.is_some_and(missing) {
            return Ok(None);
        }
        run::query(query, args).map(Some)
    }

    /// The answer of a source, none also where it failed, which `unknown` then names. Taken in
    /// the order of the sources, the later of two failures of one operation is the one named.
    fn known<T>(&mut self, answer: Answer<T>) -> Option<T> {
        answer.unwrap_or_else(|failure| {
            self.fail(&failure);
            None
        })
    }

    fn fail(&mut self, failure: &Failure) {
        let (op, why) = (failure.op.to_string(), said(failure));
        self.unknown.insert(op, why.into());
    }
}

fn notice(target: Target, n: usize) -> Value {
    let (text, level) = target.notice(n);
    json!({"page": target.id(), "title": target.label(), "text": text, "level": level})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_operation_is_a_reading_a_run_or_refused() {
        for op in ops::all() {
            let decided = [
                REFUSED.contains(&op),
                shape(op).is_some(),
                RUNS.iter().any(|(run, _)| *run == op),
            ];
            assert_eq!(
                decided.iter().filter(|d| **d).count(),
                1,
                "{op} {decided:?}"
            );
            assert!(shape(op).is_none() || !op.operation.sudo, "{op} elevates");
        }
        assert_eq!(operations().len(), READS.len() + RUNS.len());
        // A client is written from the reference alone.
        let reference = include_str!("../../docs/REFERENCE.md");
        for (op, _) in READS {
            assert!(reference.contains(&format!("| `{op}` |")), "{op}");
        }
        for (op, _) in RUNS {
            assert!(reference.contains(&format!("`{op}`")), "{op}");
        }
    }

    #[test]
    fn a_run_takes_no_more_than_it_uses() {
        let taken = |op: Op, args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            runnable(&op.to_string(), &args).is_ok()
        };
        let pin = ["--pin", "paru", "abc", ""];
        assert!(taken(ops::repair::RUN, &[]));
        assert!(!taken(ops::repair::RUN, &["Security check"]));
        assert!(taken(
            ops::features::INSTALL,
            &[&pin[..], &["paru"]].concat()
        ));
        assert!(!taken(ops::features::INSTALL, &["paru", "Security check"]));
        // A review says nothing to what builds nothing.
        assert!(!taken(
            ops::mirrors::SAVE,
            &[&pin[..], &["/tmp/a"]].concat()
        ));
        assert!(taken(ops::packages::REMOVE, &["a"; 100]));
        assert!(!taken(ops::packages::REMOVE, &vec![""; LONGEST + 1]));
        assert!(!taken(ops::packages::REMOVE, &[&"a".repeat(LONGEST + 1)]));
        assert!(reading("packages search", &["a".repeat(LONGEST + 1)]).is_err());
        assert!(reading("packages search", &["a".into()]).is_ok());
    }

    #[test]
    fn a_package_file_others_could_change_is_not_installed() {
        let taken = |file: &str| runnable("packages downgrade", &[file.into()]).is_ok();
        assert!(taken(
            "https://archive.archlinux.org/packages/f/foo/foo-1-1-any.pkg.tar.zst"
        ));
        assert!(taken("/etc/passwd"));
        assert!(!taken("/usr/bin/no-such-file"));
        let own = crate::files::testing::TestPath::new("own");
        std::fs::write(&*own, "").unwrap();
        // The folder is open to everyone, whoever owns the file.
        assert!(!taken(&own.display().to_string()));
        std::fs::remove_file(&*own).unwrap();
        // So is the one with the link on the way to it, also where another link leads there.
        let moved = |path: &Path| match path.to_str()? {
            "/cache" => Some((0, 0o777, Some("home/u/pkgs".into()))),
            "/home/u/pkgs" => Some((1000, 0o777, Some("/var/pkg".into()))),
            _ => Some((0, 0o755, None)),
        };
        assert!(only_root("/var/pkg/foo".as_ref(), 8, &moved));
        assert!(!only_root("/cache/foo".as_ref(), 8, &moved));
        let round = |_: &Path| Some((0, 0o777, Some("/a".into())));
        assert!(!only_root("/a".as_ref(), 8, &round));
        std::os::unix::fs::symlink("/etc", &*own).unwrap();
        assert!(!taken(&own.join("passwd").display().to_string()));
    }

    /// The answer to a reading, through the type its operation answers with.
    fn told<T: Serialize + DeserializeOwned>(query: Query<T>, answer: Value) -> (Op, Value, Value) {
        let typed: T = serde_json::from_value(answer.clone()).unwrap();
        let bytes = serde_json::to_vec(&typed).unwrap();
        (query.op, shape(query.op).unwrap()(&bytes).unwrap(), answer)
    }

    fn printed(op: Op, out: &str, answer: Value) -> (Op, Value, Value) {
        (op, shape(op).unwrap()(out.as_bytes()).unwrap(), answer)
    }

    #[test]
    fn a_reading_keeps_the_shape_clients_rely_on() {
        let sized = json!([{"name": "a", "bytes": 5}]);
        let entries = json!([{"time": 1, "ident": "a", "message": "b"}]);
        let package = json!({
            "name": "a", "package_base": "a", "version": "1", "description": "b", "url": "c",
            "num_votes": 1, "popularity": 0.5, "out_of_date": 1, "maintainer": "d",
            "last_modified": 2, "depends": ["e"], "make_depends": ["f"], "check_depends": ["g"],
        });
        let update = |source: &str| json!({"source": source, "name": "a", "old": "1", "new": "2", "title": "", "branch": ""});
        let pending = json!({
            "updates": [update("repo"), update("aur"), update("flatpak")], "failed": ["aur"],
        });
        let probed = Features {
            list: vec![
                ("paru".into(), Status::Ok("2.1".into())),
                ("yay".into(), Status::Missing),
                ("meld".into(), Status::Broken),
            ],
            facts: ["gnome".to_string()].into(),
            ..Features::default()
        };
        let probed = serde_json::to_string(&probed).unwrap();
        let all = [
            told(
                ops::cleanup::PLAN,
                json!({
                    "orphans": sized, "cache": sized, "aur": sized,
                    "docker": {"state": "stopped"},
                    "podman": {"state": "ready", "unused": ["foo:1"], "bytes": 5},
                }),
            ),
            printed(
                ops::features::PROBE.op,
                &probed,
                json!({
                    "packages": [
                        {"name": "paru", "state": "ok", "version": "2.1"},
                        {"name": "yay", "state": "missing", "version": null},
                        {"name": "meld", "state": "broken", "version": null},
                    ],
                    "facts": ["gnome"],
                }),
            ),
            told(ops::features::REMOVAL, json!(["foo"])),
            told(
                ops::firmware::LIST,
                json!([{"device": "a", "current": "1", "new": "2", "summary": "b"}]),
            ),
            told(
                ops::mirrors::LIST,
                json!({"changed": 1700000000, "timer": true, "servers": ["example.org"]}),
            ),
            printed(ops::mirrors::READ, "Server = a", json!("Server = a")),
            told(ops::packages::AUR_INFO, json!([package])),
            told(ops::packages::AUR_SEARCH, json!([package])),
            printed(
                ops::packages::INFO.op,
                r#"[["Name", "foo"], ["Version", "1"]]"#,
                json!({"Name": "foo", "Version": "1"}),
            ),
            told(
                ops::packages::INSTALLED,
                json!([{"name": "a", "version": "1", "explicit": true, "foreign": false}]),
            ),
            printed(
                ops::packages::PKGBUILD,
                "commit\tabc\nfile\tPKGBUILD\n\tpkgname=foo\nfile\ta.png\nbinary\n",
                json!({"commit": "abc", "files": [
                    {"name": "PKGBUILD", "text": "pkgname=foo\n", "utf8": true},
                    {"name": "a.png", "text": null, "utf8": true},
                ]}),
            ),
            told(ops::packages::REMOVAL, json!(["foo"])),
            told(
                ops::packages::SEARCH,
                json!([{
                    "repo": "extra", "name": "a", "version": "1", "description": "b",
                    "installed": true,
                }]),
            ),
            told(ops::packages::UNMET, json!(["foo"])),
            told(
                ops::packages::VERSIONS,
                json!({
                    "versions": [{"version": "1", "location": "/a", "cached": true}],
                    "unreachable": true,
                }),
            ),
            printed(ops::pacnew::DIFF, "-a", json!("-a")),
            told(ops::pacnew::LIST, json!(["/etc/a.pacnew"])),
            told(
                ops::services::LIST,
                json!([{
                    "user": true, "unit": "a.service", "description": "b", "active": "active",
                    "enabled": "enabled", "session": false,
                }]),
            ),
            told(ops::services::LOG, entries.clone()),
            told(ops::system::ERRORS, entries),
            told(
                ops::system::STATE,
                json!({
                    "hostname": "a", "reboot": true, "unfinished": false, "kernel": "7", "booted": 1700000000,
                    "pacman": "7", "desktop": "GNOME", "session": "wayland",
                }),
            ),
            told(ops::upgrade::AUR, pending.clone()),
            told(ops::upgrade::LIST, pending),
            told(
                ops::upgrade::NEWS,
                json!([{"title": "a", "link": "b", "date": "c", "html": "d"}]),
            ),
        ];
        assert!(
            all.iter()
                .map(|(op, ..)| op)
                .eq(READS.iter().map(|(op, _)| op))
        );
        for (op, got, expected) in all {
            assert_eq!(got, expected, "{op}");
        }
    }

    #[test]
    fn output_is_compact_whatever_the_settings_say() {
        let chosen = Settings {
            output: Some("verbose".into()),
            aur_review: Some(false),
            ..Settings::default()
        };
        assert!(chosen.terminal());
        run::configure(&compact(chosen), None);
        assert!(!run::terminal());
        run::configure(&Settings::default(), None);
    }
}
