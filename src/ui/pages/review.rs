//! The files an AUR build runs, in full and in colour, and yes or no to building them.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::run::{Builds, Job, ask};
use crate::data::{aur, updates};
use crate::i18n::{t, tf};
use crate::script::{Failure, op, query};
use crate::ui::detail::{Block, Detail, loaded};
use crate::ui::draw::{cut, put};
use crate::ui::editor::Editor;
use crate::ui::fetch::Fetch;
use crate::ui::list::{List, NoYes, Picked, Row};
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Nav, Page, Tone, highlight};

/// What a build takes: the packages asked for, every base it builds, and the dependencies
/// neither a repository nor the AUR has.
pub struct Plan {
    names: Vec<String>,
    bases: Vec<Base>,
    unknown: Vec<String>,
}

struct Base {
    name: String,
    version: String,
    commit: String,
    pkgbuild: String,
    /// The rest of the package, such as install scripts and patches.
    others: Vec<aur::File>,
}

/// The files beside a PKGBUILD, each under its name.
pub fn others(files: &[aur::File]) -> Vec<Block> {
    let mut body = Vec::new();
    for file in files {
        body.extend([Block::Blank, Block::Heading(file.name.clone())]);
        body.push(match &file.text {
            Some(text) if file.name.ends_with(".install") || file.name.ends_with(".sh") => {
                Block::Styled(highlight::bash(text))
            }
            Some(text) => Block::Code(
                text.lines()
                    .map(|l| (l.to_string(), Tone::Normal))
                    .collect(),
            ),
            None => Block::Text(t("Not a text file.").into(), Tone::Muted),
        });
    }
    body
}

fn plan(builds: &Builds) -> Result<Plan, Failure> {
    let names: Vec<String> = match builds {
        Builds::Named(names) => names.clone(),
        Builds::Pending => updates::parse(&query(op::UPGRADE_AUR, &[])?)
            .updates
            .into_iter()
            .map(|u| u.name)
            .collect(),
    };
    let info = |names: &[&str]| {
        aur::parse(&query(op::PACKAGES_AUR_INFO, names)?)
            .map_err(|e| Failure::new(op::PACKAGES_AUR_INFO, e))
    };
    let (found, unknown) = resolve(&names, info, |needs| query(op::PACKAGES_UNMET, needs))?;
    let mut bases = Vec::new();
    for (name, version) in bases_of(&found) {
        let out = query(op::PACKAGES_PKGBUILD, &[&name])?;
        let mut others = aur::files(&out);
        bases.push(Base {
            commit: aur::commit(&out).to_string(),
            pkgbuild: others.remove(0).text.unwrap_or_default(),
            name,
            version,
            others,
        });
    }
    Ok(Plan {
        names,
        bases,
        unknown,
    })
}

/// The packages asked for, then what only the AUR has of their dependencies, until none is left,
/// and the names the AUR does not know. Every name is asked once, so it ends.
fn resolve(
    names: &[String],
    mut info: impl FnMut(&[&str]) -> Result<Vec<aur::Package>, Failure>,
    mut unmet: impl FnMut(&[&str]) -> Result<String, Failure>,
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
            for name in unmet(&needs)?.lines().map(aur::bare) {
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
    pending: bool,
    fetch: Fetch<Plan>,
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
        let pending = matches!(builds, Builds::Pending);
        ReviewPage {
            job,
            pending,
            fetch: Fetch::new(move || plan(&builds)),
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
    fn reviewed(&self) -> Job {
        let mut job = self.job.clone();
        let Loaded::Ready(plan) = &self.fetch.value else {
            return job;
        };
        if self.pending {
            job.args = [vec!["--reviewed".to_string()], plan.names.clone()].concat();
        }
        let mut args = Vec::new();
        for (at, base) in plan.bases.iter().enumerate() {
            let text = self.edit(at).cloned().unwrap_or_default();
            args.extend([
                "--pin".to_string(),
                base.name.clone(),
                base.commit.clone(),
                text,
            ]);
        }
        job.args = [args, job.args].concat();
        job
    }

    fn open(&self, at: usize, plan: &Plan) -> Mode {
        let text = self.edit(at).unwrap_or(&plan.bases[at].pkgbuild);
        Mode::Editing(at, Editor::new(text).coloured(highlight::line), None)
    }

    fn body(&self, plan: &Plan, ctx: &Ctx) -> Vec<Block> {
        let mut body = Vec::new();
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
                    body.push(Block::Styled(highlight::changed(text, edited)));
                }
                None => {
                    body.push(Block::Heading(format!("{name} {version}")));
                    body.push(Block::Styled(highlight::bash(text)));
                }
            }
            body.extend(others(&base.others));
            body.push(Block::Blank);
        }
        body
    }

    fn draw_reading(&mut self, plan: &Plan, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        let names: [(&str, &dyn std::fmt::Display); 1] = [("names", &plan.names.join(", "))];
        let question = match self.job.op == op::UPGRADE_RUN {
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
        self.fetch.ensure(ctx);
        if loaded(&self.fetch.value, area, buf, ctx).is_none() {
            return;
        }
        let Loaded::Ready(plan) = std::mem::replace(&mut self.fetch.value, Loaded::Loading) else {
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
                    answer.ask(area, buf, t("Discard changes?"), follows, ctx);
                }
            }
        }
        self.fetch.value = Loaded::Ready(plan);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        if !matches!(self.fetch.value, Loaded::Ready(_)) {
            return vec![("esc", Does::Back)];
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
        let Loaded::Ready(plan) = &self.fetch.value else {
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
                    Picked::Open(true) => return Flow::Replace(ask(self.reviewed(), ctx)),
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

    fn typing(&self) -> bool {
        matches!(self.mode, Mode::Editing(..))
    }

    /// Nothing to build goes straight on.
    fn done(&mut self, ctx: &mut Ctx) -> Flow {
        self.fetch.receive();
        match &self.fetch.value {
            Loaded::Ready(plan) if plan.bases.is_empty() => {
                Flow::Replace(ask(self.reviewed(), ctx))
            }
            _ => Flow::Stay,
        }
    }

    fn animating(&self, _: &Ctx) -> bool {
        matches!(self.fetch.value, Loaded::Loading)
    }
}
