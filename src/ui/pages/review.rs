//! The PKGBUILDs an AUR build runs, in full and in colour, and yes or no to building them.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::run::{Builds, Job, ask};
use crate::data::{aur, updates};
use crate::i18n::{t, tf};
use crate::script::{Failure, op, query};
use crate::ui::detail::{Block, Detail, loaded};
use crate::ui::draw::{card, cut, put};
use crate::ui::editor::Editor;
use crate::ui::fetch::Fetch;
use crate::ui::list::{List, NoYes, Picked, Row};
use crate::ui::{Ctx, Does, Flow, Key, Loaded, Nav, Page, Tone, highlight};

/// What a build takes: the packages asked for, every base it builds with its version and
/// PKGBUILD, and the dependencies neither a repository nor the AUR has.
pub struct Plan {
    names: Vec<String>,
    bases: Vec<(String, String, String)>,
    unknown: Vec<String>,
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
    for (base, version) in bases_of(&found) {
        let text = query(op::PACKAGES_PKGBUILD, &[&base])?;
        bases.push((base, version, text));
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
    /// where none was shown, and an edited PKGBUILD goes in as the person left it, a dependency
    /// before what needs it.
    fn reviewed(&self) -> Job {
        let mut job = self.job.clone();
        let Loaded::Ready(plan) = &self.fetch.value else {
            return job;
        };
        if self.pending {
            job.args = [vec!["--reviewed".to_string()], plan.names.clone()].concat();
        }
        let mut args = Vec::new();
        for (at, (base, ..)) in plan.bases.iter().enumerate().rev() {
            if let Some(text) = self.edit(at) {
                args.extend(["--pkgbuild".to_string(), base.clone(), text.clone()]);
            }
        }
        job.args = [args, job.args].concat();
        job
    }

    fn open(&self, at: usize, plan: &Plan) -> Mode {
        let text = self.edit(at).unwrap_or(&plan.bases[at].2);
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
        for (at, (base, version, text)) in plan.bases.iter().enumerate() {
            match self.edit(at) {
                Some(edited) => {
                    let sep = ctx.style.glyphs.separator;
                    body.push(Block::Heading(format!(
                        "{base} {version} {sep} {}",
                        t("edited")
                    )));
                    body.push(Block::Styled(highlight::changed(text, edited)));
                }
                None => {
                    body.push(Block::Heading(format!("{base} {version}")));
                    body.push(Block::Styled(highlight::bash(text)));
                }
            }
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

/// The question whether to leave the changes, in a card over the editor.
fn draw_discard(answer: NoYes, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
    let s = ctx.style;
    let inner = card(area, buf, 8, ctx);
    let line = |text| cut(text, inner.width as usize, s.glyphs.ellipsis);
    let bold = s.bold(Tone::Normal);
    put(
        buf,
        inner.x,
        inner.y + 1,
        &line(t("Discard changes?")),
        inner.width,
        bold,
    );
    let stays = line(t("The changes are lost."));
    put(
        buf,
        inner.x,
        inner.y + 2,
        &stays,
        inner.width,
        s.tone(Tone::Muted),
    );
    answer.draw(buf, inner.x, inner.y + 4, ctx);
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
                let (base, version, _) = &plan.bases[*at];
                let head = format!("{base} {version} PKGBUILD");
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
                    draw_discard(*answer, area, buf, ctx);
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
            Mode::Editing(_, _, Some(_)) => {
                vec![
                    ("←→", Does::Choose),
                    ("⏎", Does::Answer),
                    ("esc", Does::Close),
                ]
            }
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
                    let rows = rows
                        .map(|(at, (base, version, _))| Row::new(at, format!("{base} {version}")));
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
                    let edited = (text != plan.bases[at].2).then_some(text);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn package(name: &str, base: &str, needs: &str) -> aur::Package {
        let json = format!(
            r#"{{"type":"multiinfo","results":[{{"Name":"{name}","PackageBase":"{base}","Version":"1-1","Depends":[{needs}]}}]}}"#
        );
        aur::parse(&json).unwrap().remove(0)
    }

    /// a needs b from the AUR and c from a repository, b needs a again and d, which nobody has.
    #[test]
    fn the_dependencies_only_the_aur_has_are_built_too() {
        let mut asked = Vec::new();
        let info = |names: &[&str]| {
            asked.push(names.join(" "));
            Ok(names
                .iter()
                .filter_map(|n| match *n {
                    "a" => Some(package("a", "a", r#""b>=2","c""#)),
                    "b" => Some(package("b", "b", r#""a","d""#)),
                    _ => None,
                })
                .collect())
        };
        let unmet = |needs: &[&str]| {
            Ok(needs
                .iter()
                .filter(|n| **n != "c")
                .map(|n| format!("{n}\n"))
                .collect())
        };
        let (found, unknown) = resolve(&["a".into()], info, unmet).unwrap();
        let names: Vec<&str> = found.iter().map(|p| p.name.as_str()).collect();
        assert_eq!((names, unknown), (vec!["a", "b"], vec!["d".to_string()]));
        assert_eq!(asked, ["a", "b", "d"]);
    }

    #[test]
    fn split_packages_show_their_pkgbuild_once() {
        let found = [
            package("a", "a", ""),
            package("a-doc", "a", ""),
            package("b", "b", ""),
        ];
        let bases: Vec<String> = bases_of(&found).into_iter().map(|(b, _)| b).collect();
        assert_eq!(bases, ["a", "b"]);
    }

    /// ctrl+c, as closing the window sends it, asks before an edit is lost, as esc does, and
    /// quits when it comes again.
    #[test]
    fn quitting_asks_before_an_edit_is_lost() {
        use crate::ui::app::tests::{app, open, press, screen};
        let (mut app, mut term) = app();
        open(&mut app, Box::new(reviewing(false)));
        screen(&mut app, &mut term);
        press(&mut app, &[Key::Char('e'), Key::Char('x'), Key::Ctrl('c')]);
        assert!(screen(&mut app, &mut term).contains("Discard changes?"));
        assert!(!app.done());
        press(&mut app, &[Key::Ctrl('c')]);
        assert!(app.done(), "asked once");
    }

    fn reviewing(pending: bool) -> ReviewPage {
        let (job, builds) = if pending {
            (Job::new(op::UPGRADE_RUN, Vec::new()), Builds::Pending)
        } else {
            (
                Job::new(op::PACKAGES_REMOVE, Vec::new()),
                Builds::Named(Vec::new()),
            )
        };
        // Drawn, a named build of nothing asks nothing. An update is not drawn.
        let mut page = ReviewPage::new(job, builds);
        page.fetch.value = Loaded::Ready(Plan {
            names: vec!["foo".into()],
            bases: vec![(
                "foo".into(),
                "2-1".into(),
                "pkgname=foo\nbuild() {\n  make\n}\n".into(),
            )],
            unknown: Vec::new(),
        });
        page
    }

    /// The PKGBUILD in full under its name and version, the question under it, its answers opening
    /// on no.
    #[test]
    fn the_pkgbuild_shows_in_full_with_the_question_at_the_foot() {
        use crate::ui::app::tests::{app, open, press, screen};
        let (mut app, mut term) = app();
        open(&mut app, Box::new(reviewing(false)));
        let shown = screen(&mut app, &mut term);
        let lines: Vec<&str> = shown.lines().map(str::trim_end).collect();
        let at = |text: &str| lines.iter().position(|l| l.contains(text));
        let (head, first, last) = (at("foo 2-1"), at("pkgname=foo"), at("  make"));
        assert!(head < first && first < last && last.is_some(), "{shown}");
        let question = at("Install foo?").expect(&shown);
        assert!(question > last.unwrap(), "{shown}");
        let answers = at("Yes").expect(&shown);
        assert_eq!(answers, question + 2, "a line between: {shown}");

        let rule = lines.iter().rposition(|l| l.trim_start().starts_with('─'));
        assert_eq!(rule, Some(question - 1), "{shown}");
        let row = lines[answers];
        assert!(row.find("No") < row.find("Yes"), "{shown}");
        assert_eq!(crate::ui::app::tests::filled(&term), "No", "{shown}");
        press(&mut app, &[Key::Enter]);
        let shown = screen(&mut app, &mut term);
        assert!(
            !shown.contains("Removing"),
            "opens on no, which leaves: {shown}"
        );
    }

    /// An update builds what was shown, a named build keeps its arguments.
    #[test]
    fn an_update_builds_the_packages_reviewed() {
        assert_eq!(reviewing(true).reviewed().args, ["--reviewed", "foo"]);
        assert!(reviewing(false).reviewed().args.is_empty());
    }

    /// Nothing pending when the review asked goes on as reviewed, so the run builds nothing
    /// that came since.
    #[test]
    fn an_update_with_nothing_to_review_still_builds_only_what_was_reviewed() {
        let mut page = reviewing(true);
        page.fetch.value = Loaded::Ready(Plan {
            names: Vec::new(),
            bases: Vec::new(),
            unknown: Vec::new(),
        });
        assert_eq!(page.reviewed().args, ["--reviewed"]);
    }

    /// e opens the PKGBUILD in the editor, ctrl+s takes the edit, which the page marks and the
    /// job gets. A change left with esc goes after the question.
    #[test]
    fn an_edited_pkgbuild_is_marked_and_built_as_edited() {
        use crate::ui::app::tests::{app, open, press, screen};
        let (mut app, mut term) = app();
        open(&mut app, Box::new(reviewing(false)));
        let _ = screen(&mut app, &mut term);
        press(&mut app, &[Key::Char('e'), Key::End, Key::Char('x')]);
        let shown = screen(&mut app, &mut term);
        assert!(
            shown.contains("pkgname=foox") && shown.contains("ctrl+s"),
            "{shown}"
        );
        press(&mut app, &[Key::Esc]);
        assert!(screen(&mut app, &mut term).contains("Discard changes?"));
        press(&mut app, &[Key::Esc, Key::Ctrl('s')]);
        let shown = screen(&mut app, &mut term);
        assert!(shown.contains("foo 2-1 · edited"), "{shown}");
        let marked = |l: &str| shown.lines().any(|line| line.trim() == l);
        assert!(
            marked("+ pkgname=foox") && marked("- pkgname=foo"),
            "{shown}"
        );
        let mut page = reviewing(false);
        page.edited = vec![Some("pkgname=bar\n".into())];
        assert_eq!(page.reviewed().args, ["--pkgbuild", "foo", "pkgname=bar\n"]);
        press(&mut app, &[Key::Char('e'), Key::Char('y'), Key::Esc]);
        press(&mut app, &[Key::Right, Key::Enter]);
        let shown = screen(&mut app, &mut term);
        assert!(
            shown.contains("+ pkgname=foox"),
            "the edit before stays: {shown}"
        );
    }
}
