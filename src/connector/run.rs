//! The one run of the connector: who it waits for, what it does, how it ended.

use std::io::Read;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

use dbus::arg::AppendAll;
use dbus_crossroads::{Context, MethodErr};
use serde_json::{Value, json};

use super::read::{elsewhere, pins, runnable, settings};
use super::{busy, disabled, error, exceeded, failed, invalid, stale};
use crate::i18n::tf;
use crate::ops::{self, Op};
use crate::run::sudo::{self, Proof};
use crate::run::{Event, Failure, Phase, Prompt, Run};

/// How long the service stays after the last answer, so the next call starts the program as
/// installed.
const IDLE: Duration = Duration::from_secs(10);
/// How long a question waits for its answer. Left alone, it would hold shutdown and pacman's lock
/// off for good.
const PATIENCE: Duration = Duration::from_secs(600);
/// How long a password may take: it is typed already when its socket is asked for.
const TYPED: Duration = Duration::from_secs(10);
/// A password longer than this is none.
const LONGEST: usize = 1024;
/// How much of the text of a question the arguments of its run may fill, in bytes.
const SHOWN: usize = 200;
/// The lines of output a client gets.
const LINES: usize = 300;
/// The readings at once.
const READINGS: usize = 16;

/// Starts the program of a run, `Run::start` but for the tests.
pub type Launch =
    Box<dyn Fn(Op, &[String], Box<dyn Fn(Event) + Send + Sync>) -> Result<Run, Failure> + Send>;

/// What the threads tell the loop.
pub enum Msg {
    /// From the program with this number.
    Run(u32, Event),
    /// What came through a socket, by the number of the question and of the socket. None where it
    /// is no password.
    Password(u32, u32, Option<String>),
    /// A reading is done, with its answer.
    Read(Context),
    /// A run may start with these arguments, or may not.
    Ready(Context, Op, Result<Vec<String>, MethodErr>),
}

enum Stage {
    /// sudo is asked whether it goes, with the password where one was `given`.
    Proof {
        run: Run,
        given: bool,
    },
    /// The password is asked, again where the last one was none.
    Ask {
        rejected: bool,
    },
    Work(Run),
    Over {
        end: Value,
        output: Vec<String>,
    },
}

struct Job {
    id: u32,
    op: Op,
    args: Vec<String>,
    stage: Stage,
    /// Stopped at a question nobody answered.
    unanswered: bool,
}

struct Question {
    id: u32,
    asks: Value,
    since: Instant,
    /// How many sockets were handed out for it, and our end of the last one, which counts.
    sockets: u32,
    socket: Option<UnixStream>,
}

/// The run and what is under way beside it.
pub struct Engine {
    job: Option<Job>,
    question: Option<Question>,
    /// The number given last. They start at the unix time, so one of an earlier process is none
    /// of this one.
    last: u32,
    /// The number of the program whose events count.
    program: u32,
    readings: usize,
    /// The settings are read for a run.
    starting: bool,
    /// When a call, an answer or the end of a run was last.
    heard: Instant,
    /// The process was asked to end, or nobody finds this service any more: no new run.
    leaving: Arc<AtomicBool>,
    refusing: bool,
    tx: SyncSender<Msg>,
    launch: Launch,
    /// Whether the settings have the connector on, read anew for every call.
    enabled: fn() -> bool,
}

impl Engine {
    pub fn new(
        tx: SyncSender<Msg>,
        leaving: Arc<AtomicBool>,
        launch: Launch,
        enabled: fn() -> bool,
    ) -> Engine {
        Engine {
            job: None,
            question: None,
            last: jiff::Timestamp::now().as_second() as u32,
            program: 0,
            readings: 0,
            starting: false,
            heard: Instant::now(),
            leaving,
            refusing: false,
            tx,
            launch,
            enabled,
        }
    }

    /// Whether a client may read or start anything. A run that goes on is still answered.
    pub fn serves(&self) -> Result<(), MethodErr> {
        match (self.enabled)() {
            true => Ok(()),
            false => Err(disabled()),
        }
    }

    fn number(&mut self) -> u32 {
        self.last = self.last.wrapping_add(1);
        self.last
    }

    // /////////////////////////////////////////////////////////////////////////
    // LIFE
    // /////////////////////////////////////////////////////////////////////////

    pub fn heard(&mut self) {
        self.heard = Instant::now();
    }

    pub fn refuse(&mut self) {
        self.refusing = true;
    }

    fn leaving(&self) -> bool {
        self.leaving.load(Ordering::Relaxed)
    }

    /// A run is not over.
    pub fn busy(&self) -> bool {
        self.running().is_some()
    }

    /// The area of the run while it is not over.
    pub fn running(&self) -> Option<&'static str> {
        let job = self.job.as_ref();
        job.filter(|j| !matches!(j.stage, Stage::Over { .. }))
            .map(|j| j.op.area.name)
    }

    /// A client waits for an answer.
    pub fn owes(&self) -> bool {
        self.starting || self.readings > 0
    }

    /// Nothing is under way. Asked to end, it waits for its run only.
    pub fn free(&self) -> bool {
        !self.busy() && (self.leaving() || !self.owes())
    }

    /// Nothing is left to show either, and nothing happened for a while.
    pub fn idle(&self) -> bool {
        let failed = self.job.as_ref().is_some_and(
            |j| matches!(&j.stage, Stage::Over { end, .. } if end["state"] == "failed"),
        );
        self.free() && (self.leaving() || (!failed && self.heard.elapsed() >= IDLE))
    }

    // /////////////////////////////////////////////////////////////////////////
    // THREADS
    // /////////////////////////////////////////////////////////////////////////

    /// Works on an answer on a thread of its own. The service stays until it is there.
    fn aside(&self, ctx: Context, work: impl FnOnce(Context) -> Msg + Send + 'static) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work(ctx));
        });
    }

    pub fn read<T: AppendAll>(
        &mut self,
        mut ctx: Context,
        read: impl FnOnce() -> Result<T, MethodErr> + Send + 'static,
    ) -> Option<Context> {
        if let Err(e) = self.serves() {
            ctx.reply::<()>(Err(e));
            return Some(ctx);
        }
        if self.readings >= READINGS {
            let why = format!("{READINGS} readings are under way");
            ctx.reply::<()>(Err(exceeded(why)));
            return Some(ctx);
        }
        self.readings += 1;
        self.aside(ctx, move |mut ctx| {
            ctx.reply(read());
            Msg::Read(ctx)
        });
        None
    }

    /// Takes what a thread says, and hands back the answer that is ready with it.
    pub fn on(&mut self, msg: Msg) -> Option<Context> {
        match msg {
            Msg::Run(program, event) => {
                if program == self.program
                    && let Some(Stage::Proof { run, .. } | Stage::Work(run)) = self.stage()
                {
                    run.on_event(event);
                }
                None
            }
            Msg::Password(question, socket, text) => {
                if self.open(question).is_ok_and(|q| q.sockets == socket) {
                    self.typed(text);
                }
                None
            }
            Msg::Read(ctx) => {
                self.readings -= 1;
                self.heard();
                Some(ctx)
            }
            Msg::Ready(mut ctx, op, args) => {
                self.starting = false;
                self.heard();
                let run = args.and_then(|args| self.admits().map(|()| (self.begin(op, args),)));
                ctx.reply(run);
                Some(ctx)
            }
        }
    }

    // /////////////////////////////////////////////////////////////////////////
    // THE RUN
    // /////////////////////////////////////////////////////////////////////////

    /// Whether a run may start now.
    fn admits(&self) -> Result<(), MethodErr> {
        match self.busy() || self.starting || self.leaving() || self.refusing {
            true => Err(busy()),
            false => Ok(()),
        }
    }

    pub fn start(&mut self, mut ctx: Context, name: &str, args: Vec<String>) -> Option<Context> {
        let admitted = self.serves().and_then(|()| self.admits());
        let op = match admitted.and_then(|()| runnable(name, &args)) {
            Ok(op) => op,
            Err(e) => {
                ctx.reply::<()>(Err(e));
                return Some(ctx);
            }
        };
        let caller = ctx.message().sender();
        crate::info!("{op} asked for by {}", caller.as_deref().unwrap_or("?"));
        self.starting = true;
        self.aside(ctx, move |ctx| Msg::Ready(ctx, op, ready(op, args)));
        None
    }

    fn begin(&mut self, op: Op, args: Vec<String>) -> u32 {
        let id = self.number();
        let stage = match op.operation.sudo {
            true => self.proof(false),
            false => self.work(op, &args),
        };
        self.job = Some(Job {
            id,
            op,
            args,
            stage,
            unanswered: false,
        });
        id
    }

    /// Asks sudo whether it goes, with the password where one is `given`.
    fn proof(&mut self, given: bool) -> Stage {
        match self.launch(ops::system::VALIDATE, &[]) {
            Ok(run) => Stage::Proof { run, given },
            Err(f) => broken(f),
        }
    }

    fn work(&mut self, op: Op, args: &[String]) -> Stage {
        self.launch(op, args).map_or_else(broken, Stage::Work)
    }

    fn launch(&mut self, op: Op, args: &[String]) -> Result<Run, Failure> {
        self.program = self.number();
        let (program, tx) = (self.program, self.tx.clone());
        let sink = Box::new(move |event| {
            let _ = tx.send(Msg::Run(program, event));
        });
        (self.launch)(op, args, sink)
    }

    fn stage(&mut self) -> Option<&mut Stage> {
        self.job.as_mut().map(|j| &mut j.stage)
    }

    /// Goes on where a program ended, and sees to the open question.
    pub fn tick(&mut self) {
        if self.leaving() && matches!(self.stage(), Some(Stage::Proof { .. } | Stage::Ask { .. })) {
            self.clear();
        }
        let Some(mut job) = self.job.take() else {
            return;
        };
        let next = match &mut job.stage {
            Stage::Proof { run, given } => sudo::proof(run, *given).map(|proof| match proof {
                Proof::Given => self.work(job.op, &job.args),
                Proof::Asked(rejected) => Stage::Ask { rejected },
                Proof::Failed(f) => broken(f),
            }),
            Stage::Work(run) => {
                run.tick();
                run.result().map(|result| Stage::Over {
                    end: ended(run, result, job.unanswered),
                    output: run.tail(LINES),
                })
            }
            _ => None,
        };
        self.job = Some(job);
        if let Some(next) = next {
            self.enter(next);
        }
        self.look();
    }

    fn enter(&mut self, stage: Stage) {
        if let Stage::Over { .. } = &stage {
            sudo::forget();
            self.heard();
        }
        if let Some(job) = &mut self.job {
            job.stage = stage;
        }
    }

    /// Notes what the run asks now. The same question asked again is a new one.
    fn look(&mut self) {
        let asks = self.job.as_ref().and_then(asks);
        if asks.as_ref() != self.question.as_ref().map(|q| &q.asks) {
            self.question = asks.map(|asks| Question {
                id: self.number(),
                asks,
                since: Instant::now(),
                sockets: 0,
                socket: None,
            });
        }
        let waited = self.question.as_ref().map(|q| q.since.elapsed());
        if waited.is_some_and(|w| w >= PATIENCE || self.leaving()) {
            self.give_up();
        }
    }

    /// Ends a run at a question nobody answers.
    fn give_up(&mut self) {
        let unanswered = !self.leaving();
        let Some(job) = &mut self.job else {
            return;
        };
        crate::warn!("{}: stopped at a question nobody answers", job.op);
        self.question = None;
        match &mut job.stage {
            Stage::Work(run) => {
                job.unanswered = unanswered;
                return run.stop();
            }
            // The sudo that refused a password waits for the next.
            Stage::Proof { run, .. } => run.interrupt(),
            _ => {}
        }
        self.enter(Stage::Over {
            end: silence(),
            output: Vec::new(),
        });
    }

    fn clear(&mut self) {
        if let Some(Stage::Proof { run, .. }) = self.stage() {
            run.interrupt();
        }
        sudo::forget();
        (self.job, self.question) = (None, None);
    }

    // /////////////////////////////////////////////////////////////////////////
    // WHAT CLIENTS SEE AND SAY
    // /////////////////////////////////////////////////////////////////////////

    /// The run as clients see it, without keys for one that never was.
    pub fn view(&self) -> Value {
        let Some(job) = &self.job else {
            return json!({});
        };
        let mut view = match &job.stage {
            Stage::Proof { .. } | Stage::Ask { .. } => json!({"state": "starting"}),
            Stage::Work(run) => {
                let p = &run.progress;
                let count = |n: u32| (p.total > 0).then_some(n);
                json!({
                    "state": if run.stopping() { "stopping" } else { "running" },
                    "step": run.step,
                    "phase": p.phase.map(Phase::label),
                    "done": count(p.done),
                    "total": count(p.total),
                    "item": some(&p.item),
                    "risk": run.risk(),
                })
            }
            Stage::Over { end, .. } => end.clone(),
        };
        view["id"] = job.id.into();
        view["operation"] = job.op.to_string().into();
        view["title"] = job.op.title().into();
        if let Some(question) = &self.question {
            view["question"] = question.asks.clone();
            view["question"]["id"] = question.id.into();
        }
        view
    }

    /// The question while it is open. A run may be past it before the loop looks again.
    fn open(&mut self, id: u32) -> Result<&mut Question, MethodErr> {
        let asks = self.job.as_ref().and_then(asks);
        self.question
            .as_mut()
            .filter(|q| q.id == id && Some(&q.asks) == asks.as_ref())
            .ok_or_else(|| stale(format!("question {id} is not open")))
    }

    pub fn answer(&mut self, question: u32, text: &str) -> Result<(), MethodErr> {
        let asks = &self.open(question)?.asks;
        let offered = |v: &Value| v["value"] == text;
        let fits = match asks["kind"].as_str() {
            Some("confirm") => matches!(text, "y" | "n"),
            Some("choice") => {
                asks["default"] == text
                    || asks["options"]
                        .as_array()
                        .is_some_and(|all| all.iter().any(offered))
            }
            Some("text") => !text.contains(char::is_control),
            _ => return Err(invalid("a password goes through Password")),
        };
        if !fits {
            return Err(invalid(format!("no answer to question {question}")));
        }
        self.question = None;
        if let Some(Stage::Work(run)) = self.stage() {
            run.answer(text);
        }
        Ok(())
    }

    /// The end of a socket pair the client writes the password to.
    pub fn password(&mut self, question: u32) -> Result<UnixStream, MethodErr> {
        let open = self.open(question)?;
        if open.asks["kind"] != "password" {
            return Err(invalid(format!("question {question} asks no password")));
        }
        let none = |e| error(format!("{}.Error.Failed", super::NAME), e);
        let (ours, theirs) = UnixStream::pair().map_err(none)?;
        // Ends the reader of the one before, so calls without end pile up none.
        if let Some(before) = open.socket.replace(ours.try_clone().map_err(none)?) {
            let _ = before.shutdown(std::net::Shutdown::Both);
        }
        open.sockets += 1;
        let socket = open.sockets;
        // The first moment a secret can be here.
        sudo::guard();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Password(question, socket, typed(ours)));
        });
        Ok(theirs)
    }

    /// Passes a password on to who asked for it, and asks anew where it is none.
    fn typed(&mut self, text: Option<String>) {
        self.question = None;
        let stage = match (self.stage(), text) {
            (Some(Stage::Work(run) | Stage::Proof { run, .. }), text) => {
                // A terminal that echoes would show it in the output and the log.
                let text = text.filter(|_| run.refused() || run.hides());
                run.rejected = text.is_none();
                if let Some(text) = text {
                    run.answer(&text);
                    sudo::wipe(text);
                }
                return;
            }
            (_, Some(text)) => {
                sudo::set(text);
                self.proof(true)
            }
            (_, None) => Stage::Ask { rejected: true },
        };
        self.enter(stage);
    }

    fn named(&mut self, run: u32) -> Result<&mut Job, MethodErr> {
        self.job
            .as_mut()
            .filter(|j| j.id == run)
            .ok_or_else(|| stale(format!("run {run} is over")))
    }

    /// Interrupts the run, or takes it back where it has not begun.
    pub fn stop(&mut self, run: u32) -> Result<(), MethodErr> {
        match &mut self.named(run)?.stage {
            Stage::Work(run) => run.stop(),
            Stage::Over { .. } => return Err(stale(format!("run {run} is over"))),
            _ => self.clear(),
        }
        Ok(())
    }

    /// Puts away a run that ended.
    pub fn dismiss(&mut self, run: u32) -> Result<(), MethodErr> {
        match self.named(run)?.stage {
            Stage::Over { .. } => self.job = None,
            _ => return Err(busy()),
        }
        Ok(())
    }

    pub fn output(&self) -> Vec<String> {
        match self.job.as_ref().map(|j| &j.stage) {
            Some(Stage::Work(run)) => run.tail(LINES),
            Some(Stage::Over { output, .. }) => output.clone(),
            _ => Vec::new(),
        }
    }
}

/// The arguments a run gets, once no other program has one going on and the settings are read.
/// Where they want a review, a whole update leaves the AUR out.
fn ready(op: Op, mut args: Vec<String>) -> Result<Vec<String>, MethodErr> {
    if elsewhere().is_some() {
        return Err(busy());
    }
    let settings = settings();
    crate::run::configure_sources(&settings).map_err(|f| failed(&f))?;
    if op == ops::upgrade::RUN && args.is_empty() && settings.aur_review.unwrap_or(true) {
        args.push("--reviewed".into());
    }
    Ok(args)
}

/// The text up to the first line feed or the end, none where it is no password.
fn typed(mut socket: UnixStream) -> Option<String> {
    let (mut held, mut len, since) = ([0u8; LONGEST], 0, Instant::now());
    let end = loop {
        if let Some(at) = held[..len].iter().position(|b| *b == b'\n') {
            break Some(at);
        }
        let left = TYPED.saturating_sub(since.elapsed());
        // No time left is an error of its own, as is a buffer that is full.
        if len == LONGEST || socket.set_read_timeout(Some(left)).is_err() {
            break None;
        }
        match socket.read(&mut held[len..]) {
            Ok(0) => break Some(len),
            Ok(n) => len += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break None,
        }
    };
    let text = end
        .and_then(|end| std::str::from_utf8(&held[..end]).ok())
        .filter(|t| !t.is_empty() && !t.contains(char::is_control))
        .map(str::to_string);
    held.fill(0);
    std::hint::black_box(&held);
    text
}

/// What the run asks its person right now.
fn asks(job: &Job) -> Option<Value> {
    let password =
        |text: &str, rejected| json!({"kind": "password", "text": text, "rejected": rejected});
    let run = match &job.stage {
        Stage::Ask { rejected } => return Some(password(&purpose(job.op, &job.args), *rejected)),
        Stage::Proof { run, .. } if run.refused() => {
            return Some(password(&purpose(job.op, &job.args), true));
        }
        Stage::Work(run) if !run.stopping() => run,
        _ => return None,
    };
    let Some(prompt) = &run.prompt else {
        let line = run.waiting()?.trim();
        return Some(match run.hides() {
            true => password(line, run.rejected),
            false => json!({"kind": "text", "text": line}),
        });
    };
    let text = prompt.friendly();
    Some(match prompt {
        Prompt::Password => password(&text, run.rejected),
        Prompt::YesNo { yes, .. } => {
            json!({"kind": "confirm", "text": text, "default": if *yes { "y" } else { "n" }})
        }
        Prompt::Choice {
            options, default, ..
        } => {
            let option =
                |(value, label): &(String, String)| json!({"value": value, "label": label});
            let options: Vec<Value> = options.iter().map(option).collect();
            json!({"kind": "choice", "text": text, "default": default, "options": options})
        }
        Prompt::Text { .. } if run.hides() => password(&text, run.rejected),
        Prompt::Text { .. } => json!({"kind": "text", "text": text}),
    })
}

/// What the password before a run is for: its title, what it gets and the commit of each AUR
/// package, in one line that names how much is left out and shows what would hide or turn it.
fn purpose(op: Op, args: &[String]) -> String {
    let own = args.iter().skip(4 * pins(args).count());
    let own = own.filter(|arg| *arg != "--reviewed");
    // The comments of a mirror list would keep its servers out of sight.
    let sets = |line: &str| !line.is_empty() && !line.starts_with('#');
    let lines = own.flat_map(|arg| arg.lines());
    let lines = lines.filter(|line| op != ops::mirrors::SAVE || sets(line.trim_start()));
    let built = pins(args).map(|pin| format!("{}@{:.7}", pin[1], pin[2]));
    let built: Vec<String> = built.collect();
    let lines: Vec<&str> = lines.chain(built.iter().map(String::as_str)).collect();
    let readable = |c: char| match c {
        ' '..='~' => c.to_string(),
        '\u{c0}'..='\u{24f}' => c.to_string(),
        _ => format!("<U+{:04X}>", c as u32),
    };
    let all = lines.iter().map(|line| line.len() + 1).sum::<usize>() < SHOWN;
    let (mut shown, mut count) = (String::new(), 0);
    for line in &lines {
        // Where not all fit, one long line would keep those after it out of sight.
        let mut line: String = line.chars().map(readable).collect();
        if !all && line.chars().count() > SHOWN / 3 {
            line = line.chars().take(SHOWN / 3).chain(['…']).collect();
        }
        if shown.len() + line.len() >= SHOWN {
            continue;
        }
        shown = format!("{shown} {line}");
        count += 1;
    }
    if count < lines.len() {
        shown += &format!(" … (+{})", lines.len() - count);
    }
    match &*shown {
        "" => op.title().to_string(),
        shown => format!("{}:{shown}", op.title()),
    }
}

fn some(text: &str) -> Option<&str> {
    (!text.is_empty()).then_some(text)
}

/// The end of a run nobody answered, which stays until somebody saw it.
fn silence() -> Value {
    let minutes = PATIENCE.as_secs() / 60;
    let headline = tf("No answer within {n} minutes", &[("n", &minutes)]);
    json!({"state": "failed", "headline": headline})
}

/// The end of a run whose operation never ran.
fn broken(f: Failure) -> Stage {
    Stage::Over {
        end: failure(&f),
        output: f.tail,
    }
}

fn failure(f: &Failure) -> Value {
    crate::error!("{}: {}\n{}", f.op, f.headline(), f.detail);
    json!({
        "state": "failed",
        "headline": f.headline(),
        "explanation": some(&f.explanation()),
        "page": f.page,
    })
}

/// How a run ended, as clients see it.
fn ended(run: &Run, result: Result<(), Failure>, unanswered: bool) -> Value {
    let mut end = match result {
        Ok(()) => json!({"state": "done"}),
        Err(f) => match run.halted(&f) {
            Some(_) if unanswered => silence(),
            Some(word) => json!({"state": "stopped", "headline": word}),
            // Nothing broke, and what is left waits for its review.
            None if f.op == ops::upgrade::RUN && f.code == Some(ops::upgrade::LEFT_OUT) => json!({
                "state": "done",
                "headline": f.headline(),
                "explanation": some(&f.explanation()),
            }),
            None => failure(&f),
        },
    };
    if !run.found.is_empty() {
        end["found"] = json!(run.found);
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::MutexGuard;
    use std::sync::mpsc::{Receiver, sync_channel};

    /// An engine out of reach of the system, whose runs are scripts of the tests.
    struct Bench {
        engine: Engine,
        rx: Receiver<Msg>,
        _alone: MutexGuard<'static, ()>,
    }

    /// With `check` in place of `system validate` while no password is held. Of those held only
    /// `right` is taken, and `barred` is of a user sudo turns away.
    fn bench(check: &'static str, script: &'static str) -> Bench {
        let alone = sudo::alone();
        sudo::forget();
        let (tx, rx) = sync_channel(crate::run::QUEUE);
        let launch = Box::new(move |op: Op, _: &[String], sink| {
            let script = match (op == ops::system::VALIDATE, sudo::get()) {
                (false, _) => script,
                (true, None) => check,
                (true, Some(p)) if p == "right" => "exit 0",
                (true, Some(p)) if p == "barred" => {
                    "echo 'foo is not in the sudoers file.'; echo '\"Refused\"' >&3; exit 10"
                }
                (true, Some(_)) => "echo '\"Refused\"' >&3; exit 10",
            };
            Ok(Run::standing_in(op, script, sink))
        });
        Bench {
            engine: Engine::new(tx, Arc::default(), launch, || true),
            rx,
            _alone: alone,
        }
    }

    const ASKS: &str = "exit 10";

    impl Bench {
        fn begin(&mut self, op: Op, args: &[&str]) -> u32 {
            let args = args.iter().map(|a| a.to_string()).collect();
            self.engine.begin(op, args)
        }

        fn step(&mut self) {
            for msg in self.rx.try_iter().collect::<Vec<_>>() {
                self.engine.on(msg);
            }
            self.engine.tick();
        }

        /// Goes on until the run looks as awaited.
        fn until(&mut self, awaited: impl Fn(&Value) -> bool) -> Value {
            let since = Instant::now();
            loop {
                self.step();
                let view = self.engine.view();
                // Whatever a run shows, the client of the interface reads it.
                let read = crate::connector::client::crossed(view.clone());
                assert_eq!(
                    read.map(|run| json!(run.id)),
                    view.get("id").cloned(),
                    "{view}"
                );
                if awaited(&view) {
                    return view;
                }
                assert!(since.elapsed() < Duration::from_secs(20), "{view}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn ends(&mut self, state: &str) -> Value {
            self.until(|v| v["state"] == state)
        }

        /// The open question and its number, once it is another one than `last`.
        fn asked(&mut self, last: u32) -> (u32, Value) {
            let question = self.until(|v| {
                v["question"]["id"]
                    .as_u64()
                    .is_some_and(|id| id != u64::from(last))
            });
            let question = question["question"].clone();
            (question["id"].as_u64().unwrap() as u32, question)
        }

        fn type_in(&mut self, question: u32, text: &str) {
            let mut socket = self.engine.password(question).unwrap();
            socket.write_all(text.as_bytes()).unwrap();
        }
    }

    fn name(e: MethodErr) -> String {
        e.errorname().rsplit('.').next().unwrap().to_string()
    }

    #[test]
    fn a_password_is_asked_until_sudo_takes_it_and_forgotten_after_the_run() {
        let mut b = bench(ASKS, "[ -t 0 ] && echo '{\"Found\":\"foo\"}' >&3");
        let run = b.begin(
            ops::packages::REMOVE,
            &["--pin", "foo", "0", "", "foo\nbar"],
        );
        assert_eq!(b.engine.view()["state"], "starting");
        let (first, question) = b.asked(0);
        assert_eq!(question["kind"], "password");
        assert_eq!(question["rejected"], false);
        assert_eq!(
            question["text"],
            format!("{}: foo bar foo@0", ops::packages::REMOVE.title())
        );
        assert_eq!(
            name(b.engine.answer(first, "right").unwrap_err()),
            "InvalidArgs"
        );
        let mut last = first;
        // None, too long, no text, more than one line's worth, and one sudo refuses.
        for unfit in ["", "\n", "a\tb\n", &"x".repeat(LONGEST), "wrong\n"] {
            b.type_in(last, unfit);
            let (next, question) = b.asked(last);
            assert_eq!(question["rejected"], true, "{unfit:?}");
            assert_eq!(name(b.engine.password(last).unwrap_err()), "Stale");
            assert_eq!(sudo::get(), None);
            last = next;
        }
        // Only the last socket counts, and the ones before are read from no more.
        b.type_in(last, "wrong\n");
        let mut before = b.engine.password(last).unwrap();
        b.type_in(last, "right\nand more");
        let soon = Some(Duration::from_secs(20));
        before.set_read_timeout(soon).unwrap();
        assert_eq!(before.read(&mut [0]).ok(), Some(0));
        let end = b.ends("done");
        assert_eq!((&end["id"], &end["found"]), (&json!(run), &json!(["foo"])));
        assert_eq!(sudo::get(), None);
    }

    #[test]
    fn a_user_sudo_turns_away_is_told_so_and_not_asked_again() {
        let mut b = bench(ASKS, "exit 0");
        b.begin(ops::packages::REMOVE, &["foo"]);
        let (question, _) = b.asked(0);
        b.type_in(question, "barred\n");
        assert_eq!(b.ends("failed")["headline"], "User not in sudoers");
        assert_eq!(sudo::get(), None);
    }

    #[test]
    fn a_run_without_a_password_shows_its_steps_and_why_it_failed() {
        let seen = crate::files::testing::TestPath::new("seen");
        let script = format!(
            "echo '{{\"Step\":\"packages\"}}' >&3
            echo '( 3/12) installing foo...'
            until [ -e '{}' ]; do /usr/bin/sleep 0.02; done; echo last; exit 17",
            seen.display()
        );
        let mut b = bench("exit 0", script.leak());
        let run = b.begin(ops::upgrade::RUN, &["--reviewed"]);
        let view = b.until(|v| v["done"] == 3);
        assert_eq!(
            (&view["state"], &view["total"]),
            (&json!("running"), &json!(12))
        );
        assert_eq!(view["item"], "foo");
        assert_eq!(name(b.engine.dismiss(run).unwrap_err()), "Busy");
        assert_eq!(name(b.engine.admits().unwrap_err()), "Busy");
        std::fs::write(&*seen, "").unwrap();
        let end = b.ends("failed");
        assert_eq!(end["headline"], "Another update running");
        assert_eq!(end["explanation"], "Wait until it finishes.");
        assert!(end["done"].is_null() && end["question"].is_null());
        assert_eq!(b.engine.output().last().unwrap(), "last");
        assert!(b.engine.admits().is_ok());
        // It stays until somebody saw it.
        b.engine.heard = Instant::now().checked_sub(IDLE).unwrap();
        assert!(!b.engine.idle());
        assert_eq!(name(b.engine.stop(run).unwrap_err()), "Stale");
        assert_eq!(name(b.engine.dismiss(run - 1).unwrap_err()), "Stale");
        b.engine.dismiss(run).unwrap();
        assert_eq!(b.engine.view(), json!({}));
        assert!(b.engine.idle());
    }

    #[test]
    fn a_run_that_took_long_leaves_time_to_ask_for_its_output() {
        let mut b = bench("exit 0", "sleep 0.1; echo last");
        b.begin(ops::upgrade::RUN, &["--reviewed"]);
        b.engine.heard = Instant::now().checked_sub(IDLE).unwrap();
        b.ends("done");
        assert!(!b.engine.idle());
        assert_eq!(b.engine.output().last().unwrap(), "last");
    }

    #[test]
    fn a_password_whose_check_cannot_start_is_forgotten() {
        let mut b = bench(ASKS, "exit 0");
        b.begin(ops::upgrade::RUN, &["--reviewed"]);
        let (question, _) = b.asked(0);
        b.engine.launch = Box::new(|op, _, _| Err(Failure::new(op, "no process")));
        let socket = b.engine.password(question).unwrap();
        (&socket).write_all(b"right\n").unwrap();
        b.ends("failed");
        assert!(sudo::get().is_none());
    }

    #[test]
    fn a_question_takes_what_fits_it_once() {
        let script = "printf ':: foo and bar are in conflict. Remove bar? [y/N] '; read -r a
            printf ':: There are 2 providers available for java:\\n   1) jre  2) jdk\\n\\nEnter a number (default=1): '; read -r b
            printf 'Which one, then? '; read -r c
            echo \"$a $b $c.\"";
        let mut b = bench("exit 0", script);
        b.begin(ops::packages::INSTALL, &["repo", "foo"]);
        let (first, question) = b.asked(0);
        assert_eq!(
            (&question["kind"], &question["default"]),
            (&json!("confirm"), &json!("n"))
        );
        assert_eq!(
            name(b.engine.answer(first, "yes").unwrap_err()),
            "InvalidArgs"
        );
        assert_eq!(name(b.engine.password(first).unwrap_err()), "InvalidArgs");
        b.engine.answer(first, "y").unwrap();
        assert_eq!(name(b.engine.answer(first, "y").unwrap_err()), "Stale");
        let (second, question) = b.asked(first);
        assert_eq!(
            question["options"][1],
            json!({"value": "2", "label": "jdk"})
        );
        assert_eq!(
            name(b.engine.answer(second, "3").unwrap_err()),
            "InvalidArgs"
        );
        b.engine.answer(second, "2").unwrap();
        // In words not known, where the terminal shows what is typed.
        let (third, question) = b.asked(second);
        assert_eq!(
            (&question["kind"], &question["text"]),
            (&json!("text"), &json!("Which one, then?"))
        );
        assert_eq!(
            name(b.engine.answer(third, "a\rb").unwrap_err()),
            "InvalidArgs"
        );
        b.engine.answer(third, "that").unwrap();
        b.ends("done");
        assert_eq!(b.engine.output().last().unwrap(), "y 2 that.");
    }

    #[test]
    fn a_secret_asked_in_words_not_known_takes_the_socket() {
        let mut b = bench(
            "exit 0",
            "read -r -s -p 'Passphrase of the key: ' a; echo; echo ${#a}",
        );
        b.begin(ops::packages::INSTALL, &["aur", "foo"]);
        let (first, question) = b.asked(0);
        assert_eq!(
            (&question["kind"], &question["text"]),
            (&json!("password"), &json!("Passphrase of the key:"))
        );
        b.type_in(first, "\n");
        let (second, question) = b.asked(first);
        assert_eq!(question["rejected"], true);
        b.type_in(second, "open sesame\n");
        b.ends("done");
        assert_eq!(b.engine.output().last().unwrap(), "11");
    }

    #[test]
    fn a_secret_below_sudo_takes_the_socket_as_far_as_its_words_tell() {
        // sudo leaves the terminal raw for whatever it runs, which hides on one of its own.
        let hidden = "/usr/bin/stty raw -echo; printf 'Enter passphrase for key: '; /usr/bin/head -c 7 >/dev/null; exit 0";
        for (script, kind) in [
            (hidden, "password"),
            ("printf '==> PIN'; echo; read -r -s -p '==> ' a", "password"),
            (
                "/usr/bin/stty raw -echo; printf 'Enter a name: '; /usr/bin/head -c 7 >/dev/null; exit 0",
                "text",
            ),
        ] {
            let mut b = bench("exit 0", script);
            b.begin(ops::packages::REMOVE, &["foo"]);
            let (id, question) = b.asked(0);
            assert_eq!(question["kind"], kind, "{script}");
            match kind {
                "password" => b.type_in(id, "sesame\n"),
                _ => b.engine.answer(id, "sesame").unwrap(),
            }
            b.ends("done");
        }
    }

    #[test]
    fn the_password_question_says_what_it_leaves_out() {
        let said = |op, args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            purpose(op, &args)
        };
        let title = ops::packages::INSTALL.title();
        let commit = "6a21f0c9".repeat(5);
        let pins = ["--pin", "foo", &commit, "", "--pin", "a\nb", "é", ""];
        assert_eq!(
            said(
                ops::packages::INSTALL,
                &[&pins[..], &["aur", "foo"]].concat()
            ),
            format!("{title}: aur foo foo@6a21f0c a<U+000A>b@é")
        );
        let cut = said(ops::packages::INSTALL, &pins[..4].repeat(40));
        assert!(cut.ends_with(" foo@6a21f0c … (+24)"), "{cut}");
        let many = vec!["firefox"; 40];
        let cut = said(ops::packages::INSTALL, &many);
        assert!(cut.ends_with(" firefox … (+15)"), "{cut}");
        assert_eq!(
            said(ops::packages::INSTALL, &["a\u{202e}b\u{200b}\nü"]),
            format!("{title}: a<U+202E>b<U+200B> ü")
        );
        // What a list hides behind a comment is no server.
        let list = "# Germany\n\nServer = https://example.org/$repo\n";
        assert_eq!(
            said(ops::mirrors::SAVE, &[list]),
            format!(
                "{}: Server = https://example.org/$repo",
                ops::mirrors::SAVE.title()
            )
        );
        assert!(!said(ops::mirrors::SAVE, &["Server = a\n  # b\n"]).contains("# b"));
        assert!(said(ops::packages::INSTALL, &["# b"]).contains("# b"));
        let file = format!("https://example.org/{}-49.1-1.pkg.tar.zst", "a".repeat(100));
        assert!(said(ops::packages::DOWNGRADE, &[&file]).ends_with(&file));
        // A long line hides none of those after it.
        let long = format!("remove:{}", "x".repeat(SHOWN));
        let both = said(ops::packages::CHANGE, &[&long, "repo:foo"]);
        assert!(
            both.contains(": remove:x") && both.ends_with("x… repo:foo"),
            "{both}"
        );
        let crowd = [&long[..], &long, &long, &long, "repo:foo"];
        let both = said(ops::packages::CHANGE, &crowd);
        assert!(both.ends_with("x… repo:foo … (+2)"), "{both}");
    }

    #[test]
    fn a_password_never_goes_where_the_terminal_would_show_it() {
        // sudo's own question, while whatever asks leaves the echo on.
        let script = "read -r -p '[sudo] password (system-manager): ' a; echo \"got $a\"";
        let mut b = bench("exit 0", script);
        let run = b.begin(ops::packages::REMOVE, &["foo"]);
        let (first, question) = b.asked(0);
        assert_eq!(question["kind"], "password");
        b.type_in(first, "open sesame\n");
        let (_, question) = b.asked(first);
        assert_eq!(question["rejected"], true);
        b.engine.stop(run).unwrap();
        b.ends("stopped");
        assert!(!b.engine.output().join("\n").contains("sesame"));
    }

    #[test]
    fn a_stop_interrupts_the_script_and_takes_back_what_has_not_begun() {
        let mut b = bench(ASKS, "echo up; /usr/bin/sleep 30");
        let run = b.begin(ops::packages::REMOVE, &["foo"]);
        b.asked(0);
        b.engine.stop(run).unwrap();
        assert_eq!(b.engine.view(), json!({}));
        assert_eq!(name(b.engine.stop(run).unwrap_err()), "Stale");

        let run = b.begin(ops::services::USER, &["stop", "foo.service"]);
        // The interrupt is for the script, not for what starts it.
        while b.engine.output().is_empty() {
            b.until(|v| v["state"] == "running");
        }
        b.engine.stop(run).unwrap();
        assert_eq!(b.engine.view()["state"], "stopping");
        assert_eq!(b.ends("stopped")["headline"], "Stopped");
    }

    #[test]
    fn a_run_tells_what_a_stop_risks() {
        let mut b = bench(
            "exit 0",
            "echo ':: Processing package changes...'; echo up; /usr/bin/sleep 30",
        );
        let run = b.begin(ops::packages::REMOVE, &["foo"]);
        b.until(|v| v["risk"].is_string());
        b.engine.stop(run).unwrap();
        assert!(b.ends("stopped")["risk"].is_null());
    }

    #[test]
    fn a_question_nobody_answers_ends_the_run() {
        let mut b = bench(ASKS, "read -r -p ':: Import it? [Y/n] ' a");
        let late = |b: &mut Bench| {
            b.engine.question.as_mut().unwrap().since =
                Instant::now().checked_sub(PATIENCE).unwrap();
        };
        for (op, script_ran) in [(ops::packages::REMOVE, false), (ops::services::USER, true)] {
            b.begin(op, &["foo"]);
            b.asked(0);
            late(&mut b);
            assert_eq!(
                b.ends("failed")["headline"],
                "No answer within 10 minutes",
                "{op}"
            );
            assert_eq!(b.engine.output().is_empty(), !script_ran, "{op}");
        }
    }

    #[test]
    fn asked_to_end_it_waits_for_its_run_and_for_no_question() {
        let mut b = bench(
            ASKS,
            "/usr/bin/sleep 0.3; read -r -p ':: Import it? [Y/n] ' a",
        );
        b.begin(ops::services::USER, &["foo"]);
        b.engine.leaving.store(true, Ordering::Relaxed);
        b.step();
        assert!(!b.engine.idle());
        assert_eq!(name(b.engine.admits().unwrap_err()), "Busy");
        assert_eq!(b.ends("stopped")["headline"], "Stopped");
        assert!(b.engine.idle());

        b.engine.leaving.store(false, Ordering::Relaxed);
        b.begin(ops::packages::REMOVE, &["foo"]);
        b.asked(0);
        b.engine.leaving.store(true, Ordering::Relaxed);
        b.step();
        assert_eq!(b.engine.view(), json!({}));
    }
}
