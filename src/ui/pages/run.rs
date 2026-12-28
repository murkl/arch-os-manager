//! The run of an operation: asked first where it says so, the password once, then shown as it
//! works.

use std::cell::Cell as Flag;
use std::rc::Rc;
use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};

use super::home;
use crate::data::cleanup::Part;
use crate::i18n::{t, tf, tn};
use crate::ops::{self, Op};
use crate::run::sudo::{Proof, proof};
use crate::run::{self, Failure, Phase, Prompt, Run, share};
use crate::target::Target;
use crate::ui::draw::{center, cut, cut_front, put, scrollbar, waiting, width};
use crate::ui::icon;
use crate::ui::widgets::detail::{Act, Block, Detail, done, failure, logged, show};
use crate::ui::widgets::input::Input;
use crate::ui::widgets::list::Lead;
use crate::ui::widgets::list::{NoYes, Picked};
use crate::ui::widgets::question::{Question, Shows, note, password_card};
use crate::ui::{Ctx, Does, Flow, Key, Nav, Page, Tone};

/// The pause before a result takes keys: what was typed while waiting must not dismiss it.
pub(super) const SETTLE: Duration = Duration::from_millis(618);
/// Lines a notch of the wheel moves the terminal's history, as terminals scroll.
const NOTCH: isize = 3;

#[derive(Clone)]
pub struct Job {
    pub op: Op,
    pub args: Vec<String>,
    /// Asked in place of what the operation declares: the question, then the irreversible effect.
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
            confirm: None,
            name: None,
            builds: None,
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
        .or_else(|| job.op.operation.confirm.map(|c| t(c).to_string()));
    match text {
        Some(text) => {
            let yes = {
                let job = job.clone();
                move |ctx: &mut Ctx| Flow::Replace(authorize(job.clone(), ctx))
            };
            Box::new(ConfirmPage::new(job.title(), &text, Tone::Normal, yes))
        }
        None => authorize(job, ctx),
    }
}

fn authorize(job: Job, ctx: &Ctx) -> Box<dyn Page> {
    if job.op.operation.sudo && !ctx.authorized {
        Box::new(PasswordPage::new(job))
    } else {
        Box::new(RunPage::new(job))
    }
}

/// Yes or no before something that cannot be undone or that opens the system to others. The
/// cursor starts on no.
pub struct ConfirmPage {
    title: String,
    detail: Detail,
    answer: NoYes,
    yes: Box<dyn Fn(&mut Ctx) -> Flow>,
}

impl ConfirmPage {
    /// The question is the first line of `text`, what follows from a yes the rest, in `tone`.
    pub fn new(
        title: String,
        text: &str,
        tone: Tone,
        yes: impl Fn(&mut Ctx) -> Flow + 'static,
    ) -> ConfirmPage {
        let mut lines = text.lines();
        let question = lines.next().unwrap_or_default().to_string();
        let mut detail = Detail::default();
        detail.set(
            vec![
                Block::Heading(question),
                Block::Text(lines.collect::<Vec<_>>().join(" "), tone),
            ],
            Vec::new(),
        );
        ConfirmPage {
            title,
            detail,
            answer: NoYes::default(),
            yes: Box::new(yes),
        }
    }
}

impl Page for ConfirmPage {
    fn title(&self) -> String {
        self.title.clone()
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
        self.answer.key(key).flow(|yes| match yes {
            true => (self.yes)(ctx),
            false => Flow::Pop,
        })
    }

    fn engaged(&self) -> bool {
        true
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
            match Run::start(ops::system::VALIDATE, &[], (24, 80), ctx.run_sink()) {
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
                password_card(area, buf, None, None, None, ctx);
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
        password_card(area, buf, input, note(self.empty, rejected), None, ctx);
    }

    fn hints(&self, _: &Ctx) -> Vec<(&'static str, Does)> {
        vec![("⏎", Does::Answer), ("esc", Does::Back)]
    }

    /// Nobody is left to type the password sudo waits for.
    fn unattended(&mut self, _: &mut Ctx) -> Option<(String, String)> {
        if let Some(run) = self.auth.as_ref().filter(|run| run.refused()) {
            run.interrupt();
        }
        None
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
                // The sudo that refused the one before takes the next.
                if let Some(run) = &mut self.auth {
                    run.answer(&password);
                    run::sudo::wipe(password);
                    return Flow::Stay;
                }
                // Held for the run, which hands it to sudo through a socket.
                run::sudo::set(password);
                match Run::start(ops::system::VALIDATE, &[], (24, 80), ctx.run_sink()) {
                    Ok(run) => self.auth = Some(run),
                    Err(f) => {
                        run::sudo::forget();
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
                run::sudo::forget();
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

    fn run(&mut self, event: run::Event, _ctx: &mut Ctx) -> Flow {
        if let Some(run) = self.auth.as_mut().or(self.probe.as_mut()) {
            run.on_event(event);
        }
        Flow::Stay
    }

    fn tick(&mut self, ctx: &mut Ctx) -> Flow {
        self.rejected |= self.auth.as_ref().is_some_and(Run::refused);
        let Some(run) = self.auth.as_ref().or(self.probe.as_ref()) else {
            return Flow::Stay;
        };
        let Some(proof) = proof(run, self.auth.is_some()) else {
            return Flow::Stay;
        };
        (self.probe, self.auth) = (None, None);
        match proof {
            Proof::Given => return self.authorized(ctx),
            Proof::Asked(rejected) => (self.needed, self.rejected) = (true, rejected),
            Proof::Failed(f) => self.failed = Some(f),
        }
        Flow::Stay
    }

    fn typing(&self) -> bool {
        true
    }

    /// A program it waits for turns the spinner, and `tick` reads its end.
    fn animating(&self, _: &Ctx) -> bool {
        self.probe.is_some() || self.auth.is_some()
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

/// What a run does right now, in the middle of the page.
pub(super) struct Now<'a> {
    pub title: &'a str,
    pub step: Option<&'a str>,
    pub phase: Option<&'a str>,
    pub item: &'a str,
    pub done: u32,
    pub total: u32,
}

impl Now<'_> {
    pub(super) fn draw(&self, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        let s = &ctx.style;
        let (done, total) = (self.done, self.total);
        let below = waiting(buf, area, self.title, self.step, share(done, total), ctx);
        let Some(phase) = self.phase else {
            return;
        };
        let text = if total > 0 {
            let through = tf(
                "{done} of {total} done",
                &[("done", &done), ("total", &total)],
            );
            // Short of room the count stays, as a progress bar keeps its end.
            let text = format!("{phase} {} {through}", s.glyphs.separator);
            cut_front(&text, area.width as usize, s.glyphs.ellipsis)
        } else {
            phase.to_string()
        };
        let muted = s.tone(Tone::Muted);
        center(buf, area, below, &text, muted, s.glyphs.ellipsis);
        center(buf, area, below + 1, self.item, muted, s.glyphs.ellipsis);
    }
}

/// The outcome in a word, as the header already names the job: only a recognised cause adds to
/// it.
fn headline(outcome: &Result<(), Failure>) -> String {
    match outcome {
        Ok(()) => t("Done").into(),
        Err(f) if f.known.is_some() => f.headline(),
        Err(_) => t("Failed").into(),
    }
}

pub struct RunPage {
    job: Job,
    run: Option<Run>,
    /// The run told something, and other programs know of it.
    begun: bool,
    outcome: Option<(Result<(), Failure>, Instant)>,
    /// The terminal view: chosen with tab, or open while the run needs the person there.
    details: bool,
    /// The run needs the person on the terminal: it handed over, or a question in unknown words
    /// waits.
    needed: bool,
    /// The view chosen before that need, taken back after it.
    before: bool,
    question: Question,
    /// The question whether to stop the run, while it is asked.
    cancel: Option<NoYes>,
    size: (u16, u16),
    /// The outcome and what to do next.
    result: Detail,
    /// The terminal after the end, opened from the outcome.
    output: Rc<Flag<bool>>,
    /// The question it was stopped at, as nobody was left to answer.
    unanswered: Option<String>,
}

impl RunPage {
    pub fn new(job: Job) -> RunPage {
        RunPage {
            job,
            run: None,
            begun: false,
            outcome: None,
            details: false,
            needed: false,
            before: false,
            question: Question::default(),
            cancel: None,
            size: (0, 0),
            result: Detail::default(),
            output: Rc::default(),
            unanswered: None,
        }
    }

    /// Whether the terminal shows and takes the keys, but not a password for sudo, which waits for
    /// it elsewhere.
    fn terminal(&self) -> bool {
        (self.details || run::terminal()) && !self.run.as_ref().is_some_and(Run::refused)
    }

    /// The operation gave the terminal to the person, who then gets every key, tab included.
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
        self.run.as_ref().and_then(|r| r.halted(failure))
    }

    fn stopping(&self) -> bool {
        self.run.as_ref().is_some_and(Run::stopping)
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
        let needed = self
            .run
            .as_ref()
            .is_some_and(|r| r.handed || r.waiting().is_some());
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

    fn draw_progress(&self, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        let run = self.run.as_ref();
        let step = run.and_then(|r| r.step.as_deref());
        let told = run.map(|r| r.progress.clone()).unwrap_or_default();
        let now = Now {
            title: self.job.op.title(),
            step: self.stopping().then(|| t("Stopping")).or(step),
            phase: told.phase.map(Phase::label),
            item: &told.item,
            done: told.done,
            total: told.total,
        };
        now.draw(area, buf, ctx);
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
        let (mut back, reach) = run.history();
        if let Some(to) = ctx.dragged(area) {
            run.scroll(reach.saturating_sub(to) as isize - back as isize);
            (back, _) = run.history();
        }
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
            Ok(()) if self.job.op == ops::system::REBOOT => {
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
                    .filter(|_| self.job.op == ops::repair::FILES)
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
                if let Some((why, act)) = kernel_missing(ctx) {
                    body.push(why);
                    acts.push(act);
                }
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
}

impl Page for RunPage {
    fn title(&self) -> String {
        self.job.title()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        if self.run.is_none() && self.outcome.is_none() {
            // The terminal starts at the size the details give it, so showing them resizes nothing.
            let terminal = split(area, ctx.settings.terminal()).1;
            self.size = (terminal.height, terminal.width);
            match Run::start(self.job.op, &self.job.args, self.size, ctx.run_sink()) {
                Ok(run) => self.run = Some(run),
                Err(f) => self.outcome = Some((Err(f), Instant::now())),
            }
        }
        if let Some(run) = &mut self.run {
            let rgb = |c| match c {
                ratatui::style::Color::Rgb(r, g, b) => Some([r, g, b]),
                _ => None,
            };
            run.colours(rgb(ctx.style.text), rgb(ctx.style.background));
        }
        if self.outcome.is_some() {
            // Done stands once the system is read again, not while the spinner still turns.
            if self.output.get() {
                self.draw_details(area, buf, ctx);
            } else if ctx.settling() {
                waiting(buf, area, t("Reading the system"), None, None, ctx);
            } else {
                self.draw_outcome(area, buf, ctx);
            }
        } else if self.terminal() && self.run.is_some() {
            self.draw_details(area, buf, ctx);
        } else if self.prompt().is_some() {
            self.draw_progress(area, buf, ctx);
            if let Some(run) = &self.run {
                let shows = Shows {
                    hides: run.hides(),
                    rejected: run.rejected,
                    about: None,
                };
                self.question.draw(area, buf, shows, ctx);
            }
        } else {
            self.draw_progress(area, buf, ctx);
        }
        if let Some(answer) = self.cancel {
            let risk = self.run.as_ref().and_then(Run::risk);
            let (question, follows) = match self.stopping() {
                true => (
                    t("Leave anyway?"),
                    (t("The operation ends in the background."), Tone::Muted),
                ),
                // At the question of sudo `Run::interrupt` sends no Ctrl+C.
                false if self.run.as_ref().is_some_and(Run::refused) => (
                    t("Stop the operation?"),
                    (t("Ends it immediately."), Tone::Muted),
                ),
                false => (
                    t("Stop the operation?"),
                    risk.map_or((t("Sends Ctrl+C."), Tone::Muted), |r| (r, Tone::Error)),
                ),
            };
            answer.ask(area, buf, question, follows, ctx);
        }
    }

    fn hints(&self, ctx: &Ctx) -> Vec<(&'static str, Does)> {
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
        let mut hints = self.question.hints();
        hints.extend([("tab", details), ("esc", Does::Stop)]);
        hints
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        if let Some(answer) = self.cancel.as_mut() {
            match answer.key(key) {
                Picked::Open(yes) => {
                    self.cancel = None;
                    // Asked again while it stops, leaving is the answer: the run ends without
                    // the window, as a closed terminal leaves a package manager its work.
                    if yes && self.stopping() {
                        return Flow::Quit;
                    }
                    if yes && let Some(run) = &mut self.run {
                        run.stop();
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
        let details = self.terminal() || self.handed();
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
        if let Picked::Open(text) = self.question.key(key)
            && let Some(run) = self.run.as_mut()
        {
            run.answer(&text);
            run::sudo::wipe(text);
            // The next key answers the next question, never this one again.
            self.question.set(self.prompt().cloned());
        }
        Flow::Stay
    }

    /// The run goes on without the window, unless it needs the person: then closing asks whether
    /// to stop it.
    fn close(&mut self, ctx: &mut Ctx) -> Flow {
        let alone = |run: &Run| !run.handed && (run.stopping() || !run.asks());
        match self.run.as_ref().is_some_and(alone) {
            true => Flow::Quit,
            false => self.key(Key::Ctrl('c'), ctx),
        }
    }

    fn question(&self) -> Option<String> {
        let run = self.run.as_ref()?;
        let asks = run.asks() && !run.stopping();
        let known = || run.prompt.as_ref().map(Prompt::friendly);
        let line = || run.waiting().map(|line| line.trim().to_string());
        asks.then(|| known().or_else(line).unwrap_or_else(|| self.title()))
    }

    fn engaged(&self) -> bool {
        self.outcome.is_none()
    }

    fn run(&mut self, event: run::Event, ctx: &mut Ctx) -> Flow {
        // It holds its lock before it tells anything, by which `Check` sees it.
        if self.job.op.operation.sudo && !std::mem::replace(&mut self.begun, true) {
            ctx.announce();
        }
        if let Some(run) = self.run.as_mut() {
            run.on_event(event);
        }
        self.follow();
        self.question.set(self.prompt().cloned());
        Flow::Stay
    }

    /// In the terminal pasted text goes to the program as a whole. Under the question to stop it
    /// goes nowhere, as it answers neither.
    fn paste(&mut self, text: &str, _: &mut Ctx) -> bool {
        if self.cancel.is_some() {
            return true;
        }
        let terminal = self.terminal();
        match self.run.as_mut() {
            Some(run) if terminal && self.outcome.is_none() => {
                run.paste(text);
                true
            }
            _ => false,
        }
    }

    fn unannounced(&self) -> bool {
        self.run.is_some() && self.outcome.is_none()
    }

    /// What the run answers by itself is still answered. A question for the person stops it, as
    /// nobody is left to answer, and it would hold shutdown off for good.
    fn unattended(&mut self, ctx: &mut Ctx) -> Option<(String, String)> {
        if self.outcome.is_some() {
            return None;
        }
        self.tick(ctx);
        if let Some((result, _)) = &self.outcome {
            let failure = result.as_ref().err()?;
            let (title, why) = match self.unanswered.take() {
                Some(question) => {
                    let title = self.job.op.title();
                    (tf("{title} stopped", &[("title", &title)]), question)
                }
                // What the person ended is no news.
                None if self.halted(failure).is_some() => return None,
                None => (failure.headline(), failure.explanation()),
            };
            return Some((title, format!("{why}\n{}", logged()).trim_start().into()));
        }
        let question = self.question();
        let run = self.run.as_mut()?;
        if !run.stopping() && run.stuck() {
            crate::warn!(
                "{}: stopped at a question nobody is left to answer",
                self.job.op
            );
            run.stop();
            self.unanswered = question;
        }
        None
    }

    fn tick(&mut self, ctx: &mut Ctx) -> Flow {
        if self.outcome.is_some() {
            return Flow::Stay;
        }
        let Some(run) = self.run.as_mut() else {
            return Flow::Stay;
        };
        run.tick();
        if let Some(result) = run.result() {
            let halted = result.as_ref().err().and_then(|f| run.halted(f));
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
            ctx.changed(self.job.op.operation.changes);
            ctx.announce();
        }
        self.follow();
        self.question.set(self.prompt().cloned());
        Flow::Stay
    }

    /// The terminal takes every key, the compact view only in the box of a question in words.
    fn typing(&self) -> bool {
        self.outcome.is_none()
            && (self.terminal()
                || matches!(self.prompt(), Some(Prompt::Password | Prompt::Text { .. })))
    }

    /// Sent as an arrow, the wheel would type into the program.
    fn wheel(&self) -> bool {
        self.outcome.is_none() && (self.terminal() || self.handed())
    }

    fn animating(&self, ctx: &Ctx) -> bool {
        self.outcome.is_none()
            || !self.settled()
            || ctx.busy()
            || self.job.op == ops::system::REBOOT
    }

    /// Done, the page the action was chosen on has nothing left to show. After a failure it
    /// stays for another try.
    fn closes_below(&self) -> bool {
        matches!(self.outcome, Some((Ok(()), _)))
    }
}

/// Leaves the finished run for a page as back leaves it, or opens the pages of a setting above it.
pub(super) fn replace_with(target: Target, ctx: &mut Ctx) -> Flow {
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
            Job::new(ops::repair::REINSTALL, packages.clone()).confirm(text.clone()),
            ctx,
        ))
    })
    .icon(icon::REPAIR)
}

/// What a run left that keeps the system from starting, and what brings it back.
pub(super) fn kernel_missing(ctx: &Ctx) -> Option<(Block, Act)> {
    home::visible(Target::Kernel, ctx).then(|| {
        let why = t("The kernel is missing. Reinstall it before a restart.");
        let act = Act::new(Target::Kernel.label(), |ctx: &mut Ctx| {
            replace_with(Target::Kernel, ctx)
        });
        let act = act.icon(Target::Kernel.icon()).does(Does::Open);
        (Block::Text(why.into(), Tone::Error), act)
    })
}

/// What the system asks for after a run, read from it anew: a kernel, a restart, configuration updates,
/// failed services, a clean-up worth doing, further updates. What the run just did is left out.
pub(super) fn next_steps(done: Op, ctx: &Ctx) -> Vec<Act> {
    let s = &ctx.shared;
    let mut acts = Vec::new();
    let mut step = |target: Target, (note, tone): (String, Tone)| {
        acts.push(
            Act::new(target.label(), move |ctx: &mut Ctx| {
                replace_with(target, ctx)
            })
            .icon(target.icon())
            .note(note, tone)
            .does(Does::Open),
        );
    };
    if home::visible(Target::Kernel, ctx) {
        step(Target::Kernel, Target::Kernel.attention(1));
    }
    if home::visible(Target::Reboot, ctx) {
        step(Target::Reboot, (t("new kernel").into(), Tone::Warn));
    }
    if let Some(files) = s.pacnew.ready().filter(|f| !f.is_empty()) {
        step(Target::Pacnew, Target::Pacnew.attention(files.len()));
    }
    if let Some(n) = s
        .services
        .ready()
        .map(|all| all.iter().filter(|x| x.failed()).count())
        .filter(|n| *n > 0)
    {
        step(Target::Services, Target::Services.attention(n));
    }
    if done != ops::cleanup::RUN
        && let Some((plan, _)) = s.cleanup.ready()
        && let frees = super::cleanup::frees(plan, ctx)
        && (frees >= CLEANUP_WORTH
            || ctx.settings.cleans(Part::Orphans) && !plan.orphans.is_empty())
    {
        step(
            Target::Cleanup,
            (crate::data::format_size(frees), Tone::Muted),
        );
    }
    // The list is read anew behind the result: after a run that updated it is the one before.
    if ![ops::upgrade::RUN, ops::repair::RUN].contains(&done)
        && let Some(list) = s
            .updates
            .ready()
            .map(|p| &p.updates)
            .filter(|u| !u.is_empty())
    {
        step(Target::Upgrade, Target::Upgrade.attention(list.len()));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::system::System;
    use crate::ui::Loaded;

    #[test]
    fn only_a_live_program_takes_the_mouse_from_the_terminal() {
        let mut page = RunPage::new(Job::new(ops::system::VALIDATE, Vec::new()));
        assert!(!page.wheel());
        page.details = true;
        assert!(page.wheel());
        page.outcome = Some((Ok(()), Instant::now()));
        assert!(!page.wheel());
    }

    #[test]
    fn the_password_page_moves_only_while_a_program_checks() {
        let ctx = Ctx::detached();
        let op = ops::system::VALIDATE;
        let mut page = PasswordPage::new(Job::new(op, Vec::new()));
        // The question stands and waits for the person.
        page.needed = true;
        assert!(!page.animating(&ctx));
        page.auth = Some(Run::standing_in(op, "exit 0", |_| {}));
        assert!(page.animating(&ctx));
    }

    #[test]
    fn a_kernel_a_stop_left_out_comes_before_another_try() {
        let stopped = |run: &Run| run.tail(1) == ["up"];
        let (mut page, mut ctx, events) = page_on("echo up; read -r x", stopped);
        page.run.as_mut().unwrap().stop();
        while page.outcome.is_none() {
            let event = events.recv_timeout(Duration::from_secs(20)).ok();
            event.into_iter().for_each(|e| drop(page.run(e, &mut ctx)));
            page.tick(&mut ctx);
        }
        std::thread::sleep(SETTLE);
        ctx.reload = None;
        let offers = |page: &mut RunPage, ctx: &mut Ctx, missing| {
            ctx.shared.system = Loaded::Ready(System {
                reboot: !missing,
                kernel_missing: missing,
                ..System::default()
            });
            let next = next_steps(ops::upgrade::RUN, ctx).len();
            (ctx.shown(page), next)
        };
        let (shown, next) = offers(&mut page, &mut ctx, true);
        let at = |text: &str| {
            shown
                .find(text)
                .unwrap_or_else(|| panic!("{text}: {shown}"))
        };
        assert!(at("The kernel is missing.") < at("Reinstall kernel"));
        assert!(at("Reinstall kernel") < at("Try again"));
        assert_eq!(next, 1);
        let (shown, next) = offers(&mut page, &mut ctx, false);
        assert!(!shown.contains("kernel"), "{shown}");
        assert_eq!(next, 1);
    }

    #[test]
    fn a_run_reloads_what_it_changes_however_it_ends() {
        let op = ops::services::USER;
        for code in [0, 1] {
            let mut ctx = Ctx::detached();
            let (tx, events) = std::sync::mpsc::channel();
            let sink = move |event| drop(tx.send(event));
            let mut page = RunPage::new(Job::new(op, Vec::new()));
            page.run = Some(Run::standing_in(op, &format!("exit {code}"), sink));
            let since = Instant::now();
            while page.outcome.is_none() {
                assert!(since.elapsed() < Duration::from_secs(20));
                if let Ok(event) = events.recv_timeout(Duration::from_millis(10)) {
                    page.run(event, &mut ctx);
                }
                page.tick(&mut ctx);
            }
            let ended = page.outcome.as_ref().map(|(result, _)| result.is_ok());
            assert_eq!(ended, Some(code == 0));
            assert_eq!(ctx.reload.as_deref(), Some(op.operation.changes));
            assert_ne!(op.operation.changes, ops::Reading::ALL);
        }
    }

    type Events = std::sync::mpsc::Receiver<run::Event>;

    /// A page on a run of `script`, once that `is` as awaited.
    fn page_on(script: &str, is: impl Fn(&Run) -> bool) -> (RunPage, Ctx, Events) {
        let mut ctx = Ctx::detached();
        let (tx, events) = std::sync::mpsc::channel();
        let sink = move |event| drop(tx.send(event));
        let mut page = RunPage::new(Job::new(ops::services::USER, Vec::new()));
        page.run = Some(Run::standing_in(ops::services::USER, script, sink));
        let since = Instant::now();
        while !page.run.as_ref().is_some_and(&is) {
            assert!(since.elapsed() < Duration::from_secs(20));
            if let Ok(event) = events.recv_timeout(Duration::from_millis(10)) {
                page.run(event, &mut ctx);
            }
            page.tick(&mut ctx);
        }
        (page, ctx, events)
    }

    #[test]
    fn closing_the_window_leaves_a_run_unless_it_asks() {
        let quits = |page: &mut RunPage, ctx: &mut Ctx| {
            let quits = matches!(page.close(ctx), Flow::Quit);
            assert_ne!(quits, page.cancel.is_some());
            quits
        };
        let up = |run: &Run| run.tail(1) == ["up"];
        let (mut page, mut ctx, _events) = page_on("echo up; read -r x", up);
        assert!(quits(&mut page, &mut ctx) && !page.stopping());
        assert_eq!(page.question(), None);
        page.key(Key::Ctrl('c'), &mut ctx);
        assert!(page.cancel.take().is_some());

        for (script, asks) in [
            ("read -r -p ':: Import it? [Y/n] ' x", "Import it?"),
            ("read -r -p 'Which one, then? ' x", "Which one, then?"),
        ] {
            let (mut page, mut ctx, _events) = page_on(script, Run::asks);
            assert_eq!(page.question().as_deref(), Some(asks));
            assert!(!quits(&mut page, &mut ctx), "{script}");
            // The person said that it ends.
            page.cancel = None;
            page.run.as_mut().unwrap().stop();
            assert_eq!(page.question(), None);
            assert!(quits(&mut page, &mut ctx), "{script}");
        }
    }

    /// Nobody can answer any more, and the run would wait for ever.
    #[test]
    fn a_question_after_the_window_closed_ends_the_run() {
        let ask = "/usr/bin/sleep 0.2; read -r -p ':: Import it? [Y/n] ' x";
        let (mut page, mut ctx, events) = page_on(ask, |_| true);
        assert!(matches!(page.close(&mut ctx), Flow::Quit));
        assert_eq!(page.unattended(&mut ctx), None);
        assert!(!page.stopping());
        let told = left(&mut page, &mut ctx, &events);
        assert!(page.stopping());
        let [(title, text)] = &told[..] else {
            panic!("{told:?}");
        };
        assert_eq!(*title, format!("{} stopped", page.job.op.title()));
        assert!(text.starts_with("Import it?\nLog: "), "{text}");
    }

    /// What the person is told of a run left alone, until it ended.
    fn left(page: &mut RunPage, ctx: &mut Ctx, events: &Events) -> Vec<(String, String)> {
        let since = Instant::now();
        let mut told = Vec::new();
        while page.unannounced() {
            assert!(since.elapsed() < Duration::from_secs(20));
            if let Ok(event) = events.recv_timeout(Duration::from_millis(10)) {
                page.run(event, ctx);
            }
            told.extend(page.unattended(ctx));
        }
        told.extend(page.unattended(ctx));
        told
    }

    #[test]
    fn only_a_failure_is_told_once_the_window_closed() {
        let failed = format!("{} failed", ops::services::USER.title());
        for (script, title) in [
            ("exit 0", None),
            ("exit 1", Some(&*failed)),
            (
                "echo 'Could not resolve host: x'; exit 1",
                Some("No internet connection"),
            ),
        ] {
            let (mut page, mut ctx, events) = page_on(script, |_| true);
            let told = left(&mut page, &mut ctx, &events);
            let titles: Vec<&str> = told.iter().map(|(title, _)| &**title).collect();
            assert_eq!(titles, Vec::from_iter(title), "{script}");
            assert!(
                told.iter().all(|(_, text)| text.contains("Log: ")),
                "{told:?}"
            );
        }
        // The person stopped it, then left.
        let (mut page, mut ctx, events) =
            page_on("echo up; read -r x", |run| run.tail(1) == ["up"]);
        page.run.as_mut().unwrap().stop();
        assert_eq!(left(&mut page, &mut ctx, &events), []);
    }

    #[test]
    fn a_warning_stands_whole_in_the_narrowest_window() {
        let ctx = Ctx::detached();
        let area = Rect::new(0, 0, 40, 12);
        let mut buf = Buffer::empty(area);
        let warning = "Das System startet danach womöglich nicht mehr.";
        NoYes::default().ask(area, &mut buf, "Stop?", (warning, Tone::Error), &ctx);
        let shown: String = buf.content().iter().map(|cell| cell.symbol()).collect();
        for part in warning.split(' ') {
            assert!(shown.contains(part), "{part}: {shown}");
        }
    }

    #[test]
    fn a_stop_at_the_question_of_sudo_tells_how_it_ends() {
        let _alone = run::sudo::alone();
        let mut ctx = Ctx::detached();
        let (run, events) = Run::asked_again();
        let mut page = RunPage::new(Job::new(ops::system::VALIDATE, Vec::new()));
        page.run = Some(run);
        assert!(matches!(page.key(Key::Esc, &mut ctx), Flow::Stay));
        let shown = ctx.shown(&mut page);
        if let Some(run) = &page.run {
            run.interrupt();
        }
        events.iter().for_each(drop);
        run::sudo::forget();
        assert!(shown.contains("Ends it immediately."), "{shown}");
    }
}
