//! Packages: one search over what is installed, the repositories and the AUR.

use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::review;
use super::run::{Builds, Job, start};
use crate::data::packages::{Found, day, escape_regex, field, parse_info, parse_search};
use crate::data::versions::{Version, parse as parse_versions, unreachable};
use crate::data::{aur, date};
use crate::i18n::{t, tf};
use crate::ops;
use crate::run::{self, Failure, query, query_bytes};
use crate::ui::detail::{Act, Block, Detail, loaded};
use crate::ui::fetch::{Fetch, Task};
use crate::ui::icon;
use crate::ui::input::Input;
use crate::ui::list::{Lead, List, Picked, Row};
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Page, Tone};

/// Typing waits this long before it searches, so a word is searched once.
const PAUSE: Duration = Duration::from_millis(300);
const LIMIT: usize = 200;
/// Shorter, the AUR answers with too many results.
const AUR_LETTERS: usize = 3;
/// Answers kept for the session, for each source.
const KEPT: usize = 32;

/// Whether the AUR is asked for `q`.
fn asks_aur(q: &str) -> bool {
    run::aur().is_some() && q.chars().count() >= AUR_LETTERS
}

/// What one source answered for one text.
enum Answer {
    Repo(String, Result<Vec<Found>, Failure>),
    Aur(String, Result<Vec<aur::Package>, Failure>),
}

/// The answers of one source, the newest last.
struct Kept<T>(VecDeque<(String, Result<Vec<T>, Failure>)>);

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Kept(VecDeque::new())
    }
}

impl<T> Kept<T> {
    fn put(&mut self, q: String, answer: Result<Vec<T>, Failure>) {
        self.0.retain(|(k, _)| *k != q);
        self.0.push_back((q, answer));
        if self.0.len() > KEPT {
            self.0.pop_front();
        }
    }

    /// The answer for `q`, else what a text within it found, narrowed by `matches`: both sources
    /// match name and description without case, so it holds all `q` finds there.
    fn get(&self, q: &str, matches: impl Fn(&T) -> bool) -> Option<Result<Vec<&T>, &Failure>> {
        if let Some((_, answer)) = self.0.iter().rev().find(|(k, _)| k == q) {
            return Some(answer.as_ref().map(|found| found.iter().collect()));
        }
        let q = q.to_lowercase();
        self.0
            .iter()
            .filter_map(|(k, answer)| Some((k, answer.as_ref().ok()?)))
            .filter(|(k, _)| q.contains(&k.to_lowercase()))
            .max_by_key(|(k, _)| k.len())
            .map(|(_, found)| Ok(found.iter().filter(|f| matches(f)).collect()))
    }

    fn all(&self) -> impl Iterator<Item = &T> {
        self.0
            .iter()
            .rev()
            .filter_map(|(_, a)| a.as_ref().ok())
            .flatten()
    }
}

/// Whether `name` or `description` holds `q`, lowercase.
fn holds(q: &str, name: &str, description: Option<&str>) -> bool {
    name.to_lowercase().contains(q) || description.is_some_and(|d| d.to_lowercase().contains(q))
}

/// A row of the search: a package installed, found in a repository, or found in the AUR.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Pick {
    Local(String),
    Repo(String, String),
    Aur(String),
}

pub struct PackagesPage {
    input: Input,
    list: List<Pick>,
    /// The searches under way, and what they found. A text shows what is kept while it is asked.
    searches: Vec<Task<Answer>>,
    repo: Kept<Found>,
    aur: Kept<aur::Package>,
    due: Option<Instant>,
}

impl PackagesPage {
    pub fn new() -> PackagesPage {
        let mut list = List::default();
        list.markable = true;
        list.marks_stay = true;
        PackagesPage {
            input: Input::new(t("Search packages")),
            list,
            searches: Vec::new(),
            repo: Kept::default(),
            aur: Kept::default(),
            due: None,
        }
    }

    fn rows(&self, ctx: &Ctx) -> Vec<Row<Pick>> {
        let Some(installed) = ctx.shared.installed.ready() else {
            return Vec::new();
        };
        let q = self.input.text.trim().to_lowercase();
        let dropped = ctx.shared.dropped.ready();
        let local = |p: &crate::data::packages::Installed| {
            let (detail, tone) = if dropped.is_some_and(|d| d.contains(&p.name)) {
                (format!("{}  {}", p.version, t("no source")), Tone::Warn)
            } else if p.foreign {
                (format!("{}  AUR", p.version), Tone::Muted)
            } else {
                (p.version.clone(), Tone::Muted)
            };
            let glyph = if p.foreign { icon::ARCH } else { icon::PACKAGE };
            Row::new(Pick::Local(p.name.clone()), p.name.clone())
                .icon(glyph, Tone::Ok)
                .detail(detail, tone)
        };
        if q.is_empty() {
            let mut rows = vec![Row::heading(t("Installed by choice"))];
            rows.extend(installed.iter().filter(|p| p.explicit).map(local));
            return rows;
        }
        // A heading stands only above what it heads.
        fn group(rows: &mut Vec<Row<Pick>>, heading: &str, found: Vec<Row<Pick>>) {
            if !found.is_empty() {
                rows.push(Row::heading(heading));
                rows.extend(found);
            }
        }
        let mut rows = Vec::new();
        group(
            &mut rows,
            t("Installed"),
            installed
                .iter()
                .filter(|p| p.name.to_lowercase().contains(&q))
                .take(LIMIT)
                .map(local)
                .collect(),
        );
        let text = self.input.text.trim();
        let Some(repo) = self
            .repo
            .get(text, |f| holds(&q, &f.name, Some(&f.description)))
        else {
            rows.push(Row::heading(t("Searching")));
            return rows;
        };
        let names: std::collections::HashSet<&str> =
            installed.iter().map(|p| p.name.as_str()).collect();
        let is_installed = |n: &str| names.contains(n);
        let repo = match repo {
            Ok(found) => found
                .iter()
                .filter(|f| !is_installed(&f.name))
                .take(LIMIT)
                .map(|f| {
                    Row::new(Pick::Repo(f.repo.clone(), f.name.clone()), f.name.clone())
                        .icon(icon::PACKAGE, Tone::Muted)
                        .detail(format!("{}  {}", f.version, f.repo), Tone::Muted)
                })
                .collect(),
            Err(f) => vec![Row::heading(f.headline())],
        };
        group(&mut rows, t("Repositories"), repo);
        let aur = self
            .aur
            .get(text, |p| holds(&q, &p.name, p.description.as_deref()));
        if aur.is_none() && asks_aur(text) {
            rows.push(Row::heading(t("Searching")));
            return rows;
        }
        if let Some(aur) = aur {
            let found = match aur {
                Ok(found) => found
                    .iter()
                    .filter(|p| !is_installed(&p.name))
                    .take(LIMIT)
                    .map(|p| {
                        Row::new(Pick::Aur(p.name.clone()), p.name.clone())
                            .icon(icon::ARCH, Tone::Muted)
                            .detail(p.version.clone(), Tone::Muted)
                    })
                    .collect(),
                Err(f) => vec![Row::heading(f.headline())],
            };
            group(&mut rows, "AUR", found);
        }
        if rows.is_empty() {
            rows.push(Row::heading(t("No matches")));
        }
        rows
    }

    fn search(&mut self, ctx: &Ctx) {
        let q = self.input.text.trim().to_string();
        if q.is_empty() {
            return;
        }
        if asks_aur(&q) {
            let q = q.clone();
            self.searches.push(Task::start(ctx, move || {
                let found = query(ops::packages::AUR_SEARCH, &[&q]).and_then(|o| {
                    aur::parse(&o).map_err(|e| Failure::new(ops::packages::AUR_SEARCH, e))
                });
                Answer::Aur(q, found)
            }));
        }
        self.searches.push(Task::start(ctx, move || {
            let found =
                query(ops::packages::SEARCH, &[&escape_regex(&q)]).map(|o| parse_search(&o));
            Answer::Repo(q, found)
        }));
    }

    /// The page of `pick`, filled at once with what the search found.
    fn open(&self, pick: Pick, ctx: &Ctx) -> Flow {
        let page = match pick {
            Pick::Repo(repo, name) => {
                let found = self.repo.all().find(|f| f.name == name && f.repo == repo);
                let seen = found.map(|f| Info {
                    sync: Some(
                        [
                            ("Repository", &f.repo),
                            ("Version", &f.version),
                            ("Description", &f.description),
                        ]
                        .map(|(k, v)| (k.to_string(), v.clone()))
                        .to_vec(),
                    ),
                    ..Info::default()
                });
                PackagePage::new(&name, Source::Repo(format!("{repo}/{name}")), seen)
            }
            Pick::Aur(name) => {
                let found = self.aur.all().find(|p| p.name == name);
                let seen = found.map(|p| Info {
                    aur: Some(p.clone()),
                    ..Info::default()
                });
                PackagePage::new(&name, Source::Aur, seen)
            }
            Pick::Local(name) => {
                let foreign = ctx
                    .shared
                    .installed
                    .ready()
                    .is_some_and(|i| i.iter().any(|p| p.name == name && p.foreign));
                let source = match foreign {
                    true => Source::Aur,
                    false => Source::Repo(name.clone()),
                };
                PackagePage::new(&name, source, None)
            }
        };
        Flow::Push(Box::new(page))
    }
}

impl Page for PackagesPage {
    fn title(&self) -> String {
        t("Packages").into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        self.input.draw(buf, area.x, area.y, area.width, ctx);
        let rest = Rect::new(
            area.x,
            area.y + 2,
            area.width,
            area.height.saturating_sub(2),
        );
        if loaded(&ctx.shared.installed, rest, buf, ctx).is_none() {
            return;
        }
        // A mark goes once what it asked for is done.
        if let Some(installed) = ctx.shared.installed.ready()
            && !self.list.marked.is_empty()
        {
            let names: std::collections::HashSet<&str> =
                installed.iter().map(|p| p.name.as_str()).collect();
            self.list.marked.retain(|pick| match pick {
                Pick::Local(name) => names.contains(name.as_str()),
                Pick::Repo(_, name) | Pick::Aur(name) => !names.contains(name.as_str()),
            });
        }
        let rows = self.rows(ctx);
        self.list.set(rows);
        self.list.draw(rest, buf, ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        let open = match self.list.marked.len() {
            0 => Does::Open,
            n => Does::OpenMarked(n),
        };
        let esc = match self.input.text.is_empty() {
            true => Does::Back,
            false => Does::ClearSearch,
        };
        vec![
            ("↑↓", Does::Choose),
            ("⏎", open),
            ("tab", Does::Mark),
            ("esc", esc),
        ]
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        match key {
            Key::Tab => self.list.toggle_mark(),
            Key::Esc if !self.input.text.is_empty() => {
                self.input.text.clear();
                self.list.marked.clear();
            }
            Key::Esc | Key::Ctrl('c') => return Flow::Ignored,
            // What is marked opens whatever the list shows, also no row at all.
            Key::Enter if !self.list.marked.is_empty() => {
                return Flow::Push(Box::new(MarkedPage::new(self.list.marked.clone())));
            }
            Key::Up
            | Key::Down
            | Key::WheelUp
            | Key::WheelDown
            | Key::PageUp
            | Key::PageDown
            | Key::Enter => {
                if let Picked::Open(pick) = self.list.key(key) {
                    return self.open(pick, ctx);
                }
            }
            // Only another text is searched for, not a cursor moved in it.
            k => {
                let before = self.input.text.clone();
                if self.input.key(k) && self.input.text != before {
                    self.due = Some(Instant::now() + PAUSE);
                }
            }
        }
        Flow::Stay
    }

    fn done(&mut self, _: &mut Ctx) -> Flow {
        let mut answers = Vec::new();
        self.searches.retain_mut(|task| match task.take() {
            Some(answer) => {
                answers.push(answer);
                false
            }
            None => true,
        });
        for answer in answers {
            match answer {
                Answer::Repo(q, found) => self.repo.put(q, found),
                Answer::Aur(q, mut found) => {
                    // Once, as it arrives: the page draws the most popular first.
                    if let Ok(found) = &mut found {
                        found.sort_by(|a, b| b.popularity.total_cmp(&a.popularity));
                    }
                    self.aur.put(q, found);
                }
            }
        }
        Flow::Stay
    }

    fn tick(&mut self, ctx: &mut Ctx) -> Flow {
        if self.due.is_some_and(|d| Instant::now() >= d) {
            self.due = None;
            self.search(ctx);
        }
        Flow::Stay
    }

    fn typing(&self) -> bool {
        true
    }

    fn animating(&self, ctx: &Ctx) -> bool {
        self.due.is_some() || matches!(ctx.shared.installed, Loaded::Loading)
    }
}

/// Where a package is read besides what is installed: `repo/name` or a name pacman resolves, or
/// the AUR.
enum Source {
    Repo(String),
    Aur,
}

/// What is known about one package: installed, in a repository, in the AUR.
#[derive(Clone, Default)]
struct Info {
    local: Option<Vec<(String, String)>>,
    sync: Option<Vec<(String, String)>>,
    aur: Option<aur::Package>,
}

pub struct PackagePage {
    name: String,
    fetch: Fetch<Info>,
    detail: Detail,
}

impl PackagePage {
    /// `seen` is shown until the details arrive.
    fn new(name: &str, source: Source, seen: Option<Info>) -> PackagePage {
        let n = name.to_string();
        let info = |from: &str, id: &str| {
            query(ops::packages::INFO, &[from, id])
                .ok()
                .map(|o| parse_info(&o))
        };
        let mut fetch = Fetch::new(move || {
            let (local, (sync, aur)) = std::thread::scope(|s| {
                let local = s.spawn(|| info("local", &n));
                let other = match &source {
                    Source::Repo(id) => (info("sync", id), None),
                    Source::Aur => (
                        None,
                        query(ops::packages::AUR_INFO, &[&n])
                            .ok()
                            .and_then(|o| aur::parse(&o).ok())
                            .and_then(|mut v| v.pop()),
                    ),
                };
                let local = local
                    .join()
                    .unwrap_or_else(|p| std::panic::resume_unwind(p));
                (local, other)
            });
            if local.is_none() && sync.is_none() && aur.is_none() {
                return Err(Failure::classify(
                    ops::packages::INFO,
                    Some(11),
                    None,
                    Vec::new(),
                ));
            }
            Ok(Info { local, sync, aur })
        });
        if let Some(seen) = seen {
            fetch.value = Loaded::Ready(seen);
        }
        PackagePage {
            name: name.to_string(),
            fetch,
            detail: Detail::default(),
        }
    }

    fn build(&mut self, info: &Info) {
        let mut body = Vec::new();
        let main = info.sync.as_ref().or(info.local.as_ref());
        let get = |key: &str| main.and_then(|f| field(f, key)).map(str::to_string);
        let repo = get("Repository").unwrap_or_else(|| {
            if info.aur.is_some() {
                "aur".into()
            } else {
                String::new()
            }
        });
        let aur = info.aur.as_ref();
        fact(
            &mut body,
            t("Description"),
            get("Description").or_else(|| aur.and_then(|a| a.description.clone())),
            Tone::Normal,
        );
        fact(&mut body, t("Source"), Some(repo.clone()), Tone::Normal);
        fact(
            &mut body,
            t("Version"),
            get("Version").or_else(|| aur.map(|a| a.version.clone())),
            Tone::Normal,
        );
        fact(&mut body, t("License"), get("Licenses"), Tone::Normal);
        // pacman's own figure, in the units of the rest of the interface.
        let size =
            get("Installed Size").map(|s| crate::data::format_size(crate::data::parse_size(&s)));
        fact(&mut body, t("Size"), size, Tone::Normal);
        fact(
            &mut body,
            t("Website"),
            get("URL").or_else(|| aur.and_then(|a| a.url.clone())),
            Tone::Normal,
        );
        let depends = get("Depends On")
            .map(|d| d.split_whitespace().count())
            .or_else(|| aur.and_then(|a| a.depends.as_ref()).map(Vec::len));
        fact(
            &mut body,
            t("Dependencies"),
            depends.map(|n| n.to_string()),
            Tone::Normal,
        );
        if let Some(a) = aur {
            fact(
                &mut body,
                t("Maintainer"),
                Some(
                    a.maintainer
                        .clone()
                        .unwrap_or_else(|| t("none, orphaned").into()),
                ),
                if a.maintainer.is_none() {
                    Tone::Warn
                } else {
                    Tone::Normal
                },
            );
            fact(
                &mut body,
                t("Votes"),
                Some(format!("{}  ({:.2})", a.num_votes, a.popularity)),
                Tone::Normal,
            );
            fact(
                &mut body,
                t("Changed"),
                jiff::Timestamp::from_second(a.last_modified).ok().map(date),
                Tone::Normal,
            );
            if let Some(flagged) = a
                .out_of_date
                .and_then(|s| jiff::Timestamp::from_second(s).ok())
            {
                fact(
                    &mut body,
                    t("Out of date since"),
                    Some(date(flagged)),
                    Tone::Error,
                );
            }
        } else {
            let built = get("Build Date").map(|d| day(&d));
            fact(&mut body, t("Built"), built, Tone::Normal);
        }
        body.push(Block::Blank);
        match &info.local {
            Some(local) => {
                let installed = |k: &str| field(local, k).map(str::to_string);
                fact(&mut body, t("Installed"), installed("Version"), Tone::Ok);
                fact(
                    &mut body,
                    t("Since"),
                    installed("Install Date").map(|d| day(&d)),
                    Tone::Normal,
                );
                let reason = installed("Install Reason").map(|r| {
                    if r.starts_with("Explicitly") {
                        t("by choice").to_string()
                    } else {
                        t("as a dependency").to_string()
                    }
                });
                fact(&mut body, t("Reason"), reason, Tone::Normal);
                let required =
                    installed("Required By").map(|r| r.split_whitespace().count().to_string());
                fact(&mut body, t("Needed by"), required, Tone::Normal);
            }
            None => fact(&mut body, t("Installed"), Some(t("no").into()), Tone::Muted),
        }

        let n = self.name.clone();
        let mut acts = Vec::new();
        if info.local.is_some() {
            let name = n.clone();
            acts.push(
                Act::new(t("Remove"), move |ctx: &mut Ctx| {
                    let text = tf(
                        "Remove {name}?\nRemoves with pacman -Rns.",
                        &[("name", &name)],
                    );
                    Flow::Push(start(
                        Job::new(ops::packages::REMOVE, vec![name.clone()]).confirm(text),
                        ctx,
                    ))
                })
                .icon(icon::REMOVE),
            );
            if info.sync.is_some() {
                let name = n.clone();
                acts.push(
                    Act::new(t("Install an older version"), move |_| {
                        Flow::Push(Box::new(VersionsPage::new(&name)))
                    })
                    .icon(icon::OLDER)
                    .does(Does::Open),
                );
            }
        } else if info.sync.is_some() {
            let id = format!("{repo}/{n}");
            acts.push(
                Act::new(t("Install"), move |ctx: &mut Ctx| {
                    Flow::Push(start(
                        Job::new(ops::packages::INSTALL, vec!["repo".into(), id.clone()]),
                        ctx,
                    ))
                })
                .icon(icon::INSTALL),
            );
        } else if info.aur.is_some() {
            let name = n.clone();
            let helper = run::aur()
                .is_none()
                .then(|| t("needs paru or yay").to_string());
            acts.push(
                Act::new(t("Install from the AUR"), move |ctx: &mut Ctx| {
                    Flow::Push(start(
                        Job::new(ops::packages::INSTALL, vec!["aur".into(), name.clone()])
                            .named(t("Install"))
                            .builds(Builds::Named(vec![name.clone()])),
                        ctx,
                    ))
                })
                .icon(icon::INSTALL)
                .unless(helper),
            );
        }
        if let Some(a) = aur {
            let base = a.package_base.clone();
            acts.push(
                Act::new(t("Show the PKGBUILD"), move |_| {
                    Flow::Push(Box::new(PkgbuildPage::new(&base)))
                })
                .icon(icon::CODE)
                .does(Does::Open),
            );
        }
        self.detail.set(body, acts);
        // What the repository says stays while the rest scrolls.
        self.detail.pin_head();
    }
}

impl Page for PackagePage {
    fn title(&self) -> String {
        self.name.clone()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        self.fetch.ensure(ctx);
        let Some(info) = loaded(&self.fetch.value, area, buf, ctx).cloned() else {
            return;
        };
        self.build(&info);
        self.detail.draw(area, buf, ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        self.detail.hints()
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        self.detail.key(key, ctx)
    }

    fn done(&mut self, _: &mut Ctx) -> Flow {
        self.fetch.receive();
        Flow::Stay
    }

    fn animating(&self, _: &Ctx) -> bool {
        matches!(self.fetch.value, Loaded::Loading)
    }
}

fn fact(body: &mut Vec<Block>, label: &str, value: Option<String>, tone: Tone) {
    if let Some(v) = value.filter(|v| !v.is_empty()) {
        body.push(Block::Field(label.to_string(), v, tone));
    }
}

/// The marked search results: install what is not there, remove what is.
struct MarkedPage {
    detail: Detail,
}

impl MarkedPage {
    fn new(marked: BTreeSet<Pick>) -> MarkedPage {
        let mut repo = Vec::new();
        let mut from_aur = Vec::new();
        let mut local = Vec::new();
        for pick in marked {
            match pick {
                Pick::Repo(r, name) => repo.push(format!("{r}/{name}")),
                Pick::Aur(name) => from_aur.push(name),
                Pick::Local(name) => local.push(name),
            }
        }
        let mut body = Vec::new();
        let mut acts = Vec::new();
        for (heading, list) in [
            (t("Install"), [repo.clone(), from_aur.clone()].concat()),
            (t("Remove"), local.clone()),
        ] {
            if !list.is_empty() {
                body.push(Block::Heading(heading.to_string()));
                for p in list {
                    let name = p.rsplit('/').next().unwrap_or(&p).to_string();
                    body.push(Block::Row(
                        Lead::Icon(icon::PACKAGE, Tone::Muted),
                        vec![(name, Tone::Normal)],
                        Vec::new(),
                    ));
                }
                body.push(Block::Blank);
            }
        }
        if !local.is_empty() && (!repo.is_empty() || !from_aur.is_empty()) {
            let installs: Vec<&str> = repo
                .iter()
                .map(|p| p.rsplit('/').next().unwrap_or(p))
                .chain(from_aur.iter().map(String::as_str))
                .collect();
            let label = tf(
                "Install {n} and remove {m}",
                &[("n", &installs.len()), ("m", &local.len())],
            );
            let text = tf(
                "Install {install} and remove {remove}?\nRemoves with pacman -Rns.",
                &[
                    ("install", &installs.join(", ")),
                    ("remove", &local.join(", ")),
                ],
            );
            let args: Vec<String> = repo
                .iter()
                .map(|p| format!("repo:{p}"))
                .chain(from_aur.iter().map(|p| format!("aur:{p}")))
                .chain(local.iter().map(|p| format!("remove:{p}")))
                .collect();
            let helper = (!from_aur.is_empty() && run::aur().is_none())
                .then(|| t("needs paru or yay").to_string());
            let aur_names = from_aur.clone();
            acts.push(
                Act::new(label, move |ctx: &mut Ctx| {
                    let mut job = Job::new(ops::packages::CHANGE, args.clone())
                        .confirm(text.clone())
                        .named(t("Change"));
                    if !aur_names.is_empty() {
                        job = job.builds(Builds::Named(aur_names.clone()));
                    }
                    Flow::Push(start(job, ctx))
                })
                .icon(icon::INSTALL)
                .unless(helper),
            );
        }
        if !repo.is_empty() {
            acts.push(
                Act::new(
                    tf("Install {n} from the repositories", &[("n", &repo.len())]),
                    move |ctx: &mut Ctx| {
                        Flow::Push(start(
                            Job::new(
                                ops::packages::INSTALL,
                                [vec!["repo".to_string()], repo.clone()].concat(),
                            )
                            .named(t("Install")),
                            ctx,
                        ))
                    },
                )
                .icon(icon::INSTALL),
            );
        }
        if !from_aur.is_empty() {
            let helper = run::aur()
                .is_none()
                .then(|| t("needs paru or yay").to_string());
            acts.push(
                Act::new(
                    tf("Install {n} from the AUR", &[("n", &from_aur.len())]),
                    move |ctx: &mut Ctx| {
                        Flow::Push(start(
                            Job::new(
                                ops::packages::INSTALL,
                                [vec!["aur".to_string()], from_aur.clone()].concat(),
                            )
                            .named(t("Install"))
                            .builds(Builds::Named(from_aur.clone())),
                            ctx,
                        ))
                    },
                )
                .icon(icon::INSTALL)
                .unless(helper),
            );
        }
        if !local.is_empty() {
            acts.push(
                Act::new(
                    tf("Remove {n}", &[("n", &local.len())]),
                    move |ctx: &mut Ctx| {
                        let text = tf(
                            "Remove {names}?\nRemoves with pacman -Rns.",
                            &[("names", &local.join(", "))],
                        );
                        Flow::Push(start(
                            Job::new(ops::packages::REMOVE, local.clone())
                                .confirm(text)
                                .named(t("Remove")),
                            ctx,
                        ))
                    },
                )
                .icon(icon::REMOVE),
            );
        }
        let mut detail = Detail::default();
        detail.set(body, acts);
        MarkedPage { detail }
    }
}

impl Page for MarkedPage {
    fn title(&self) -> String {
        t("Marked").into()
    }
    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        self.detail.draw(area, buf, ctx);
    }
    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        self.detail.hints()
    }
    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        self.detail.key(key, ctx)
    }
}

/// The versions a package can go back to, newest first.
pub struct VersionsPage {
    name: String,
    /// The versions, and whether the archive could not be asked.
    fetch: Fetch<(Vec<Version>, bool)>,
    list: List<String>,
    focused: bool,
}

impl VersionsPage {
    pub fn new(name: &str) -> VersionsPage {
        let n = name.to_string();
        let fetch = Fetch::new(move || {
            query(ops::packages::VERSIONS, &[&n]).map(|o| (parse_versions(&o), unreachable(&o)))
        });
        VersionsPage {
            name: name.to_string(),
            fetch,
            list: List::filterable(),
            focused: false,
        }
    }
}

impl Page for VersionsPage {
    fn title(&self) -> String {
        t("Older versions").into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        self.fetch.ensure(ctx);
        let Some((versions, offline)) = loaded(&self.fetch.value, area, buf, ctx) else {
            return;
        };
        let offline = offline.then(|| t("Arch Linux Archive unreachable"));
        let current = ctx
            .shared
            .installed
            .ready()
            .and_then(|all| all.iter().find(|p| p.name == self.name))
            .map(|p| p.version.clone());
        if versions.is_empty() {
            crate::ui::detail::show(
                vec![Block::Text(
                    offline.unwrap_or(t("No other version available.")).into(),
                    Tone::Muted,
                )],
                area,
                buf,
                ctx,
            );
            return;
        }
        let rows = versions
            .iter()
            .map(|v| {
                let place = if v.cached {
                    t("in the cache")
                } else {
                    t("in the archive")
                };
                let mut row =
                    Row::new(v.location.clone(), v.version.clone()).detail(place, Tone::Muted);
                if current.as_deref() == Some(v.version.as_str()) {
                    row = row.dot(Tone::Ok).detail(t("installed"), Tone::Ok);
                } else {
                    row = row.dot(Tone::Muted);
                }
                row
            })
            .chain(offline.map(Row::heading))
            .collect();
        self.list.set(rows);
        // The one meant is the newest older than the installed one.
        if !self.focused {
            self.focused = true;
            let from_installed = versions
                .iter()
                .skip_while(|v| current.as_deref() != Some(v.version.as_str()));
            if let Some(older) = from_installed.into_iter().nth(1) {
                self.list.focus(&older.location);
            }
        }
        self.list.draw(area, buf, ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        super::list_hints(self.list.typing())
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        match self.list.key(key) {
            Picked::Open(location) => {
                let Some(version) = self.list.selected().map(|r| r.label.clone()) else {
                    return Flow::Stay;
                };
                let text = tf(
                    "Install {name} {version}?",
                    &[("name", &self.name), ("version", &version)],
                );
                Flow::Push(start(
                    Job::new(ops::packages::DOWNGRADE, vec![location])
                        .confirm(text)
                        .named(t("Install")),
                    ctx,
                ))
            }
            Picked::Used => Flow::Stay,
            Picked::Ignored => Flow::Ignored,
        }
    }

    fn done(&mut self, _: &mut Ctx) -> Flow {
        self.fetch.receive();
        Flow::Stay
    }

    fn typing(&self) -> bool {
        self.list.typing()
    }

    fn animating(&self, _: &Ctx) -> bool {
        matches!(self.fetch.value, Loaded::Loading)
    }
}

pub struct PkgbuildPage {
    fetch: Fetch<(aur::File, Vec<aur::File>)>,
    detail: Detail,
    shown: bool,
}

impl PkgbuildPage {
    pub fn new(base: &str) -> PkgbuildPage {
        let b = base.to_string();
        PkgbuildPage {
            fetch: Fetch::new(move || review::files(&query_bytes(ops::packages::PKGBUILD, &[&b])?)),
            detail: Detail::default(),
            shown: false,
        }
    }
}

impl Page for PkgbuildPage {
    fn title(&self) -> String {
        "PKGBUILD".into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        self.fetch.ensure(ctx);
        let Some((pkgbuild, others)) = loaded(&self.fetch.value, area, buf, ctx) else {
            return;
        };
        if !self.shown {
            self.shown = true;
            let mut body = vec![review::file(pkgbuild)];
            body.extend(review::others(others));
            self.detail.set(body, Vec::new());
        }
        self.detail.draw(area, buf, ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        self.detail.hints()
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        self.detail.key(key, ctx)
    }

    fn done(&mut self, _: &mut Ctx) -> Flow {
        self.fetch.receive();
        Flow::Stay
    }

    fn animating(&self, _: &Ctx) -> bool {
        matches!(self.fetch.value, Loaded::Loading)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;

    /// What the page shows of what `packages pkgbuild` prints.
    fn shown(out: &'static str) -> String {
        const AREA: Rect = Rect::new(0, 0, 40, 20);
        let mut page = PkgbuildPage {
            fetch: Fetch::new(move || review::files(out.as_bytes())),
            detail: Detail::default(),
            shown: false,
        };
        let (tx, read) = sync_channel(9);
        let (settings, state, wake) = (Default::default(), Default::default(), || {});
        let themes = crate::theme::all();
        let mut ctx = Ctx::new(
            tx,
            std::sync::Arc::new(wake),
            settings,
            None,
            state,
            themes,
            false,
        );
        page.draw(AREA, &mut Buffer::empty(AREA), &mut ctx);
        read.recv().unwrap();
        page.done(&mut ctx);
        let mut buf = Buffer::empty(AREA);
        page.draw(AREA, &mut buf, &mut ctx);
        buf.content().iter().map(|cell| cell.symbol()).collect()
    }

    #[test]
    fn a_pkgbuild_that_is_no_text_says_so() {
        let shown = shown("commit\t6a21\nfile\tPKGBUILD\nbinary\nfile\tfix.patch\n\t+pkgver=2\n");
        assert!(shown.starts_with("Not a text file."), "{shown}");
        assert!(shown.contains("+pkgver=2"), "{shown}");
    }

    #[test]
    fn a_package_without_a_pkgbuild_is_a_failure() {
        let shown = shown("commit\t6a21\n");
        assert!(shown.contains("no PKGBUILD"), "{shown}");
    }
}
