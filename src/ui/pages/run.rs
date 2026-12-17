//! A script run: asked first where it says so, the password once, then shown as it works.

use std::cell::Cell as Flag;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style as Cell};

use crate::data::{
    cleanup::Part,
    screening::{self, Report},
};
use crate::i18n::{t, tf, tn};
use crate::script::{self, Failure, Op, Phase, Prompt, Run, op};
use crate::ui::detail::{Act, Block, Detail, done, failure, show};
use crate::ui::draw::{CARD, card, center, cut, cut_front, put, scrollbar, waiting, width, wrap};
use crate::ui::fetch::Task;
use crate::ui::icon;
use crate::ui::input::Input;
use crate::ui::list::Lead;
use crate::ui::list::{List, NoYes, Picked, Row};
use crate::ui::target::Target;
use crate::ui::{Ctx, Does, Flow, Key, Nav, Page, Tone};

/// The pause before a result takes keys: what was typed while waiting must not dismiss it.
const SETTLE: Duration = Duration::from_millis(618);
/// Lines a notch of the wheel moves the terminal's history, as terminals scroll.
const NOTCH: isize = 3;
/// How long a stop may take before it is repeated as an interrupt, and then as a hang-up.
const INSIST: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(10)];

#[derive(Clone)]
enum AurPlan {
    Screened(BTreeMap<String, Report>),
    Guarded(Vec<(String, String)>),
}

impl AurPlan {
    fn prepare(&self) -> Result<Vec<String>, Failure> {
        match self {
            Self::Screened(reports) => screening::verify(reports),
            Self::Guarded(candidates) => screening::guard::bulk(candidates),
        }
    }
}

#[derive(Clone)]
pub struct Job {
    pub op: Op,
    pub args: Vec<String>,
    /// The version and findings the user saw for each selected AUR update.
    aur_plan: Option<AurPlan>,
    /// Asked before the run, replacing the yaml's confirm: question, then the irreversible effect.
    pub confirm: Option<String>,
    /// The action as the person chose it, which the header names.
    name: Option<String>,
    /// The AUR packages it builds, whose PKGBUILDs are shown first.
    pub builds: Option<Builds>,
}

#[derive(Clone)]
pub enum Builds {
    Named(Vec<String>),
    /// The AUR updates pending when it starts, given to the job as its arguments.
    Pending,
}

impl Job {
    pub fn new(op: Op, args: Vec<String>) -> Job {
        Job {
            op,
            args,
            aur_plan: None,
            confirm: None,
            name: None,
            builds: None,
        }
    }

    pub fn screened(reports: BTreeMap<String, Report>) -> Job {
        Job {
            aur_plan: Some(AurPlan::Screened(reports)),
            ..Job::new(op::UPGRADE_RUN, vec![])
        }
    }

    pub fn guarded(candidates: Vec<(String, String)>) -> Job {
        Job {
            aur_plan: Some(AurPlan::Guarded(candidates)),
            ..Job::new(op::UPGRADE_RUN, vec![])
        }
    }

    pub fn builds(mut self, builds: Builds) -> Job {
        self.builds = Some(builds);
        self
    }

    pub fn confirm(mut self, text: String) -> Job {
        self.confirm = Some(text);
        self
    }

    pub fn named(mut self, name: &str) -> Job {
        self.name = Some(name.to_string());
        self
    }

    pub fn title(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| self.op.title().to_string())
    }
}

/// The first page of a job: the PKGBUILDs, the question, the password, or the run itself.
pub fn start(mut job: Job, ctx: &mut Ctx) -> Box<dyn Page> {
    if job.name.is_none() {
        job.name = ctx.action.clone();
    }
    match job.builds.take() {
        Some(builds) if ctx.settings.aur_review.unwrap_or(true) => {
            Box::new(super::review::ReviewPage::new(job, builds))
        }
        _ => ask(job, ctx),
    }
}

/// The question, the password, or the run itself.
pub fn ask(job: Job, ctx: &Ctx) -> Box<dyn Page> {
    let text = job
        .confirm
        .clone()
        .or_else(|| job.op.meta().confirm.as_ref().map(|c| t(c).to_string()));
    match text {
        Some(text) => Box::new(ConfirmPage::new(job, text)),
        None => authorize(job, ctx),
    }
}

fn authorize(job: Job, ctx: &Ctx) -> Box<dyn Page> {
    if job.op.meta().sudo && !ctx.authorized {
        Box::new(PasswordPage::new(job))
    } else {
        Box::new(RunPage::new(job))
    }
}

/// Yes or no before something that cannot be undone. The cursor starts on no.
pub struct ConfirmPage {
    job: Job,
    detail: Detail,
    answer: NoYes,
}

impl ConfirmPage {
    fn new(job: Job, text: String) -> ConfirmPage {
        let mut lines = text.lines();
        let question = lines.next().unwrap_or_default().to_string();
        let mut detail = Detail::default();
        detail.set(
            vec![
                Block::Heading(question),
                Block::Text(lines.collect::<Vec<_>>().join(" "), Tone::Normal),
            ],
            Vec::new(),
        );
        ConfirmPage {
            job,
            detail,
            answer: NoYes::default(),
        }
    }
}

impl Page for ConfirmPage {
    fn title(&self) -> String {
        self.job.title()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        // The answers right under the question, not at the foot of the page.
        let text = self
            .detail
            .height(area.width, ctx)
            .min(area.height.saturating_sub(3));
        self.detail
            .draw(Rect::new(area.x, area.y, area.width, text), buf, ctx);
        self.answer.draw(buf, area.x, area.y + text + 1, ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        vec![
            ("←→", Does::Choose),
            ("⏎", Does::Answer),
            ("esc", Does::Back),
        ]
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        match self.answer.key(key) {
            Picked::Open(true) => Flow::Replace(authorize(self.job.clone(), ctx)),
            Picked::Open(false) => Flow::Pop,
            Picked::Used => Flow::Stay,
            Picked::Ignored => Flow::Ignored,
        }
    }
}

/// Why the typed password was not taken.
fn note(empty: bool, rejected: bool) -> Option<&'static str> {
    if empty {
        Some(t("Password required."))
    } else if rejected {
        Some(t("Wrong password."))
    } else {
        None
    }
}

/// The password in a card, the same before a run and within one. Without a box it is checked.
fn password_card(
    area: Rect,
    buf: &mut Buffer,
    input: Option<&Input>,
    note: Option<&str>,
    ctx: &Ctx,
) {
    let s = ctx.style;
    let (heading, text) = (Prompt::Password.friendly(), t("Enter the sudo password."));
    let indent = if s.glyphs.icons { 3 } else { 0 };
    let w = area.width.min(CARD);
    let room = w.saturating_sub(6 + indent) as usize;
    let lines: Vec<(String, Cell)> = wrap(&heading, room)
        .into_iter()
        .map(|l| (l, s.bold(Tone::Normal)))
        .chain(
            wrap(text, room)
                .into_iter()
                .map(|l| (l, s.tone(Tone::Muted))),
        )
        .collect();
    let inner = card(area, buf, lines.len() as u16 + 6, ctx);
    let (x, end) = (inner.x + indent, inner.bottom());
    let room = inner.width.saturating_sub(indent);
    if indent > 0 {
        put(
            buf,
            inner.x,
            inner.y + 1,
            icon::LOCK,
            1,
            s.tone(Tone::Accent),
        );
    }
    let mut y = inner.y + 1;
    for (line, style) in &lines {
        if y < end {
            put(buf, x, y, line, room, *style);
        }
        y += 1;
    }
    y += 1;
    if y >= end {
        return;
    }
    match input {
        Some(input) => input.draw(buf, x, y, room, ctx),
        None => {
            let after = put(buf, x, y, s.spinner(), 2, s.tone(Tone::Accent));
            put(
                buf,
                after + 1,
                y,
                t("Checking"),
                room.saturating_sub(3),
                s.tone(Tone::Muted),
            );
        }
    }
    if let Some(note) = note.filter(|_| y + 1 < end) {
        let note = cut(note, room as usize, s.glyphs.ellipsis);
        put(buf, x, y + 1, &note, room, s.tone(Tone::Error));
    }
}

/// The password, proven by sudo before the run that needs it, once per session. sudo starts only
/// with one to give: a prompt left unanswered counts towards the lock of pam_faillock.
pub struct PasswordPage {
    job: Job,
    input: Input,
    /// Asks sudo without a prompt whether it goes without the password.
    probe: Option<Run>,
    /// sudo needs the password, so it is asked.
    needed: bool,
    auth: Option<Run>,
    failed: Option<Failure>,
    /// ⏎ came with nothing typed.
    empty: bool,
    /// sudo refused the password typed last.
    rejected: bool,
    /// Since when sudo checks the password, and how many letters it had.
    checking: Option<(Instant, usize)>,
}

impl PasswordPage {
    fn new(job: Job) -> PasswordPage {
        PasswordPage {
            job,
            input: Input::masked(t("Password")),
            probe: None,
            needed: false,
            auth: None,
            failed: None,
            empty: false,
            rejected: false,
            checking: None,
        }
    }

    /// Whether the input is shown: before sudo runs, or while it asks again after a wrong one.
    fn asking(&self) -> bool {
        self.needed
            && self
                .auth
                .as_ref()
                .is_none_or(|r| r.prompt == Some(Prompt::Password))
    }

    fn authorized(&self, ctx: &mut Ctx) -> Flow {
        ctx.authorized = true;
        Flow::Replace(Box::new(RunPage::new(self.job.clone())))
    }
}

impl Page for PasswordPage {
    fn title(&self) -> String {
        self.job.title()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        if !self.needed && self.probe.is_none() && self.failed.is_none() {
            match Run::start(op::SYSTEM_VALIDATE, &[], (24, 80), ctx.run_sink()) {
                Ok(run) => self.probe = Some(run),
                Err(f) => self.failed = Some(f),
            }
        }
        if let Some(f) = &self.failed {
            show(failure(f), area, buf, ctx);
            return;
        }
        if !self.needed {
            if ctx.page_waited() {
                password_card(area, buf, None, None, ctx);
            }
            return;
        }
        let rejected = self.rejected;
        let mut typed = Input::masked(t("Password"));
        let input = match self.checking {
            _ if self.asking() => Some(&self.input),
            Some((since, letters)) if !ctx.waited(since) => {
                typed.text = "x".repeat(letters);
                Some(&typed)
            }
            _ => None,
        };
        password_card(area, buf, input, note(self.empty, rejected), ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        vec![("⏎", Does::Answer), ("esc", Does::Back)]
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        if self.failed.is_some() {
            return match key.nav(false) {
                Some(Nav::Open) => {
                    self.failed = None;
                    Flow::Stay
                }
                _ => Flow::Ignored,
            };
        }
        match key {
            Key::Enter if !self.asking() => Flow::Stay,
            Key::Enter if self.input.text.is_empty() => {
                self.empty = true;
                Flow::Stay
            }
            Key::Enter => {
                let password = self.input.take();
                self.checking = Some((Instant::now(), password.chars().count()));
                self.rejected = false;
                // Held for the run, which hands it to sudo through a pipe.
                script::sudo::set(password);
                match Run::start(op::SYSTEM_VALIDATE, &[], (24, 80), ctx.run_sink()) {
                    Ok(run) => self.auth = Some(run),
                    Err(f) => {
                        script::sudo::forget();
                        self.failed = Some(f);
                    }
                }
                Flow::Stay
            }
            Key::Esc | Key::Ctrl('c') => {
                for run in self.probe.iter().chain(&self.auth) {
                    run.interrupt();
                }
                // Not proven, so no later run hands it to sudo.
                script::sudo::forget();
                if key == Key::Esc {
                    Flow::Pop
                } else {
                    Flow::Quit
                }
            }
            k => {
                if self.input.key(k) {
                    self.empty = false;
                }
                Flow::Stay
            }
        }
    }

    fn run(&mut self, event: script::Event, _ctx: &mut Ctx) -> Flow {
        if let Some(run) = self.auth.as_mut().or(self.probe.as_mut()) {
            run.on_event(event);
        }
        Flow::Stay
    }

    fn tick(&mut self, ctx: &mut Ctx) -> Flow {
        if let Some(probe) = &self.probe {
            match probe.result() {
                Some(Ok(())) => return self.authorized(ctx),
                Some(Err(f)) => {
                    self.probe = None;
                    if f.code == Some(10) {
                        self.needed = true;
                    } else {
                        self.failed = Some(f);
                    }
                }
                None => {}
            }
            return Flow::Stay;
        }
        let Some(run) = self.auth.as_mut() else {
            return Flow::Stay;
        };
        let refused = run.rejected;
        match run.result() {
            Some(Ok(())) => self.authorized(ctx),
            // sudo refused it, which lib.sh tells as `refused`: the person types it anew.
            Some(Err(f)) if f.code == Some(10) && refused => {
                script::sudo::forget();
                self.auth = None;
                // sudo also refuses a user it turns away, after taking the password: its words
                // name that cause, the code of the check does not.
                let said = Failure::classify(f.op, None, None, f.tail.clone());
                match said.known {
                    Some(_) => {
                        self.failed = Some(Failure {
                            known: said.known,
                            page: said.page,
                            ..f
                        })
                    }
                    None => self.rejected = true,
                }
                Flow::Stay
            }
            // sudo took it and asks the next command again, as where it keeps no time stamp.
            Some(Err(f)) if f.code == Some(10) => self.authorized(ctx),
            Some(Err(f)) => {
                script::sudo::forget();
                self.auth = None;
                self.failed = Some(f);
                Flow::Stay
            }
            None => Flow::Stay,
        }
    }

    fn typing(&self) -> bool {
        true
    }

    fn animating(&self, _: &Ctx) -> bool {
        true
    }
}

/// Rows the box with the running program takes above the terminal: its borders, its line and a
/// blank row.
const BOXED: u16 = 4;

/// The details: the box with the running program, and under it the terminal, which keeps its
/// size from program to program. The box takes half the area at most, and none where it would
/// name only the last of the programs the terminal names itself.
fn split(area: Rect, unboxed: bool) -> (Option<Rect>, Rect) {
    if unboxed || area.height < 2 * BOXED || area.width < 5 {
        return (None, area);
    }
    (
        Some(Rect::new(area.x, area.y, area.width, BOXED - 1)),
        Rect::new(area.x, area.y + BOXED, area.width, area.height - BOXED),
    )
}

/// Repeats a stop that did not take, each time `INSIST` allows.
fn insist(run: &Run, stopping: &mut Option<(Instant, usize)>) {
    if let Some((since, sent)) = stopping
        && let Some(after) = INSIST.get(*sent)
        && since.elapsed() >= *after
    {
        run.insist(*sent == 1);
        *sent += 1;
    }
}

/// The outcome in a word. The header already names the job, only a recognised cause adds to it.
/// A run that ended by the person: stopped, or canceled by a no, where the script declares
/// nothing of its own for that end.
fn halted(stopped: bool, declined: bool, failure: &Failure) -> Option<&'static str> {
    if stopped {
        return Some(t("Stopped"));
    }
    (declined && failure.known.is_none()).then(|| t("Canceled"))
}

fn headline(outcome: &Result<(), Failure>) -> String {
    match outcome {
        Ok(()) => t("Done").into(),
        Err(f) if f.known.is_some() => f.headline(),
        Err(_) => t("Failed").into(),
    }
}

pub struct RunPage {
    verifying: Option<Task<Result<Vec<String>, Failure>>>,
    job: Job,
    run: Option<Run>,
    outcome: Option<(Result<(), Failure>, Instant)>,
    /// The terminal view: chosen with tab, or open while the run needs the person there.
    details: bool,
    /// The run needs the person on the terminal: it handed over, or a question in unknown words
    /// waits.
    needed: bool,
    /// The view chosen before that need, taken back after it.
    before: bool,
    choices: List<String>,
    /// The answer to a yes or no question, from the program's default.
    yes_no: NoYes,
    input: Input,
    /// The question the box holds an answer to.
    typed_for: Option<Prompt>,
    /// ⏎ came at the password prompt with nothing typed.
    empty: bool,
    /// The question whether to stop the run, while it is asked.
    cancel: Option<NoYes>,
    /// Since when the run was asked to stop, and how often that was repeated.
    stopping: Option<(Instant, usize)>,
    size: (u16, u16),
    /// The outcome and what to do next.
    result: Detail,
    /// The terminal after the end, opened from the outcome.
    output: Rc<Flag<bool>>,
}

impl RunPage {
    pub fn new(job: Job) -> RunPage {
        RunPage {
            verifying: None,
            job,
            run: None,
            outcome: None,
            details: false,
            needed: false,
            before: false,
            choices: List::default(),
            yes_no: NoYes::default(),
            input: Input::new(""),
            typed_for: None,
            empty: false,
            cancel: None,
            stopping: None,
            size: (0, 0),
            result: Detail::default(),
            output: Rc::default(),
        }
    }

    /// The script gave the terminal to the person, who then gets every key, tab included.
    fn handed(&self) -> bool {
        self.outcome.is_none() && self.run.as_ref().is_some_and(|r| r.handed)
    }

    /// The outcome in a word: a run the person stopped did not fail.
    fn headline(&self, outcome: &Result<(), Failure>) -> String {
        match outcome {
            Err(f) => self
                .halted(f)
                .map_or_else(|| headline(outcome), str::to_string),
            Ok(()) => headline(outcome),
        }
    }

    fn halted(&self, failure: &Failure) -> Option<&'static str> {
        let declined = self.run.as_ref().is_some_and(Run::declined);
        halted(self.stopping.is_some(), declined, failure)
    }

    fn settled(&self) -> bool {
        self.outcome
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= SETTLE)
    }

    fn prompt(&self) -> Option<&Prompt> {
        self.run
            .as_ref()
            .filter(|_| self.outcome.is_none())
            .and_then(|r| r.prompt.as_ref())
    }

    /// Opens the terminal while the run needs the person there, and returns to the view before.
    fn follow(&mut self) {
        let needed = self.run.as_ref().is_some_and(|r| r.handed || r.waiting());
        if needed == self.needed {
            return;
        }
        self.needed = needed;
        if needed {
            self.before = self.details;
            self.details = true;
        } else {
            self.details = self.before;
        }
    }

    /// Fills the answer list when a new question appears.
    fn prepare(&mut self) {
        if self.prompt() != self.typed_for.as_ref() {
            self.input.text.clear();
            self.typed_for = self.prompt().cloned();
            if let Some(Prompt::YesNo { yes, .. }) = self.typed_for {
                self.yes_no = NoYes::on(yes);
            }
        }
        let rows = match self.prompt().cloned() {
            Some(Prompt::YesNo { .. }) => return,
            Some(Prompt::Choice {
                options, default, ..
            }) => {
                let rows: Vec<Row<String>> = options
                    .iter()
                    .map(|(n, label)| Row::new(n.clone(), label.clone()))
                    .collect();
                if self.choices.rows() != rows.as_slice() {
                    self.choices = List::new(rows);
                    self.choices.focus(&default);
                }
                return;
            }
            _ => Vec::new(),
        };
        self.choices = List::new(rows);
    }

    fn draw_progress(&self, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        let s = &ctx.style;
        let run = self.run.as_ref();
        let progress = run.map(|r| r.progress.clone()).unwrap_or_default();
        let below = waiting(
            buf,
            area,
            self.job.op.title(),
            self.stopping
                .map(|_| t("Stopping"))
                .or(run.and_then(|r| r.step.as_deref())),
            progress.fraction(),
            ctx,
        );
        let phase = progress.phase.map(|p| match p {
            Phase::Sync => t("Syncing the package databases"),
            Phase::Download => t("Downloading"),
            Phase::Verify => t("Checking the packages"),
            Phase::Install => t("Installing"),
            Phase::Remove => t("Removing"),
            Phase::Hooks => t("Finishing"),
            Phase::Build => t("Building"),
        });
        if let Some(phase) = phase {
            let text = if progress.total > 0 {
                let through = tf(
                    "{done} of {total} done",
                    &[("done", &progress.done), ("total", &progress.total)],
                );
                // Short of room the count stays, as a progress bar keeps its end.
                let text = format!("{phase} {} {through}", s.glyphs.separator);
                cut_front(&text, area.width as usize, s.glyphs.ellipsis)
            } else {
                phase.to_string()
            };
            center(
                buf,
                area,
                below,
                &text,
                s.tone(Tone::Muted),
                s.glyphs.ellipsis,
            );
            center(
                buf,
                area,
                below + 1,
                &progress.item,
                s.tone(Tone::Muted),
                s.glyphs.ellipsis,
            );
        }
    }

    fn draw_prompt(&mut self, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        let Some(prompt) = self.prompt().cloned() else {
            return;
        };
        self.input.masked = prompt == Prompt::Password;
        self.input.placeholder = prompt.placeholder().to_string();
        if prompt == Prompt::Password {
            let rejected = self.run.as_ref().is_some_and(|r| r.rejected);
            password_card(
                area,
                buf,
                Some(&self.input),
                note(self.empty, rejected),
                ctx,
            );
            return;
        }
        let s = ctx.style;
        let w = area.width.min(CARD);
        let question = wrap(&prompt.friendly(), w.saturating_sub(6) as usize);
        let answers = match &prompt {
            Prompt::Choice { .. } => self.choices.rows().len() as u16,
            _ => 1,
        };
        let inner = card(area, buf, question.len() as u16 + answers + 5, ctx);
        // Short of room the question keeps a line for the answers, which scroll.
        let room = inner.height.saturating_sub(3);
        let asked = (question.len() as u16).min(room.saturating_sub(answers.min(room / 2).max(1)));
        let mut y = inner.y + 1;
        for line in question.iter().take(asked as usize) {
            put(buf, inner.x, y, line, inner.width, s.bold(Tone::Normal));
            y += 1;
        }
        y += 1;
        match &prompt {
            Prompt::YesNo { .. } => self.yes_no.draw(buf, inner.x, y, ctx),
            Prompt::Choice { .. } => {
                self.choices.draw(
                    Rect::new(
                        inner.x + 2,
                        y,
                        inner.width.saturating_sub(2),
                        answers.min(inner.bottom().saturating_sub(y)),
                    ),
                    buf,
                    ctx,
                );
            }
            Prompt::Password | Prompt::Text { .. } => {
                self.input.draw(buf, inner.x, y, inner.width, ctx);
            }
        }
    }

    /// The running program in a box with the step in its top border, cut at its end, since the
    /// program and its first words say most. Until the first program the step stands alone.
    fn draw_command(&self, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        let Some(run) = &self.run else { return };
        let s = &ctx.style;
        let g = s.glyphs;
        let w = usize::from(area.width);
        let step = run.step.as_deref().unwrap_or_default();
        let Some(command) = &run.command else {
            let step = cut(step, w, g.ellipsis);
            put(buf, area.x, area.y, &step, area.width, s.bold(Tone::Normal));
            return;
        };
        let [tl, tr, bl, br, hz, vt] = g.border;
        let muted = s.tone(Tone::Muted);
        let line = |l: &str, r: &str| format!("{l}{}{r}", hz.repeat(w.saturating_sub(2)));
        let title = cut(step, w.saturating_sub(6), g.ellipsis);
        if title.is_empty() {
            put(buf, area.x, area.y, &line(tl, tr), area.width, muted);
        } else {
            let head = format!("{tl}{hz} ");
            let x = put(buf, area.x, area.y, &head, area.width, muted);
            let room = area.right().saturating_sub(x);
            let x = put(buf, x, area.y, &title, room, s.bold(Tone::Normal));
            let rest = hz.repeat(w.saturating_sub(5 + width(&title)));
            let rest = format!(" {rest}{tr}");
            put(buf, x, area.y, &rest, area.right().saturating_sub(x), muted);
        }
        let y = area.y + 1;
        let room = area.width.saturating_sub(4);
        let command = cut(command, usize::from(room), g.ellipsis);
        put(buf, area.x, y, vt, 1, muted);
        put(buf, area.x + 2, y, &command, room, s.tone(Tone::Normal));
        put(buf, area.right().saturating_sub(1), y, vt, 1, muted);
        put(buf, area.x, y + 1, &line(bl, br), area.width, muted);
    }

    fn draw_details(&mut self, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        // Verbose output and the output after the end show every program in the terminal.
        let unboxed = ctx.settings.terminal() || self.outcome.is_some();
        let (boxed, area) = split(area, unboxed);
        if let Some(boxed) = boxed {
            self.draw_command(boxed, buf, ctx);
        }
        let Some(run) = self.run.as_mut() else { return };
        if self.size != (area.height, area.width) {
            self.size = (area.height, area.width);
            run.resize(area.height, area.width);
        }
        let (back, reach) = run.history();
        let s = &ctx.style;
        let screen = run.screen();
        let (rows, cols) = screen.size();
        let (rows, cols) = (rows.get(), cols.get());
        for r in 0..rows.min(area.height) {
            for c in 0..cols.min(area.width) {
                let Some(cell) = screen.cell(r, c) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                // A foreground without a slot is black, which only muted keeps readable.
                let fg = slot(cell.fgcolor(), s).unwrap_or(match cell.fgcolor() {
                    vt100::Color::Default => s.text,
                    _ => s.muted,
                });
                let mut style = match (cell.inverse(), slot(cell.bgcolor(), s)) {
                    (false, None) => s.base().fg(fg),
                    // A slot is a colour of text, so text on it takes the background's.
                    (false, Some(bg)) => s.base().fg(s.background).bg(bg),
                    (true, bg) => s.base().fg(bg.unwrap_or(s.background)).bg(fg),
                };
                if cell.bold() {
                    style = style.add_modifier(Modifier::BOLD);
                }
                let text = cell.contents();
                buf[(area.x + c, area.y + r)]
                    .set_symbol(if text.is_empty() { " " } else { text })
                    .set_style(style);
            }
        }
        let rows = usize::from(rows);
        scrollbar(buf, area, rows + reach, reach - back, ctx);
        if run.running() && !screen.hide_cursor() && back == 0 {
            let (r, c) = screen.cursor_position();
            if r < area.height && c < area.width {
                buf[(area.x + c, area.y + r)].set_bg(if s.accent == Color::Reset {
                    Color::Gray
                } else {
                    s.accent
                });
            }
        }
    }

    /// The outcome, then what may come next: each a choice, none a must.
    fn draw_outcome(&mut self, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        let s = &ctx.style;
        let Some((outcome, _)) = &self.outcome else {
            return;
        };
        let (body, acts) = match outcome {
            // The machine goes down: nothing comes next here.
            Ok(()) if self.job.op == op::SYSTEM_REBOOT => {
                let line = format!("{}  {}", s.spinner(), t("Restarting"));
                (
                    vec![Block::Row(
                        Lead::Icon(icon::RESTART, Tone::Accent),
                        vec![(line, Tone::Normal)],
                        Vec::new(),
                    )],
                    Vec::new(),
                )
            }
            Ok(()) => {
                let mut body = vec![done(self.headline(outcome))];
                // The check found what the person may reinstall.
                let altered = self
                    .run
                    .as_ref()
                    .filter(|_| self.job.op == op::REPAIR_FILES)
                    .map(|r| r.found.clone())
                    .unwrap_or_default();
                if !altered.is_empty() {
                    body.push(Block::Blank);
                    body.push(Block::Text(
                        tn(
                            "{n} package with altered files: {names}.",
                            "{n} packages with altered files: {names}.",
                            altered.len(),
                            &[("names", &altered.join(", "))],
                        ),
                        Tone::Normal,
                    ));
                }
                let mut acts = Vec::new();
                if !altered.is_empty() {
                    acts.push(reinstall(altered));
                }
                acts.extend(next_steps(self.job.op, ctx));
                acts.extend(self.closing());
                (body, acts)
            }
            Err(f) => {
                let stopped = self.halted(f).is_some();
                let lead = match stopped {
                    true => Lead::Icon(icon::STOP, Tone::Muted),
                    false => Lead::Icon(icon::FAILED, Tone::Error),
                };
                let mut body = vec![Block::Row(
                    lead,
                    vec![(self.headline(outcome), Tone::Normal)],
                    Vec::new(),
                )];
                if !stopped {
                    // The last lines stand in the output, whole and in colour.
                    let output = self.run.is_some();
                    body.extend(
                        failure(f)
                            .into_iter()
                            .skip(1)
                            .filter(|b| !(output && matches!(b, Block::Code(_)))),
                    );
                }
                let mut acts = Vec::new();
                if let Some(target) = f.page.and_then(Target::from_id).filter(|_| !stopped) {
                    acts.push(
                        Act::new(target.label(), move |ctx: &mut Ctx| {
                            replace_with(target, ctx)
                        })
                        .icon(target.icon())
                        .does(Does::Open),
                    );
                }
                // Named as before, not after the action that repeats it.
                let job = self.job.clone().named(&self.job.title());
                acts.push(
                    Act::new(t("Try again"), move |ctx: &mut Ctx| {
                        Flow::Replace(start(job.clone(), ctx))
                    })
                    .icon(icon::UPDATE),
                );
                acts.extend(self.closing());
                (body, acts)
            }
        };
        self.result.set(body, acts);
        self.result.draw(area, buf, ctx);
    }

    /// The last actions of every outcome: the output, where the run started, then back.
    fn closing(&self) -> Vec<Act> {
        let mut acts = Vec::new();
        if self.run.is_some() {
            let output = self.output.clone();
            acts.push(
                Act::new(t("Output"), move |_| {
                    output.set(true);
                    Flow::Stay
                })
                .icon(icon::COMMAND)
                .does(Does::Open),
            );
        }
        acts.push(
            Act::new(t("Back"), |_| Flow::Pop)
                .icon(icon::BACK)
                .does(Does::Back),
        );
        acts
    }

    /// The output after the end scrolls, and back leads to the outcome.
    fn key_output(&mut self, key: Key) -> Flow {
        let page = self.size.0.max(1) as isize;
        let Some(run) = self.run.as_mut() else {
            return Flow::Ignored;
        };
        let wheel = |k| if key == k { NOTCH } else { 1 };
        match key.nav(false) {
            Some(Nav::Back) => self.output.set(false),
            Some(Nav::Up) => run.scroll(wheel(Key::WheelUp)),
            Some(Nav::Down) => run.scroll(-wheel(Key::WheelDown)),
            Some(Nav::PageUp) => run.scroll(page),
            Some(Nav::PageDown) => run.scroll(-page),
            Some(Nav::Top) => run.scroll(isize::MAX),
            Some(Nav::Bottom) => run.scroll(isize::MIN),
            _ => return Flow::Ignored,
        }
        Flow::Stay
    }

    fn answer(&mut self, text: &str) {
        if let Some(run) = self.run.as_mut() {
            run.answer(text);
        }
        self.input.text.clear();
        // The same rows may ask anew, from their own default.
        self.choices = List::default();
    }
}

impl Page for RunPage {
    fn title(&self) -> String {
        self.job.title()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        if self.run.is_none() && self.outcome.is_none() {
            if let Some(plan) = &self.job.aur_plan {
                let task = self.verifying.get_or_insert_with(|| {
                    let plan = plan.clone();
                    Task::start(ctx, move || plan.prepare())
                });
                match task.take() {
                    None => {
                        waiting(
                            buf,
                            area,
                            t("Checking AUR security findings"),
                            None,
                            None,
                            ctx,
                        );
                        return;
                    }
                    Some(Ok(args)) => self.job.args = args,
                    Some(Err(failure)) => {
                        self.outcome = Some((Err(failure), Instant::now()));
                        self.verifying = None;
                        ctx.recheck(op::UPGRADE_LIST);
                        return;
                    }
                }
                self.verifying = None;
            }
            if self.job.op == op::UPGRADE_RUN
                && self.job.args.first().is_none_or(|s| s != "system")
                && !ctx.state.unsaved_aur_blocks.is_empty()
                && let Err(e) = ctx.state.change_aur(|_| {})
            {
                self.outcome = Some((
                    Err(Failure::new(self.job.op, e.to_string())),
                    Instant::now(),
                ));
                ctx.recheck(op::UPGRADE_LIST);
                return;
            }
            // The terminal starts at the size the details give it, so showing them resizes nothing.
            let terminal = split(area, ctx.settings.terminal()).1;
            self.size = (terminal.height, terminal.width);
            match Run::start(self.job.op, &self.job.args, self.size, ctx.run_sink()) {
                Ok(mut run) => {
                    let rgb = |c| match c {
                        ratatui::style::Color::Rgb(r, g, b) => Some([r, g, b]),
                        _ => None,
                    };
                    run.colours(rgb(ctx.style.text), rgb(ctx.style.background));
                    self.run = Some(run);
                }
                Err(f) => self.outcome = Some((Err(f), Instant::now())),
            }
        }
        let terminal = ctx.settings.terminal();
        if self.outcome.is_some() {
            // Done stands once the system is read again, not while the spinner still turns.
            if self.output.get() {
                self.draw_details(area, buf, ctx);
            } else if ctx.settling() {
                waiting(buf, area, t("Reading the system"), None, None, ctx);
            } else {
                self.draw_outcome(area, buf, ctx);
            }
        } else if (self.details || terminal) && self.run.is_some() {
            self.draw_details(area, buf, ctx);
        } else if self.prompt().is_some() {
            self.draw_progress(area, buf, ctx);
            self.draw_prompt(area, buf, ctx);
        } else {
            self.draw_progress(area, buf, ctx);
        }
        if let Some(answer) = self.cancel {
            let (question, follows) = match self.stopping {
                Some(_) => (
                    t("Leave anyway?"),
                    t("The operation ends in the background."),
                ),
                None => (t("Stop the operation?"), t("Sends Ctrl+C.")),
            };
            answer.ask(area, buf, question, follows, ctx);
        }
    }

    fn hints(&self, ctx: &Ctx) -> Vec<(&'static str, Does)> {
        if self.verifying.is_some() {
            return vec![("esc", Does::Back)];
        }
        let details = if self.details {
            Does::Compact
        } else {
            Does::Details
        };
        // Verbose output has no compact view to switch to.
        let terminal = ctx.settings.terminal() || self.handed();
        if self.cancel.is_some() {
            return NoYes::hints();
        }
        if self.outcome.is_some() {
            if self.output.get() {
                return vec![("↑↓", Does::Scroll), ("esc", Does::Close)];
            }
            // The keys of what is offered, none while the system is read again.
            return if self.settled() && !ctx.settling() {
                self.result.hints()
            } else {
                Vec::new()
            };
        }
        if terminal {
            return vec![("ctrl+c", Does::Stop)];
        }
        if self.details {
            return vec![("tab", details), ("ctrl+c", Does::Stop)];
        }
        match self.prompt() {
            Some(Prompt::Password | Prompt::Text { .. }) => {
                vec![("⏎", Does::Answer), ("tab", details), ("esc", Does::Stop)]
            }
            Some(Prompt::YesNo { .. }) => vec![
                ("←→", Does::Choose),
                ("⏎", Does::Answer),
                ("tab", details),
                ("esc", Does::Stop),
            ],
            Some(_) => vec![
                ("↑↓", Does::Choose),
                ("⏎", Does::Answer),
                ("tab", details),
                ("esc", Does::Stop),
            ],
            None => vec![("tab", details), ("esc", Does::Stop)],
        }
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        if self.verifying.is_some() {
            return match key.nav(false) {
                Some(Nav::Back) => Flow::Pop,
                Some(Nav::Quit) => Flow::Quit,
                _ => Flow::Stay,
            };
        }
        if let Some(answer) = self.cancel.as_mut() {
            match answer.key(key) {
                Picked::Open(yes) => {
                    self.cancel = None;
                    // Asked again while it stops, leaving is the answer: the run ends without
                    // the window, as a closed terminal leaves a package manager its work.
                    if yes && self.stopping.is_some() {
                        return Flow::Quit;
                    }
                    if yes && let Some(run) = &self.run {
                        run.interrupt();
                        self.stopping = Some((Instant::now(), 0));
                    }
                }
                Picked::Ignored if key.nav(false) == Some(Nav::Back) => self.cancel = None,
                _ => {}
            }
            return Flow::Stay;
        }
        let terminal = ctx.settings.terminal() || self.handed();
        if self.outcome.is_some() {
            if self.output.get() {
                return self.key_output(key);
            }
            if !self.settled() {
                return Flow::Stay;
            }
            return match self.result.key(key, ctx) {
                Flow::Ignored if key.nav(false) == Some(Nav::Back) => Flow::Pop,
                Flow::Ignored if key.nav(false) == Some(Nav::Quit) => Flow::Quit,
                flow => flow,
            };
        }
        if key == Key::Tab && !terminal {
            self.details = !self.details;
            return Flow::Stay;
        }
        let details = self.details || terminal;
        let typing = matches!(self.prompt(), Some(Prompt::Password | Prompt::Text { .. }));
        let asks_to_stop = key == Key::Ctrl('c')
            || (!details && (key == Key::Esc || (key == Key::Char('q') && !typing)));
        if asks_to_stop {
            self.cancel = Some(NoYes::default());
            return Flow::Stay;
        }
        if details {
            if let Some(run) = self.run.as_mut() {
                let mode = run.screen().application_cursor();
                match key {
                    // A program on the whole screen keeps no history: the wheel moves in it, as
                    // terminals do.
                    Key::WheelUp | Key::WheelDown if run.screen().alternate_screen() => {
                        let arrow = if key == Key::WheelUp {
                            Key::Up
                        } else {
                            Key::Down
                        };
                        run.type_bytes(&arrow.bytes(mode));
                    }
                    Key::WheelUp => run.scroll(NOTCH),
                    Key::WheelDown => run.scroll(-NOTCH),
                    _ => run.type_bytes(&key.bytes(mode)),
                }
            }
            return Flow::Stay;
        }
        match self.prompt().cloned() {
            Some(prompt @ (Prompt::Password | Prompt::Text { .. })) => {
                if key != Key::Enter {
                    if self.input.key(key) {
                        self.empty = false;
                    }
                } else if prompt == Prompt::Password && self.input.text.is_empty() {
                    self.empty = true;
                } else {
                    let text = self.input.text.clone();
                    self.answer(&text);
                }
            }
            Some(Prompt::YesNo { .. }) => {
                if let Picked::Open(yes) = self.yes_no.key(key) {
                    self.answer(if yes { "y" } else { "n" });
                }
            }
            Some(_) => {
                if let Picked::Open(id) = self.choices.key(key) {
                    self.answer(&id);
                }
            }
            None => {}
        }
        Flow::Stay
    }

    fn run(&mut self, event: script::Event, _ctx: &mut Ctx) -> Flow {
        if let Some(run) = self.run.as_mut() {
            run.on_event(event);
        }
        self.follow();
        self.prepare();
        Flow::Stay
    }

    /// In the terminal pasted text goes to the program as a whole. Under the question to stop it
    /// goes nowhere, as it answers neither.
    fn paste(&mut self, text: &str, ctx: &mut Ctx) -> bool {
        if self.cancel.is_some() {
            return true;
        }
        let terminal = self.details || ctx.settings.terminal();
        match self.run.as_mut() {
            Some(run) if terminal && self.outcome.is_none() => {
                run.paste(text);
                true
            }
            _ => false,
        }
    }

    /// What the run answers by itself is still answered. A question for the person stops it, as
    /// nobody is left to answer, and it would hold shutdown off for good.
    fn unattended(&mut self) {
        let Some(run) = self.run.as_mut() else {
            return;
        };
        run.check_prompt();
        if self.stopping.is_none() && run.asks() {
            crate::warn!(
                "{}: stopped at a question nobody is left to answer",
                self.job.op
            );
            run.interrupt();
            self.stopping = Some((Instant::now(), 0));
        }
        insist(run, &mut self.stopping);
    }

    fn tick(&mut self, ctx: &mut Ctx) -> Flow {
        if self.outcome.is_some() {
            return Flow::Stay;
        }
        let Some(run) = self.run.as_mut() else {
            return Flow::Stay;
        };
        run.check_prompt();
        insist(run, &mut self.stopping);
        if let Some(result) = run.result() {
            let halted = match &result {
                Err(f) => halted(self.stopping.is_some(), run.declined(), f),
                Ok(()) => None,
            };
            let stopped = halted.is_some();
            match &result {
                Ok(()) => crate::info!("{}: done", self.job.op),
                Err(_) if stopped => {
                    crate::info!("{}: {}", self.job.op, halted.unwrap_or_default())
                }
                Err(f) => crate::error!("{}: {}\n{}", self.job.op, f.headline(), f.detail),
            }
            // The output tells as well that the run ended.
            let lead = match (ctx.style.glyphs.icons, &result) {
                (false, _) => String::new(),
                (true, Ok(())) => format!("{}  ", icon::DONE),
                (true, Err(_)) if stopped => format!("{}  ", icon::STOP),
                (true, Err(_)) => format!("{}  ", icon::FAILED),
            };
            let headline = halted.map_or_else(|| headline(&result), str::to_string);
            run.conclude(&format!("{lead}{headline}"), result.is_ok());
            self.outcome = Some((result, Instant::now()));
            self.cancel = None;
            ctx.reload();
        }
        self.follow();
        self.prepare();
        Flow::Stay
    }

    /// The terminal takes every key, the compact view only in the box of a question in words.
    fn typing(&self) -> bool {
        self.outcome.is_none()
            && (self.details
                || script::terminal()
                || matches!(self.prompt(), Some(Prompt::Password | Prompt::Text { .. })))
    }

    fn animating(&self, ctx: &Ctx) -> bool {
        self.outcome.is_none() || !self.settled() || ctx.busy() || self.job.op == op::SYSTEM_REBOOT
    }

    /// Done, the page the action was chosen on has nothing left to show. After a failure it
    /// stays for another try.
    fn closes_below(&self) -> bool {
        let partial_upgrade = self.job.op == op::UPGRADE_RUN
            && self
                .job
                .args
                .first()
                .is_some_and(|mode| matches!(mode.as_str(), "system" | "screened"));
        !partial_upgrade && matches!(self.outcome, Some((Ok(()), _)))
    }
}

/// Leaves the finished run for a page as back leaves it, or opens the pages of a setting above it.
fn replace_with(target: Target, ctx: &mut Ctx) -> Flow {
    let mut pages = target.open(ctx);
    match pages.len() {
        0 => Flow::Pop,
        1 => Flow::Replace(pages.remove(0)),
        _ => Flow::PushAll(pages),
    }
}

/// The packages a check found altered, back as installed, once the person agrees.
fn reinstall(packages: Vec<String>) -> Act {
    let text = format!(
        "{}\n{}",
        tn(
            "Reinstall {n} package?",
            "Reinstall {n} packages?",
            packages.len(),
            &[]
        ),
        t("Changes to their files are lost.")
    );
    // Above the check, so no leads back to what it found.
    Act::new(t("Reinstall"), move |ctx: &mut Ctx| {
        Flow::Push(start(
            Job::new(op::REPAIR_REINSTALL, packages.clone()).confirm(text.clone()),
            ctx,
        ))
    })
    .icon(icon::REPAIR)
}

/// What the system asks for after a run, read from it anew: a restart, configuration updates,
/// failed services, a clean-up worth doing, further updates. What the run just did is left out.
fn next_steps(done: Op, ctx: &Ctx) -> Vec<Act> {
    let s = &ctx.shared;
    let mut acts = Vec::new();
    let mut step = |target: Target, note: String, tone: Tone| {
        acts.push(
            Act::new(target.label(), move |ctx: &mut Ctx| {
                replace_with(target, ctx)
            })
            .icon(target.icon())
            .note(note, tone)
            .does(Does::Open),
        );
    };
    if s.system.ready().is_some_and(|x| x.reboot) {
        step(Target::Reboot, t("new kernel").into(), Tone::Warn);
    }
    if let Some(files) = s.pacnew.ready().filter(|f| !f.is_empty()) {
        step(
            Target::Pacnew,
            tf("{n} open", &[("n", &files.len())]),
            Tone::Warn,
        );
    }
    if let Some(n) = s
        .services
        .ready()
        .map(|all| all.iter().filter(|x| x.failed()).count())
        .filter(|n| *n > 0)
    {
        step(
            Target::Services,
            tf("{n} failed", &[("n", &n)]),
            Tone::Error,
        );
    }
    if done != op::CLEANUP_RUN
        && let Some(plan) = s.cleanup.ready()
        && let frees = super::cleanup::frees(plan, ctx)
        && (frees >= CLEANUP_WORTH
            || ctx.settings.cleans(Part::Orphans) && !plan.orphans.is_empty())
    {
        step(
            Target::Cleanup,
            crate::data::format_size(frees),
            Tone::Muted,
        );
    }
    // The list is read anew behind the result: after a run that updated it is the one before.
    if ![op::UPGRADE_RUN, op::REPAIR_RUN].contains(&done)
        && let Some(list) = s
            .updates
            .ready()
            .map(|p| &p.updates)
            .filter(|u| !u.is_empty())
    {
        step(
            Target::Upgrade,
            tn("{n} update", "{n} updates", list.len(), &[]),
            Tone::Accent,
        );
    }
    acts
}

/// Below this the cache is not worth a step of its own.
const CLEANUP_WORTH: u64 = 1024 * 1024 * 1024;

/// The slot a colour of a program stands for: the sixteen by name, the others by hue, a grey by
/// how light it is. None for the default and for black, the page's own background.
fn slot(color: vt100::Color, s: &crate::ui::Style) -> Option<Color> {
    let (r, g, b) = match color {
        vt100::Color::Default | vt100::Color::Idx(0) => return None,
        vt100::Color::Idx(1 | 9) => return Some(s.error),
        vt100::Color::Idx(2 | 10) => return Some(s.success),
        vt100::Color::Idx(3 | 11) => return Some(s.warning),
        vt100::Color::Idx(4 | 5 | 6 | 12 | 13 | 14) => return Some(s.accent),
        vt100::Color::Idx(8) => return Some(s.muted),
        vt100::Color::Idx(7 | 15) => return Some(s.text),
        // xterm's cube of six levels a side, then its greys.
        vt100::Color::Idx(i @ 16..=231) => {
            let (i, level) = (i - 16, |n: u8| if n == 0 { 0 } else { 55 + 40 * n });
            (level(i / 36), level(i / 6 % 6), level(i % 6))
        }
        vt100::Color::Idx(i) => [8 + 10 * (i - 232); 3].into(),
        vt100::Color::Rgb(r, g, b) => (r, g, b),
    };
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let chroma = i32::from(max - min);
    if chroma < 32 {
        return match max {
            0..64 => None,
            64..192 => Some(s.muted),
            _ => Some(s.text),
        };
    }
    let [r, g, b] = [r, g, b].map(i32::from);
    let hue = match i32::from(max) {
        m if m == r => 60 * (g - b) / chroma,
        m if m == g => 120 + 60 * (b - r) / chroma,
        _ => 240 + 60 * (r - g) / chroma,
    };
    Some(match hue.rem_euclid(360) {
        30..90 => s.warning,
        90..150 => s.success,
        150..330 => s.accent,
        _ => s.error,
    })
}
