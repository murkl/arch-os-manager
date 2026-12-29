//! A run another program started through the connector, as it goes on there: shown, answered and
//! stopped here, and left without an effect on it.

use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::DetailPage;
use super::run::{Now, SETTLE, next_steps, replace_with, unfinished};
use crate::connector::client::{self, Kind, State};
use crate::i18n::t;
use crate::run::Prompt;
use crate::target::Target;
use crate::ui::draw::{cut, put, waiting};
use crate::ui::fetch::{Task, serial};
use crate::ui::widgets::detail::{Act, Block, Detail, done};
use crate::ui::widgets::list::{Lead, NoYes, Picked};
use crate::ui::widgets::question::{Question, Shows};
use crate::ui::{Ctx, Does, Flow, Key, Nav, Page, Tone, icon};

/// How often the output is read while it shows.
const AGAIN: Duration = Duration::from_secs(1);

pub struct FollowPage {
    run: client::Run,
    question: Question,
    /// The question answered last, over for this page before the service says so.
    answered: Option<u32>,
    /// Whether that answer arrived, once it is known.
    answering: Option<Task<bool>>,
    /// The question whether to stop the run, while it is asked.
    cancel: Option<NoYes>,
    details: bool,
    output: Vec<String>,
    reading: Option<Task<Option<Vec<String>>>>,
    read: Option<Instant>,
    ended: Option<Instant>,
    /// Its failure showed here.
    seen: bool,
    result: Detail,
}

impl FollowPage {
    pub fn new(run: client::Run) -> FollowPage {
        let mut page = FollowPage {
            run,
            question: Question::default(),
            answered: None,
            answering: None,
            cancel: None,
            details: false,
            output: Vec::new(),
            reading: None,
            read: None,
            ended: None,
            seen: false,
            result: Detail::default(),
        };
        page.question.set(page.prompt());
        page
    }

    fn open(&self) -> Option<&client::Question> {
        let question = self.run.question.as_ref();
        question.filter(|q| self.answered != Some(q.id))
    }

    /// The open question in the terms of a run here.
    fn prompt(&self) -> Option<Prompt> {
        let asked = self.open()?;
        let question = asked.text.clone();
        Some(match &asked.kind {
            Kind::Password { .. } => Prompt::Password,
            Kind::Confirm { default } => Prompt::YesNo {
                question,
                yes: default == "y",
            },
            Kind::Choice { default, options } => {
                let option = |o: &client::Choice| (o.value.clone(), o.label.clone());
                Prompt::Choice {
                    question,
                    options: options.iter().map(option).collect(),
                    default: default.clone(),
                }
            }
            Kind::Text => Prompt::Text { question },
        })
    }

    fn take(&mut self, run: client::Run) {
        let id = |run: &client::Run| run.question.as_ref().map(|q| q.id);
        // Asked anew in the same words, it is another question.
        if id(&run) != id(&self.run) {
            self.question.set(None);
        }
        self.run = run;
        self.question.set(self.prompt());
        if !self.run.going() && self.ended.is_none() {
            self.ended = Some(Instant::now());
            self.cancel = None;
            // The service leaves soon after the end, and its output with it.
            self.read = None;
        }
    }

    fn answer(&mut self, text: String) {
        let Some((id, secret)) = self
            .open()
            .map(|q| (q.id, matches!(q.kind, Kind::Password { .. })))
        else {
            return;
        };
        self.answered = Some(id);
        self.question.set(None);
        self.answering = Some(Task::serial(move || match secret {
            true => client::password(id, text),
            false => client::answer(id, &text),
        }));
    }

    /// Asks again where the answer did not arrive.
    fn look(&mut self) {
        let Some(arrived) = self.answering.as_mut().and_then(Task::take) else {
            return;
        };
        self.answering = None;
        if !arrived {
            self.answered = None;
            self.question.set(self.prompt());
        }
    }

    fn settled(&self) -> bool {
        self.ended.is_some_and(|at| at.elapsed() >= SETTLE)
    }

    /// Reads the output once at the end, and time and again while it shows.
    fn listen(&mut self, ctx: &Ctx) {
        let due = match self.ended {
            Some(_) => self.read.is_none(),
            None => self.details && self.read.is_none_or(|at| at.elapsed() >= AGAIN),
        };
        if due && self.reading.is_none() {
            self.read = Some(Instant::now());
            self.reading = Some(Task::start(ctx, client::output));
        }
    }

    fn draw_now(&self, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        let run = &self.run;
        let stopping = run.state == State::Stopping;
        let now = Now {
            title: &run.title,
            step: stopping.then(|| t("Stopping")).or(run.step.as_deref()),
            phase: run.phase.as_deref(),
            item: run.item.as_deref().unwrap_or_default(),
            done: run.done,
            total: run.total,
        };
        now.draw(area, buf, ctx);
    }

    /// The end of the output, as a terminal shows it.
    fn draw_output(&self, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        let s = &ctx.style;
        let from = self.output.len().saturating_sub(area.height.into());
        for (y, line) in (area.y..).zip(&self.output[from..]) {
            let line = cut(line, area.width.into(), s.glyphs.ellipsis);
            put(buf, area.x, y, &line, area.width, s.tone(Tone::Normal));
        }
    }

    fn draw_end(&mut self, area: Rect, buf: &mut Buffer, ctx: &Ctx) {
        self.seen = self.run.state == State::Failed;
        let run = &self.run;
        let headline = |word: &str| run.headline.clone().unwrap_or_else(|| word.into());
        let lead = |icon, tone, word| {
            let label = vec![(headline(word), Tone::Normal)];
            Block::Row(Lead::Icon(icon, tone), label, Vec::new())
        };
        let mut body = vec![match run.state {
            State::Done => done(headline(t("Done"))),
            State::Stopped => lead(icon::STOP, Tone::Muted, t("Stopped")),
            _ => lead(icon::FAILED, Tone::Error, t("Failed")),
        }];
        if let Some(why) = &run.explanation {
            body.push(Block::Text(why.clone(), Tone::Muted));
        }
        let mut acts = Vec::new();
        if let Some(op) = run.op().filter(|_| run.state == State::Done) {
            acts.extend(next_steps(op, ctx));
        } else if let Some((why, act)) = unfinished(ctx) {
            body.push(why);
            acts.push(act);
        }
        if let Some(target) = run.page.as_deref().and_then(Target::from_id) {
            let go = move |ctx: &mut Ctx| replace_with(target, ctx);
            let act = Act::new(target.label(), go).icon(target.icon());
            acts.push(act.does(Does::Open));
        }
        if !self.output.is_empty() {
            let lines = self.output.iter().map(|l| (l.clone(), Tone::Normal));
            let lines: Vec<_> = lines.collect();
            let go = move |_: &mut Ctx| {
                let body = vec![Block::Code(lines.clone())];
                Flow::Push(Box::new(DetailPage::new(t("Output"), body, Vec::new())))
            };
            let act = Act::new(t("Output"), go).icon(icon::COMMAND);
            acts.push(act.does(Does::Open));
        }
        let back = Act::new(t("Back"), |_| Flow::Pop).icon(icon::BACK);
        acts.push(back.does(Does::Back));
        self.result.set(body, acts);
        self.result.draw(area, buf, ctx);
    }
}

/// The service keeps a failure until somebody saw it. The page goes in many ways, by back, by
/// what follows and with the window.
impl Drop for FollowPage {
    fn drop(&mut self) {
        if self.seen {
            let id = self.run.id;
            serial(move || client::dismiss(id));
        }
    }
}

impl Page for FollowPage {
    fn title(&self) -> String {
        Target::Upgrade.label().into()
    }

    fn draw(&mut self, area: Rect, buf: &mut Buffer, ctx: &mut Ctx) {
        if self.ended.is_some() {
            match ctx.settling() {
                true => drop(waiting(buf, area, t("Reading the system"), None, None, ctx)),
                false => self.draw_end(area, buf, ctx),
            }
            return;
        }
        match self.details {
            true => self.draw_output(area, buf, ctx),
            false => self.draw_now(area, buf, ctx),
        }
        if let Some(asked) = self.open() {
            let (secret, rejected) = match asked.kind {
                Kind::Password { rejected } => (true, rejected),
                _ => (false, false),
            };
            // What says no more than the heading of the card is left out.
            let about = asked.text.clone();
            let about = Some(&*about).filter(|text| *text != Prompt::Password.friendly());
            let shows = Shows {
                hides: secret,
                rejected,
                about,
            };
            self.question.draw(area, buf, shows, ctx);
        }
        if let Some(answer) = self.cancel {
            let follows = match (&self.run.state, &self.run.risk) {
                (State::Starting, _) => (t("Ends it immediately."), Tone::Muted),
                (_, Some(risk)) => (&**risk, Tone::Error),
                _ => (t("Sends Ctrl+C."), Tone::Muted),
            };
            answer.ask(area, buf, t("Stop the operation?"), follows, ctx);
        }
    }

    fn hints(&self, ctx: &Ctx) -> Vec<(&'static str, Does)> {
        if self.cancel.is_some() {
            return NoYes::hints();
        }
        if self.ended.is_some() {
            return match self.settled() && !ctx.settling() {
                true => self.result.hints(),
                false => Vec::new(),
            };
        }
        let details = match self.details {
            true => Does::Compact,
            false => Does::Details,
        };
        let mut hints = self.question.hints();
        hints.extend([("esc", Does::Back), ("tab", details)]);
        if self.run.state != State::Stopping {
            hints.push(("ctrl+c", Does::Stop));
        }
        hints
    }

    fn key(&mut self, key: Key, ctx: &mut Ctx) -> Flow {
        if let Some(answer) = self.cancel.as_mut() {
            match answer.key(key) {
                Picked::Open(yes) => {
                    self.cancel = None;
                    if yes {
                        let id = self.run.id;
                        serial(move || client::stop(id));
                    }
                }
                Picked::Ignored if key.nav(false) == Some(Nav::Back) => self.cancel = None,
                _ => {}
            }
            return Flow::Stay;
        }
        if self.ended.is_some() {
            // What is offered waits until the system is read again, the way out does not.
            let leaves = matches!(key.nav(false), Some(Nav::Back | Nav::Quit));
            return match self.settled() && (leaves || !ctx.settling()) {
                true => self.result.key(key, ctx),
                false => Flow::Stay,
            };
        }
        match key {
            Key::Tab => self.details = !self.details,
            Key::Ctrl('c') if self.run.state == State::Stopping => return Flow::Ignored,
            Key::Ctrl('c') => self.cancel = Some(NoYes::default()),
            _ => match self.question.key(key) {
                Picked::Open(text) => self.answer(text),
                Picked::Used => {}
                Picked::Ignored => return Flow::Ignored,
            },
        }
        Flow::Stay
    }

    /// The run is another program's and goes on without this window.
    fn close(&mut self, _: &mut Ctx) -> Flow {
        Flow::Quit
    }

    fn done(&mut self, _: &mut Ctx) -> Flow {
        if let Some(output) = self.reading.as_mut().and_then(Task::take) {
            self.reading = None;
            // None where the service left: what was read before stays.
            self.output = output.unwrap_or(std::mem::take(&mut self.output));
        }
        Flow::Stay
    }

    fn tick(&mut self, ctx: &mut Ctx) -> Flow {
        match &ctx.followed {
            Some(run) if run.id == self.run.id && *run != self.run => self.take(run.clone()),
            Some(run) if run.id == self.run.id => {}
            // Taken back before it began, or its service is gone.
            _ if self.ended.is_none() => return Flow::Pop,
            _ => {}
        }
        self.look();
        self.listen(ctx);
        Flow::Stay
    }

    fn engaged(&self) -> bool {
        self.ended.is_none()
    }

    fn typing(&self) -> bool {
        self.cancel.is_none()
            && self.ended.is_none()
            && matches!(self.prompt(), Some(Prompt::Password | Prompt::Text { .. }))
    }

    fn animating(&self, ctx: &Ctx) -> bool {
        self.ended.is_none() || !self.settled() || ctx.busy()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::pages::upgrade;
    use serde_json::{Value, json};

    fn run(more: Value) -> client::Run {
        let mut run = json!({
            "id": 7, "operation": "upgrade run", "title": "Updating the system", "state": "running",
        });
        let more = more.as_object().unwrap().clone();
        run.as_object_mut().unwrap().extend(more);
        client::crossed(run).unwrap()
    }

    /// A page on the run, and the run as it goes on.
    fn followed(first: Value) -> (FollowPage, Ctx) {
        let mut ctx = Ctx::detached();
        ctx.followed = Some(run(first.clone()));
        (FollowPage::new(run(first)), ctx)
    }

    fn goes_on(page: &mut FollowPage, ctx: &mut Ctx, more: Value) -> String {
        ctx.followed = Some(run(more));
        assert!(matches!(page.tick(ctx), Flow::Stay));
        ctx.shown(page)
    }

    #[test]
    fn the_update_page_turns_into_the_run_while_one_goes_on() {
        let mut ctx = Ctx::detached();
        let mut page = upgrade::UpgradePage::new();
        assert!(matches!(page.tick(&mut ctx), Flow::Stay));
        for state in ["done", "failed", "stopped"] {
            ctx.followed = Some(run(json!({"state": state})));
            assert!(matches!(page.tick(&mut ctx), Flow::Stay), "{state}");
        }
        ctx.followed = Some(run(json!({"operation": "cleanup run"})));
        assert!(matches!(page.tick(&mut ctx), Flow::Stay));
        ctx.followed = Some(run(json!({})));
        assert!(matches!(page.tick(&mut ctx), Flow::Replace(_)));
    }

    #[test]
    fn it_shows_how_far_the_run_is_and_leaves_it_alone_on_the_way_back() {
        let (mut page, mut ctx) = followed(json!({"state": "starting"}));
        let going = json!({"step": "Official packages", "phase": "Installing", "item": "foo",
            "done": 3, "total": 12});
        let shown = goes_on(&mut page, &mut ctx, going);
        for text in ["Official packages", "Installing", "3 of 12 done", "foo"] {
            assert!(shown.contains(text), "{text}: {shown}");
        }
        assert!(matches!(page.key(Key::Esc, &mut ctx), Flow::Ignored));
        assert!(page.cancel.is_none());
        // The window closes at once, only ctrl+c is about the run.
        assert!(matches!(page.close(&mut ctx), Flow::Quit));
        assert!(page.cancel.is_none());
        page.key(Key::Ctrl('c'), &mut ctx);
        let shown = ctx.shown(&mut page);
        assert!(shown.contains("Stop the operation?") && shown.contains("Sends Ctrl+C."));
        // What the service says it risks.
        let shown = goes_on(&mut page, &mut ctx, json!({"risk": "Breaks it."}));
        assert!(shown.contains("Breaks it."), "{shown}");
    }

    #[test]
    fn a_question_is_answered_once_and_the_next_starts_empty() {
        let password = |id: u32, rejected: bool| {
            json!({"state": "starting", "question": {"id": id, "kind": "password",
                "text": "Updating the system: foo@1234567", "rejected": rejected}})
        };
        let (mut page, mut ctx) = followed(password(1, false));
        assert!(page.typing());
        assert!(ctx.shown(&mut page).contains("foo@1234567"));
        // Nothing typed is no answer, and a letter no command.
        page.key(Key::Enter, &mut ctx);
        assert!(ctx.shown(&mut page).contains("Password required."));
        page.key(Key::Char('q'), &mut ctx);
        // Another program was faster: what was typed goes to no other question.
        let shown = goes_on(&mut page, &mut ctx, password(2, true));
        assert!(shown.contains("Wrong password."), "{shown}");
        assert!(!shown.contains("Password required."), "{shown}");
        page.key(Key::Enter, &mut ctx);
        assert_eq!(page.answered, None);
        // Answered, it is over before the service says so.
        page.answered = Some(2);
        page.question.set(page.prompt());
        assert!(!page.typing() && !ctx.shown(&mut page).contains("foo@1234567"));
        let choice = json!({"question": {"id": 3, "kind": "choice", "text": "Which?",
            "default": "2", "options": [{"value": "1", "label": "jre"}, {"value": "2", "label": "jdk"}]}});
        assert!(goes_on(&mut page, &mut ctx, choice).contains("jdk"));
        for key in ['q', 'h']
            .map(Key::Char)
            .into_iter()
            .chain([Key::Backspace])
        {
            assert!(matches!(page.key(key, &mut ctx), Flow::Ignored), "{key:?}");
        }
        assert_eq!(page.question.key(Key::Enter), Picked::Open("2".into()));
        // Between the buttons it chooses, and does not leave.
        let confirm = json!({"question": {"id": 4, "kind": "confirm", "text": "Import it?",
            "default": "y"}});
        goes_on(&mut page, &mut ctx, confirm);
        assert!(matches!(page.key(Key::Char('h'), &mut ctx), Flow::Stay));
        assert!(matches!(page.key(Key::Backspace, &mut ctx), Flow::Ignored));
        assert_eq!(page.question.key(Key::Enter), Picked::Open("n".into()));
    }

    #[test]
    fn a_paste_does_not_answer_whether_to_stop() {
        let password = json!({"question": {"id": 1, "kind": "password", "text": "foo",
            "rejected": false}});
        let (mut page, mut ctx) = followed(password);
        page.key(Key::Ctrl('c'), &mut ctx);
        assert!(ctx.shown(&mut page).contains("Stop the operation?"));
        // As the app hands a paste on: typed where the page does not take it as a whole.
        if !page.paste("l", &mut ctx) && page.typing() {
            page.key(Key::Char('l'), &mut ctx);
        }
        assert_eq!(page.cancel, Some(NoYes::default()));
    }

    #[test]
    fn the_end_takes_no_key_while_the_system_is_read_again() {
        let (mut page, mut ctx) = followed(json!({}));
        goes_on(&mut page, &mut ctx, json!({"state": "done"}));
        page.ended = page.ended.map(|at| at - SETTLE);
        assert!(!page.hints(&ctx).is_empty());
        ctx.reload();
        assert!(page.hints(&ctx).is_empty());
        assert!(matches!(page.key(Key::Enter, &mut ctx), Flow::Stay));
        // Handed on, the app leaves the page or quits.
        for key in [Key::Esc, Key::Char('q'), Key::Ctrl('c')] {
            assert!(matches!(page.key(key, &mut ctx), Flow::Ignored), "{key:?}");
        }
    }

    #[test]
    fn its_end_stays_when_the_service_leaves_and_a_run_taken_back_closes_the_page() {
        let (mut page, mut ctx) = followed(json!({}));
        let end = json!({"state": "failed", "headline": "Package manager running",
            "explanation": "Try again later.", "page": "repair"});
        let shown = goes_on(&mut page, &mut ctx, end);
        for text in ["Package manager running", "Try again later.", "Repair"] {
            assert!(shown.contains(text), "{text}: {shown}");
        }
        assert!(page.seen);
        ctx.followed = None;
        assert!(matches!(page.tick(&mut ctx), Flow::Stay));

        let (mut page, mut ctx) = followed(json!({"state": "starting"}));
        ctx.followed = None;
        assert!(matches!(page.tick(&mut ctx), Flow::Pop));
        assert!(!page.seen);
        let (mut page, mut ctx) = followed(json!({}));
        goes_on(&mut page, &mut ctx, json!({"state": "done"}));
        assert!(!page.seen);
    }
}
