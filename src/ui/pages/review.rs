//! The files an AUR build runs, in full and in colour, and yes or no to building them.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::run::{Builds, Job, ask};
use crate::data::aur;
use crate::i18n::{t, tf};
use crate::ops::{self, upgrade::REVIEWED};
use crate::run::{self, Failure, query, query_bytes};
use crate::ui::draw::{cut, put};
use crate::ui::fetch::Task;
use crate::ui::signs::Span;
use crate::ui::widgets::detail::{Act, Block, Detail, failure, loaded};
use crate::ui::widgets::editor::Editor;
use crate::ui::widgets::list::{List, NoYes, Picked, Row};
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Nav, Page, Tone, highlight, icon};

/// What a build takes: the packages asked for, every base it builds, the dependencies neither a
/// repository nor the AUR has, and what an update leaves out, with the reason.
pub struct Plan {
    names: Vec<String>,
    bases: Vec<Base>,
    unknown: Vec<String>,
    left_out: Vec<(String, Why)>,
}

/// Why an update leaves a package out: a script of it cannot be shown, or it needs one left out.
#[derive(Debug, PartialEq)]
enum Why {
    Unreadable(String),
    Needs(String),
}

struct Base {
    name: String,
    version: String,
    commit: String,
    pkgbuild: String,
    /// The rest of the package, such as install scripts and patches.
    others: Vec<aur::File>,
}

/// Whether Bash runs a file of this name.
fn script(name: &str) -> bool {
    name == "PKGBUILD" || name.ends_with(".install") || name.ends_with(".sh")
}

/// Lines without a sign in their margin.
fn plain(lines: Vec<Vec<Span>>) -> Block {
    let bare = lines.into_iter().map(|line| (Span::default(), line));
    Block::File(bare.collect())
}

/// A file of a package in full, a script in the colours of Bash, and a note for what is no text.
pub fn file(file: &aur::File) -> Block {
    match &file.text {
        Some(text) if script(&file.name) => plain(highlight::bash(text)),
        Some(text) => plain(
            aur::lines(text)
                .map(|l| vec![(l.to_string(), Tone::Normal, false)])
                .collect(),
        ),
        None => Block::Text(t("Not a text file.").into(), Tone::Muted),
    }
}

/// The files beside a PKGBUILD, each under its name.
pub fn others(files: &[aur::File]) -> Vec<Block> {
    let mut body = Vec::new();
    for other in files {
        body.extend([
            Block::Blank,
            Block::Heading(other.name.clone()),
            file(other),
        ]);
    }
    body
}

fn plan(builds: &Builds) -> Result<Plan, Failure> {
    let names: Vec<String> = match builds {
        Builds::Named(names) => names.clone(),
        Builds::Pending => query(ops::upgrade::AUR, &[])?
            .updates
            .into_iter()
            .map(|u| u.name)
            .collect(),
    };
    let info = |names: &[&str]| query(ops::packages::AUR_INFO, names);
    let mut unmet = Vec::new();
    let (found, unknown) = resolve(&names, info, |needs| {
        let found = query(ops::packages::UNMET, needs)?;
        unmet.extend(found.iter().cloned());
        Ok(found)
    })?;
    let named = bases_of(&found);
    let read = |(name, version): &(String, String)| {
        let out = query_bytes(ops::packages::PKGBUILD, &[name])?;
        base(name.clone(), version.clone(), &out)
    };
    let mut bases = Vec::new();
    let mut unreadable = Vec::new();
    for (read, (name, _)) in fetched(&named, read)?.into_iter().zip(named) {
        match read {
            Ok(base) => bases.push(base),
            Err(file) => unreadable.push((name, file)),
        }
    }
    let all = Plan {
        names,
        bases,
        unknown,
        left_out: Vec::new(),
    };
    reviewable(all, builds, &found, &unmet, &unreadable)
}

/// How many bases are read at once, each a clone the AUR serves.
const AT_ONCE: usize = 4;

/// What `fetch` reads of each of `named`, in their order, `AT_ONCE` at a time. After a failure
/// no further one starts, and the failure told is the first in their order.
fn fetched<T: Sync, R: Send>(
    named: &[T],
    fetch: impl Fn(&T) -> Result<R, Failure> + Sync,
) -> Result<Vec<R>, Failure> {
    let (next, failed) = (AtomicUsize::new(0), AtomicBool::new(false));
    let read = || {
        let mut read = Vec::new();
        while !failed.load(Ordering::SeqCst) {
            let at = next.fetch_add(1, Ordering::SeqCst);
            let Some(one) = named.get(at) else {
                break;
            };
            let fetched = fetch(one);
            failed.fetch_or(fetched.is_err(), Ordering::SeqCst);
            read.push((at, fetched));
        }
        read
    };
    let mut read: Vec<(usize, Result<R, Failure>)> = std::thread::scope(|at_once| {
        let readers = (0..AT_ONCE.min(named.len())).map(|_| at_once.spawn(read));
        let readers: Vec<_> = readers.collect();
        let read = readers.into_iter().flat_map(|reader| {
            let read = reader.join();
            read.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        });
        read.collect()
    });
    read.sort_by_key(|(at, _)| *at);
    read.into_iter().map(|(_, fetched)| fetched).collect()
}

/// The plan without what cannot be shown. An update leaves out such a package and those that need
/// it, anything else asked for by name is refused as a whole, as is a plan with nothing left.
fn reviewable(
    mut plan: Plan,
    builds: &Builds,
    found: &[aur::Package],
    unmet: &[String],
    unreadable: &[(String, String)],
) -> Result<Plan, Failure> {
    let refused = |(base, file): &(String, String)| {
        let detail = format!("{base}: {file} is not a UTF-8 text file");
        Failure::refused(ops::packages::PKGBUILD, detail)
    };
    if let (Builds::Named(_), Some(first)) = (builds, unreadable.first()) {
        return Err(refused(first));
    }
    if !plan.names.is_empty() && found.is_empty() {
        let detail = format!("Not in the AUR: {}", plan.unknown.join(", "));
        return Err(Failure::refused(ops::packages::AUR_INFO.op, detail));
    }
    let needed = |p: &aur::Package| -> Vec<String> {
        let needs = p.needs().filter(|need| unmet.contains(need));
        needs.map(|need| aur::bare(need).to_string()).collect()
    };
    // Once around for each package at most, as every round leaves one out.
    let mut out: Vec<(String, Why)> = Vec::new();
    while let Some(next) = found.iter().find_map(|p| {
        if out.iter().any(|(name, _)| *name == p.name) {
            return None;
        }
        let file = unreadable.iter().find(|(base, _)| *base == p.package_base);
        let why = match file {
            Some((_, file)) => Why::Unreadable(file.clone()),
            None => {
                let needs = needed(p);
                let (name, _) = out.iter().find(|(name, _)| needs.contains(name))?;
                Why::Needs(name.clone())
            }
        };
        Some((p.name.clone(), why))
    }) {
        out.push(next);
    }
    if out.is_empty() {
        return Ok(plan);
    }
    plan.names
        .retain(|n| !out.iter().any(|(name, _)| name == n));
    // What only a package left out needs is not built either.
    let mut kept = plan.names.clone();
    let mut at = 0;
    while let Some(name) = kept.get(at).cloned() {
        at += 1;
        for need in found.iter().filter(|p| p.name == name).flat_map(needed) {
            if !kept.contains(&need) {
                kept.push(need);
            }
        }
    }
    let built = |base: &str| {
        let mut packages = found.iter().filter(|p| p.package_base == base);
        packages.any(|p| kept.contains(&p.name))
    };
    plan.bases.retain(|base| built(&base.name));
    if let (true, Some(first)) = (plan.bases.is_empty(), unreadable.first()) {
        return Err(refused(first));
    }
    for (name, why) in &out {
        crate::warn!("{name} left out: {why:?}");
    }
    plan.left_out = out;
    Ok(plan)
}

/// The PKGBUILD `packages pkgbuild` prints first, and the files beside it.
pub fn files(out: &[u8]) -> Result<(aur::File, Vec<aur::File>), Failure> {
    let mut files = aur::files(out).into_iter();
    match files.next() {
        Some(pkgbuild) => Ok((pkgbuild, files.collect())),
        None => Err(Failure::new(ops::packages::PKGBUILD, "no PKGBUILD")),
    }
}

/// A base from what `packages pkgbuild` prints of it. Bash runs a script also where it is no text,
/// so a base with one the page cannot show byte for byte is not built, and the file is named.
fn base(name: String, version: String, out: &[u8]) -> Result<Result<Base, String>, Failure> {
    let (pkgbuild, others) = files(out)?;
    let unseen = std::iter::once(&pkgbuild)
        .chain(others.iter().filter(|file| script(&file.name)))
        .find(|file| file.text.is_none() || !file.utf8)
        .map(|file| file.name.clone());
    let (Some(pkgbuild), None) = (pkgbuild.text, &unseen) else {
        return Ok(Err(unseen.unwrap_or_default()));
    };
    Ok(Ok(Base {
        commit: aur::commit(out).to_string(),
        pkgbuild,
        name,
        version,
        others,
    }))
}

/// The packages asked for, then what only the AUR has of their dependencies, until none is left,
/// and the names the AUR does not know. Every name is asked once, so it ends.
fn resolve(
    names: &[String],
    mut info: impl FnMut(&[&str]) -> Result<Vec<aur::Package>, Failure>,
    mut unmet: impl FnMut(&[&str]) -> Result<Vec<String>, Failure>,
) -> Result<(Vec<aur::Package>, Vec<String>), Failure> {
    let mut found: Vec<aur::Package> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    let mut asked = names.to_vec();
    while !asked.is_empty() {
        let args: Vec<&str> = asked.iter().map(String::as_str).collect();
        let got = info(&args)?;
        unknown.extend(aur::unknown(&asked, &got));
        let from = found.len();
        found.extend(got);
        let mut needs: Vec<&str> = Vec::new();
        for need in found[from..].iter().flat_map(aur::Package::needs) {
            if !needs.contains(&need.as_str()) {
                needs.push(need);
            }
        }
        let mut next: Vec<String> = Vec::new();
        if !needs.is_empty() {
            for name in unmet(&needs)?.iter().map(|need| aur::bare(need)) {
                let known = found.iter().any(|p| p.name == name)
                    || unknown.iter().chain(&next).any(|n| n == name);
                if !known {
                    next.push(name.to_string());
                }
            }
        }
        asked = next;
    }
    Ok((found, unknown))
}

/// Each base once, as split packages share one, with the version it builds.
fn bases_of(found: &[aur::Package]) -> Vec<(String, String)> {
    let mut bases: Vec<(String, String)> = Vec::new();
    for p in found {
        if !bases.iter().any(|(base, _)| *base == p.package_base) {
            bases.push((p.package_base.clone(), p.version.clone()));
        }
    }
    bases
}

pub struct ReviewPage {
    job: Job,
    builds: Builds,
    /// Started at the first drawing, so its end reaches this page. Never anew: what is built is
    /// what was shown.
    read: Option<Task<Result<Plan, Failure>>>,
    plan: Loaded<Plan>,
    detail: Detail,
    shown: bool,
    /// The text the person gave each base, none where it stays as the AUR has it.
    edited: Vec<Option<String>>,
    mode: Mode,
    /// Yes or no under the question, the cursor on no.
    answer: NoYes,
}

enum Mode {
    Reading,
    /// Which PKGBUILD to edit, where there are several.
    Choosing(List<usize>),
    /// One PKGBUILD in the editor, and the question whether to leave the changes, while it is
    /// asked.
    Editing(usize, Editor, Option<NoYes>),
}

impl ReviewPage {
    pub fn new(job: Job, builds: Builds) -> ReviewPage {
        ReviewPage {
            job,
            builds,
            read: None,
            plan: Loaded::Loading,
            detail: Detail::default(),
            shown: false,
            edited: Vec::new(),
            mode: Mode::Reading,
            answer: NoYes::default(),
        }
    }

    fn edit(&self, at: usize) -> Option<&String> {
        self.edited.get(at).and_then(Option::as_ref)
    }

    /// The job as reviewed: an update builds the AUR packages shown, not what came since, also
    /// where none was shown, and each at the commit shown, its PKGBUILD as the person left it.
    fn reviewed(&self) -> Result<Job, Failure> {
        let mut job = self.job.clone();
        let Loaded::Ready(plan) = &self.plan else {
            return Ok(job);
        };
        if matches!(self.builds, Builds::Pending) {
            job.args = [vec![REVIEWED.to_string()], plan.names.clone()].concat();
        }
        let mut args = Vec::new();
        for (at, base) in plan.bases.iter().enumerate() {
            let file = match self.edit(at) {
                Some(text) => run::handed(job.op, text)?,
                None => String::new(),
            };
            args.extend([
                "--pin".to_string(),
                base.name.clone(),
                base.commit.clone(),
                file,
            ]);
        }
        job.args = [args, job.args].concat();
        Ok(job)
    }

    /// On to the run, or the reason it cannot be handed what was reviewed.
    fn go(&mut self) -> Flow {
        match self.reviewed() {
            Ok(job) => Flow::Replace(ask(job)),
            Err(f) => {
                self.fail(&f);
                self.plan = Loaded::Failed(f);
                Flow::Stay
            }
        }
    }

    /// The update of everything else, as where the AUR has nothing to build.
    fn without_aur(&self) -> Job {
        let mut job = self.job.clone();
        job.args = vec![REVIEWED.to_string()];
        job
    }

    /// Why nothing can be built, and for an update the way on without the AUR.
    fn fail(&mut self, f: &Failure) {
        let mut acts = Vec::new();
        if matches!(self.builds, Builds::Pending) {
            let job = self.without_aur();
            acts.push(
                Act::new(t("Update without the AUR"), move |_| {
                    Flow::Replace(ask(job.clone()))
                })
                .icon(icon::UPDATE),
            );
        }
        self.detail.set(failure(f), acts);
    }

    fn open(&self, at: usize, plan: &Plan) -> Mode {
        let text = self.edit(at).unwrap_or(&plan.bases[at].pkgbuild);
        Mode::Editing(at, Editor::new(text).coloured(highlight::bash), None)
    }

    fn body(&self, plan: &Plan, ctx: &Ctx) -> Vec<Block> {
        let mut body = Vec::new();
        for (name, why) in &plan.left_out {
            let why = match why {
                Why::Unreadable(file) => tf("{file} not readable", &[("file", file)]),
                Why::Needs(package) => tf("needs {package}", &[("package", package)]),
            };
            let text = tf("{name} left out: {why}.", &[("name", name), ("why", &why)]);
            body.extend([Block::Text(text, Tone::Warn), Block::Blank]);
        }
        if !plan.unknown.is_empty() {
            let names = plan.unknown.join(", ");
            body.push(Block::Text(
                tf("Not in the AUR: {names}.", &[("names", &names)]),
                Tone::Warn,
            ));
            body.push(Block::Blank);
        }
        for (at, base) in plan.bases.iter().enumerate() {
            let (name, version, text) = (&base.name, &base.version, &base.pkgbuild);
            match self.edit(at) {
                Some(edited) => {
                    let sep = ctx.style.glyphs.separator;
                    body.push(Block::Heading(format!(
                        "{name} {version} {sep} {}",
                        t("edited")
                    )));
                    body.push(Block::File(highlight::changed(text, edited)));
                }
                None => {
                    body.push(Block::Heading(format!("{name} {version}")));
                    body.push(plain(highlight::bash(text)));
                }
            }
            body.extend(others(&base.others));
            body.push(Block::Blank);
        }
        body
    }

    fn draw_reading(&mut self, plan: &Plan, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        let names: [(&str, &dyn std::fmt::Display); 1] = [("names", &plan.names.join(", "))];
        let question = match self.job.op == ops::upgrade::RUN {
            true => tf("Update {names}?", &names),
            false => tf("Install {names}?", &names),
        };
        let question = cut(&question, area.width as usize, ctx.style.glyphs.ellipsis);
        // Apart from the PKGBUILDs by a rule, the question at the foot, its answers a line under it.
        let above = area.height.saturating_sub(5);
        self.detail
            .draw(Rect::new(area.x, area.y, area.width, above), buf, ctx);
        if area.height >= 5 {
            let s = &ctx.style;
            let (y, w) = (area.y + above + 1, area.width);
            let rule = s.glyphs.rule.repeat(w as usize);
            put(buf, area.x, y, &rule, w, s.tone(Tone::Muted));
            put(buf, area.x, y + 1, &question, w, s.bold(Tone::Normal));
            self.answer.draw(buf, area.x, y + 3, ctx);
        }
    }
}

impl Page for ReviewPage {
    fn title(&self) -> String {
        self.job.title()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        if self.read.is_none() {
            let builds = self.builds.clone();
            self.read = Some(Task::start(ctx, move || plan(&builds)));
        }
        if let Loaded::Failed(_) = self.plan {
            self.detail.draw(area, buf, ctx);
            return;
        }
        if loaded(&self.plan, area, buf, ctx).is_none() {
            return;
        }
        let Loaded::Ready(plan) = std::mem::replace(&mut self.plan, Loaded::Loading) else {
            return;
        };
        if !self.shown {
            self.shown = true;
            let body = self.body(&plan, ctx);
            self.detail.set(body, Vec::new());
        }
        match &mut self.mode {
            Mode::Reading => self.draw_reading(&plan, area, buf, ctx),
            Mode::Choosing(list) => {
                list.draw(area, buf, ctx);
            }
            Mode::Editing(at, editor, discard) => {
                let base = &plan.bases[*at];
                let head = format!("{} {} PKGBUILD", base.name, base.version);
                put(
                    buf,
                    area.x,
                    area.y,
                    &head,
                    area.width,
                    ctx.style.bold(Tone::Normal),
                );
                let below = Rect::new(
                    area.x,
                    area.y + 2,
                    area.width,
                    area.height.saturating_sub(2),
                );
                editor.draw(below, buf, ctx);
                if let Some(answer) = discard {
                    let follows = t("The changes are lost.");
                    answer.ask(
                        area,
                        buf,
                        t("Discard changes?"),
                        (follows, Tone::Muted),
                        ctx,
                    );
                }
            }
        }
        self.plan = Loaded::Ready(plan);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        match self.plan {
            Loaded::Ready(_) => {}
            Loaded::Failed(_) => return self.detail.hints(),
            _ => return vec![("esc", Does::Back)],
        }
        match &self.mode {
            Mode::Reading => {
                let mut h = Vec::new();
                if self.detail.hints().contains(&("↑↓", Does::Scroll)) {
                    h.push(("↑↓", Does::Scroll));
                }
                h.extend([
                    ("←→", Does::Choose),
                    ("⏎", Does::Answer),
                    ("e", Does::Edit),
                    ("esc", Does::Back),
                ]);
                h
            }
            Mode::Choosing(_) => vec![("↑↓", Does::Choose), ("⏎", Does::Edit), ("esc", Does::Back)],
            Mode::Editing(_, _, Some(_)) => NoYes::hints(),
            Mode::Editing(_, editor, None) if editor.changed() => {
                vec![("ctrl+s", Does::Save), ("esc", Does::Back)]
            }
            Mode::Editing(..) => vec![("esc", Does::Back)],
        }
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        let Loaded::Ready(plan) = &self.plan else {
            return self.detail.key(key, ctx);
        };
        let mode = std::mem::replace(&mut self.mode, Mode::Reading);
        let (mode, flow) = match mode {
            Mode::Reading => match key {
                Key::Char('e') if plan.bases.len() == 1 => (self.open(0, plan), Flow::Stay),
                Key::Char('e') => {
                    let rows = plan.bases.iter().enumerate();
                    let rows =
                        rows.map(|(at, b)| Row::new(at, format!("{} {}", b.name, b.version)));
                    (Mode::Choosing(List::new(rows.collect())), Flow::Stay)
                }
                // The arrows to the side choose the answer, up and down scroll.
                _ => match self.answer.key(key) {
                    Picked::Open(true) => return self.go(),
                    Picked::Open(false) => return Flow::Pop,
                    Picked::Used => (Mode::Reading, Flow::Stay),
                    Picked::Ignored => (Mode::Reading, self.detail.key(key, ctx)),
                },
            },
            Mode::Choosing(mut list) => match list.key(key) {
                Picked::Open(at) => (self.open(at, plan), Flow::Stay),
                Picked::Ignored if key.nav(false) == Some(Nav::Back) => (Mode::Reading, Flow::Stay),
                Picked::Ignored => (Mode::Choosing(list), Flow::Ignored),
                Picked::Used => (Mode::Choosing(list), Flow::Stay),
            },
            // Asked once: a quit that comes again is meant.
            Mode::Editing(at, editor, Some(answer)) if key == Key::Ctrl('c') => {
                (Mode::Editing(at, editor, Some(answer)), Flow::Ignored)
            }
            Mode::Editing(at, editor, Some(mut answer)) => match answer.key(key) {
                Picked::Open(true) => (Mode::Reading, Flow::Stay),
                Picked::Open(false) => (Mode::Editing(at, editor, None), Flow::Stay),
                Picked::Ignored if key.nav(false) == Some(Nav::Back) => {
                    (Mode::Editing(at, editor, None), Flow::Stay)
                }
                _ => (Mode::Editing(at, editor, Some(answer)), Flow::Stay),
            },
            Mode::Editing(at, mut editor, None) => match key {
                // Asked for a quit as well, as closing the window sends it.
                Key::Esc | Key::Ctrl('c') if editor.changed() => (
                    Mode::Editing(at, editor, Some(NoYes::default())),
                    Flow::Stay,
                ),
                Key::Esc => (Mode::Reading, Flow::Stay),
                Key::Ctrl('s') if editor.changed() => {
                    let text = editor.text();
                    let edited = (text != plan.bases[at].pkgbuild).then_some(text);
                    self.edited.resize(plan.bases.len(), None);
                    self.edited[at] = edited;
                    self.shown = false;
                    self.answer = NoYes::default();
                    (Mode::Reading, Flow::Stay)
                }
                _ if editor.key(key) => (Mode::Editing(at, editor, None), Flow::Stay),
                _ => (Mode::Editing(at, editor, None), Flow::Ignored),
            },
        };
        self.mode = mode;
        flow
    }

    fn paste(&mut self, text: &str, _: &mut Ctx) -> bool {
        match &mut self.mode {
            Mode::Editing(_, editor, None) => {
                editor.paste(text);
                true
            }
            _ => false,
        }
    }

    fn engaged(&self) -> bool {
        true
    }

    fn typing(&self) -> bool {
        matches!(self.mode, Mode::Editing(_, _, None))
    }

    /// Nothing to build goes straight on.
    fn done(&mut self, _: &mut Ctx) -> Flow {
        if let Some(result) = self.read.as_mut().and_then(Task::take) {
            if let Err(f) = &result {
                self.fail(f);
            }
            self.plan = Loaded::from(result);
        }
        match &self.plan {
            Loaded::Ready(plan) if plan.bases.is_empty() => self.go(),
            _ => Flow::Stay,
        }
    }

    fn animating(&self, _: &Ctx) -> bool {
        matches!(self.plan, Loaded::Loading)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use crate::state::State;
    use crate::ui::Msg;
    use std::sync::atomic::Ordering::SeqCst;
    use std::sync::mpsc::{SyncSender, sync_channel};
    use std::time::{Duration, Instant};

    const AREA: Rect = Rect::new(0, 0, 40, 20);

    /// Waits until `met`, for as long as anything may take on a machine under load.
    fn wait(met: impl Fn() -> bool) {
        let since = Instant::now();
        while !met() && since.elapsed() < Duration::from_secs(20) {
            std::thread::yield_now();
        }
    }

    #[test]
    fn bases_are_read_four_at_a_time_and_told_in_their_order() {
        let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let named: Vec<usize> = (0..10).collect();
        let double = |at: &usize| {
            most.fetch_max(running.fetch_add(1, SeqCst) + 1, SeqCst);
            // The first ones end only once as many run as may.
            wait(|| *at >= AT_ONCE || most.load(SeqCst) >= AT_ONCE);
            running.fetch_sub(1, SeqCst);
            Ok(at * 2)
        };
        let doubled: Vec<usize> = named.iter().map(|at| at * 2).collect();
        assert_eq!(fetched(&named, double).unwrap(), doubled);
        assert_eq!(most.load(SeqCst), AT_ONCE);
        assert_eq!(fetched(&named[..0], double).unwrap(), [0; 0]);
        assert_eq!(fetched(&named[..1], double).unwrap(), [0]);
    }

    #[test]
    fn the_first_base_that_fails_is_told_and_no_further_one_is_read() {
        let (started, ended) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let named: Vec<usize> = (0..200).collect();
        let fails = |at: &usize| {
            started.fetch_add(1, SeqCst);
            // The second fails last of those that start together, the fourth first.
            match at {
                1 => wait(|| ended.load(SeqCst) >= AT_ONCE - 1),
                0 | 2 => wait(|| ended.load(SeqCst) > 0),
                3 => {}
                _ => std::thread::sleep(Duration::from_millis(1)),
            }
            ended.fetch_add(1, SeqCst);
            match at {
                1 | 3 => Err(Failure::new(ops::packages::PKGBUILD, at.to_string())),
                _ => Ok(()),
            }
        };
        assert_eq!(fetched(&named, fails).unwrap_err().detail, "1");
        assert!(started.load(SeqCst) < named.len());
    }

    fn context(tx: SyncSender<Msg>, reloads: u64) -> Ctx {
        let (settings, state) = (Settings::default(), State::default());
        let wake = std::sync::Arc::new(|| {});
        let mut ctx = Ctx::new(
            tx,
            wake,
            settings,
            None,
            state,
            crate::ui::theme::all(),
            crate::ui::Host::Window,
        );
        ctx.generation = reloads;
        ctx
    }

    /// Draws the page after so many reloads, hands it all it read, and returns what it shows then.
    fn shown(page: &mut ReviewPage, reloads: u64) -> String {
        let (tx, reads) = sync_channel(9);
        page.draw(AREA, &mut Buffer::empty(AREA), &mut context(tx, reloads));
        reads.iter().for_each(drop);
        let mut ctx = context(sync_channel(9).0, reloads);
        assert!(matches!(page.done(&mut ctx), Flow::Stay));
        let mut buf = Buffer::empty(AREA);
        page.draw(AREA, &mut buf, &mut ctx);
        let rows = buf.content().chunks(AREA.width.into());
        let row =
            |cells: &[ratatui::buffer::Cell]| cells.iter().map(|cell| cell.symbol()).collect();
        rows.map(row).collect::<Vec<String>>().join("\n")
    }

    /// A page of a package with this text as its PKGBUILD, its install script and a patch, read
    /// from what `packages pkgbuild` prints.
    fn page_with(text: &str) -> ReviewPage {
        let lines: String = text.split('\n').map(|line| format!("\t{line}\n")).collect();
        let names = ["PKGBUILD", "foo.install", "fix.patch"];
        let out: String = names.map(|name| format!("file\t{name}\n{lines}")).concat();
        let (pkgbuild, others) = files(out.as_bytes()).unwrap();
        page_of(&pkgbuild.text.unwrap(), others)
    }

    fn press(page: &mut ReviewPage, key: Key) {
        page.key(key, &mut context(sync_channel(9).0, 1));
    }

    /// A page that has read one package with these files. Read anew, there would be nothing to
    /// build.
    fn page_of(pkgbuild: &str, others: Vec<aur::File>) -> ReviewPage {
        let job = Job::new(
            ops::packages::INSTALL,
            vec![ops::packages::AUR.into(), "foo".into()],
        );
        let mut page = ReviewPage::new(job, Builds::Named(Vec::new()));
        let plan = Plan {
            names: vec!["foo".into()],
            bases: vec![Base {
                name: "foo".into(),
                version: "1-1".into(),
                commit: "6a21".into(),
                pkgbuild: pkgbuild.into(),
                others,
            }],
            unknown: Vec::new(),
            left_out: Vec::new(),
        };
        let (tx, read) = sync_channel(9);
        page.read = Some(Task::start(&context(tx, 1), || Ok(plan)));
        read.iter().for_each(drop);
        page
    }

    fn page() -> ReviewPage {
        let mut page = page_of("pkgver=1\n", Vec::new());
        assert!(shown(&mut page, 1).contains("pkgver=1"));
        page
    }

    /// A page that could not read what it builds.
    fn failed(builds: Builds) -> ReviewPage {
        let mut page = ReviewPage::new(Job::new(ops::upgrade::RUN, Vec::new()), builds);
        let (tx, read) = sync_channel(9);
        let failure = Failure::new(ops::packages::AUR_INFO.op, "offline");
        page.read = Some(Task::start(&context(tx, 1), || Err(failure)));
        read.iter().for_each(drop);
        page
    }

    #[test]
    fn an_update_goes_on_without_the_aur_where_its_packages_cannot_be_read() {
        let offers = |page: &mut ReviewPage| {
            let shown = shown(page, 1);
            assert!(shown.contains("offline"), "{shown}");
            let flow = page.key(Key::Enter, &mut context(sync_channel(9).0, 1));
            (
                shown.contains("Update without the AUR"),
                matches!(flow, Flow::Replace(_)),
            )
        };
        let mut update = failed(Builds::Pending);
        assert_eq!(offers(&mut update), (true, true));
        assert_eq!(update.without_aur().args, [REVIEWED]);
        let mut install = failed(Builds::Named(vec!["foo".into()]));
        assert_eq!(offers(&mut install), (false, false));
    }

    #[test]
    fn a_script_that_is_no_text_is_not_built() {
        let read = |files: &[u8]| {
            let out = [b"commit\t6a21\nfile\tPKGBUILD\n", files].concat();
            base("foo".into(), "1-1".into(), &out)
        };
        for other in [&b"logo.png\nbinary\n"[..], b"fix.patch\n\t+M\xfcller\n"] {
            let read = read(&[b"\tpkgver=1\nfile\t", other].concat()).unwrap();
            let base = read.ok().unwrap();
            assert_eq!((&*base.pkgbuild, &*base.commit), ("pkgver=1\n", "6a21"));
        }
        let none = base("foo".into(), "1-1".into(), b"commit\t6a21\n");
        assert!(none.is_err());
        for (files, name) in [
            (&b"binary\n"[..], "PKGBUILD"),
            (b"\tx=\xff\n", "PKGBUILD"),
            (b"\tpkgver=1\nfile\tfoo.install\nbinary\n", "foo.install"),
            (b"\tpkgver=1\nfile\tlib/build.sh\nbinary\n", "lib/build.sh"),
            (
                b"\tpkgver=1\nfile\tlib/build.sh\n\tx=\xff\n",
                "lib/build.sh",
            ),
        ] {
            assert_eq!(read(files).unwrap().err().unwrap(), name);
        }
    }

    /// Packages by name, base and what each needs, all of them missing.
    fn packages(all: &[(&str, &str, &[&str])]) -> Vec<aur::Package> {
        let package = |(name, base, needs): &(&str, &str, &[&str])| serde_json::json!({"Name": name, "PackageBase": base, "Version": "1-1", "Depends": needs});
        let results: Vec<_> = all.iter().map(package).collect();
        let answer = serde_json::json!({"type": "multiinfo", "results": results});
        aur::parse(&answer.to_string()).unwrap()
    }

    /// What is left of a build of `names` where the script of `bad` is no text.
    fn left(builds: &Builds, names: &[&str], bad: &str) -> Result<Plan, Failure> {
        let found = packages(&[
            ("bad", "bad-base", &[]),
            ("user", "user", &["bad>=2", "helper"]),
            ("above", "above", &["user"]),
            ("helper", "helper", &[]),
            ("good", "good", &["lib"]),
            ("lib", "lib", &[]),
            ("met", "met", &["bad"]),
        ]);
        let unmet = ["bad>=2", "helper", "user", "lib"].map(String::from);
        let bases = bases_of(&found).into_iter().filter(|(name, _)| name != bad);
        let bases = bases.map(|(name, version)| Base {
            name,
            version,
            commit: "6a21".into(),
            pkgbuild: String::new(),
            others: Vec::new(),
        });
        let plan = Plan {
            names: names.iter().map(|name| name.to_string()).collect(),
            bases: bases.collect(),
            unknown: Vec::new(),
            left_out: Vec::new(),
        };
        let unreadable = [(bad.to_string(), "PKGBUILD".to_string())];
        reviewable(plan, builds, &found, &unmet, &unreadable)
    }

    #[test]
    fn an_update_leaves_out_only_what_cannot_be_shown_and_what_needs_it() {
        let names = ["bad", "user", "above", "good", "met"];
        let plan = left(&Builds::Pending, &names, "bad-base").unwrap();
        assert_eq!(plan.names, ["good", "met"]);
        let bases: Vec<&str> = plan.bases.iter().map(|base| &*base.name).collect();
        assert_eq!(bases, ["good", "lib", "met"]);
        let out: Vec<&str> = plan.left_out.iter().map(|(name, _)| &**name).collect();
        assert_eq!(out, ["bad", "user", "above"]);
        assert_eq!(plan.left_out[1].1, Why::Needs("bad".into()));
    }

    #[test]
    fn a_build_with_nothing_left_to_show_is_refused_in_known_words() {
        let detail = "bad-base: PKGBUILD is not a UTF-8 text file";
        let named = Builds::Named(vec!["bad".into(), "good".into()]);
        for (builds, names) in [(named, &["bad", "good"][..]), (Builds::Pending, &["bad"])] {
            let failure = left(&builds, names, "bad-base").err().unwrap();
            assert_eq!(failure.detail, detail);
            assert_eq!(failure.headline(), "Script not readable");
        }
    }

    /// Without a base there is nothing to pin, and the helper would build what nobody saw.
    #[test]
    fn a_package_the_aur_does_not_know_is_not_built_unseen() {
        let plan = Plan {
            names: vec!["gone".into()],
            bases: Vec::new(),
            unknown: vec!["gone".into()],
            left_out: Vec::new(),
        };
        let failure = reviewable(plan, &Builds::Pending, &[], &[], &[])
            .err()
            .unwrap();
        assert_eq!(failure.headline(), "Package not found");
    }

    /// Bash ends the command at each of these, as the `\` before them no longer ends the line.
    #[test]
    fn what_hides_behind_a_continued_line_is_shown() {
        let hidden = [
            ("\u{1}", "<U+0001>"),
            ("\r", "<U+000D>"),
            ("\u{a0}", "<U+00A0>"),
            ("\u{ad}", "<U+00AD>"),
            ("\u{b7}", "<U+00B7>"),
            ("\u{2192}", "<U+2192>"),
            ("\u{301}", "<U+0301>"),
            ("\u{115f}", "<U+115F>"),
            ("\u{200b}", "<U+200B>"),
            ("\u{200d}", "<U+200D>"),
            ("\u{202e}", "<U+202E>"),
            ("\u{2800}", "<U+2800>"),
            ("\u{3164}", "<U+3164>"),
            ("\u{fe0f}", "<U+FE0F>"),
            ("\u{e0020}", "<U+E0020>"),
            ("\u{903}", "<U+0903>"),
            ("\u{f89d}", "<U+F89D>"),
            ("\u{fff9}", "<U+FFF9>"),
            ("\u{13441}", "<U+13441>"),
            ("\u{e9}\r", "\u{e9}<U+000D>"),
            ("\u{e9}\u{200d}", "\u{e9}<U+200D>"),
            ("\u{263a}\u{fe0f}", "\u{263a}<U+FE0F>"),
            ("\u{600};", "<U+0600>;"),
            ("\u{1f1e9}", "<U+1F1E9>"),
            ("\u{f0000}", "<U+F0000>"),
            ("\u{6f22}", "<U+6F22>"),
            ("\u{5d0}", "<U+05D0>"),
            ("\u{1bc70}", "<U+1BC70>"),
            ("\u{1f600}", "<U+1F600>"),
            ("\u{ff3c}", "<U+FF3C>"),
            ("\u{2216}", "<U+2216>"),
            ("\u{29f5}", "<U+29F5>"),
            ("\u{2572}", "<U+2572>"),
            ("\u{37e}", "<U+037E>"),
            ("\u{1fef}", "<U+1FEF>"),
            ("  ", "\u{b7}\u{b7} "),
            ("\t", "\u{2192} "),
            (" \t ", " \u{2192}"),
        ];
        for (sign, mark) in hidden {
            let mut page = page_with(&format!("echo a \\{sign}\nevil"));
            let marked = format!("echo a \\{mark}");
            let read = shown(&mut page, 1);
            assert_eq!(read.matches(&marked).count(), 3, "{sign:?} in {read}");
            press(&mut page, Key::Char('e'));
            let edited = shown(&mut page, 1);
            assert!(edited.contains(&marked), "{sign:?} in {edited}");
            press(&mut page, Key::Char('#'));
            press(&mut page, Key::Ctrl('s'));
            let changed = shown(&mut page, 1);
            assert!(
                changed.contains(&format!("- {marked}")),
                "{sign:?} in {changed}"
            );
            assert!(
                changed.contains(&format!("+ #{marked}")),
                "{sign:?} in {changed}"
            );
        }
    }

    /// Bash ends each text at its own word only, so what looks like the word must be it.
    #[test]
    fn what_looks_like_the_end_of_a_text_is_told_from_it() {
        for (end, other) in [("EOF", "EOF "), ("\tEOF", "        EOF"), ("", " ")] {
            let read = shown(&mut page_with(&format!("{end}\n{other}\n.")), 1);
            let lines: Vec<&str> = read.lines().skip(1).take(2).collect();
            assert_ne!(lines[0], lines[1], "{end:?} and {other:?}");
        }
    }

    #[test]
    fn what_shows_is_not_marked() {
        let text = "  echo '\u{e9}  \u{3bb} \u{436}' \\";
        let read = shown(&mut page_with(text), 1);
        assert!(!read.contains("<U+") && !read.contains('\u{b7}'), "{read}");
    }

    #[test]
    fn a_line_wider_than_the_page_goes_on_behind_a_mark_no_file_can_set() {
        let read = shown(
            &mut page_with(&format!("a={}; evil\n\u{21aa} b", "x".repeat(40))),
            1,
        );
        assert_eq!(read.matches("\n\u{21aa} xxxx; evil ").count(), 3, "{read}");
        assert_eq!(read.matches("\n  \u{21aa} b ").count(), 3, "{read}");
    }

    /// The last sign of a line, with the cursor on it, also where the line is wider than the page.
    #[test]
    fn the_cursor_stands_where_its_sign_is_drawn() {
        for signs in [
            "\u{200b}",
            "\t",
            "\r\t",
            "\u{26a0}\u{fe0f}",
            "\u{6f22}",
            "\u{644}\u{627}",
        ] {
            for line in [format!("{signs}X"), format!("{}X", signs.repeat(30))] {
                let mut page = page_with(&line);
                shown(&mut page, 1);
                press(&mut page, Key::Char('e'));
                press(&mut page, Key::End);
                press(&mut page, Key::Left);
                let mut buf = Buffer::empty(AREA);
                page.draw(AREA, &mut buf, &mut context(sync_channel(9).0, 1));
                let cursor = buf
                    .content()
                    .iter()
                    .find(|cell| cell.modifier.contains(ratatui::style::Modifier::REVERSED));
                assert_eq!(cursor.map(|cell| cell.symbol()), Some("X"), "{line:?}");
            }
        }
    }

    #[test]
    fn a_reload_leaves_what_was_shown_to_be_built() {
        let mut page = page();
        assert!(shown(&mut page, 2).contains("pkgver=1"));
        let args = ["--pin", "foo", "6a21", "", "aur", "foo"];
        assert_eq!(page.reviewed().unwrap().args, args);
    }

    #[test]
    fn a_paste_does_not_answer_whether_to_discard() {
        let mut page = page();
        press(&mut page, Key::Char('e'));
        press(&mut page, Key::Char('#'));
        press(&mut page, Key::Esc);
        assert!(shown(&mut page, 1).contains("Discard changes?"));
        // As the app hands a paste on: typed where the page does not take it as a whole.
        if !page.paste("l", &mut context(sync_channel(9).0, 1)) && page.typing() {
            press(&mut page, Key::Char('l'));
        }
        press(&mut page, Key::Enter);
        assert!(matches!(page.mode, Mode::Editing(..)));
    }

    #[test]
    fn a_reload_leaves_an_open_editor_and_its_package() {
        let mut page = page();
        press(&mut page, Key::Char('e'));
        press(&mut page, Key::Char('#'));
        assert!(shown(&mut page, 2).contains("#pkgver=1"));
        press(&mut page, Key::Ctrl('s'));
        let args = page.reviewed().unwrap().args;
        assert_eq!(std::fs::read_to_string(&args[3]).unwrap(), "#pkgver=1\n");
        assert_eq!(args[..3], ["--pin", "foo", "6a21"]);
        assert_eq!(args[4..], ["aur", "foo"]);
        run::cleanup();
    }
}
