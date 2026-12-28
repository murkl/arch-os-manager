//! One interactive run: its terminal, what it does, what it asks, how it ended.

use rustix::process::Signal;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::lines::Lines;
use super::session::{Event, Session};
use super::{Failure, Phase, Progress, Prompt, prompt, sudo};
use crate::i18n::t;
use crate::ops::{self, Op};

const KEEP: usize = 300;
/// How a line of verbose output names the next program, after its indent.
const TRACED: &str = "$ ";
/// Output can trail the exit by a moment. The result waits for it.
const SETTLE: Duration = Duration::from_millis(250);
/// Lines the terminal keeps above its screen.
const HISTORY: usize = 1000;
/// How long an unfinished line stands still before it counts as a question in unknown words.
/// Output pauses mid-line for a moment at most, a program waits for its answer far longer.
const QUIET: Duration = Duration::from_secs(1);
/// How long it stands still before it ends a run nobody watches.
const PATIENCE: Duration = Duration::from_secs(60);
/// How long a stop may take before it is repeated as an interrupt, and then as a hang-up.
const INSIST: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(10)];

pub struct Run {
    pub op: Op,
    session: Session,
    screen: vt100::Parser<Replies>,
    lines: Lines,
    recent: VecDeque<String>,
    pub progress: Progress,
    /// The sentence of the step the operation announced last.
    pub step: Option<String>,
    /// The program the operation started last, as it names it on fd 3.
    pub command: Option<String>,
    /// What the operation named as found, in order.
    pub found: Vec<String>,
    /// A question waiting for the person.
    pub prompt: Option<Prompt>,
    /// sudo refused the last password.
    pub rejected: bool,
    /// The person's password went to the sudo that still runs. The next program ends that.
    tried: bool,
    /// Verbose output: every prompt is typed.
    verbose: bool,
    /// The operation handed the terminal to the person, as for the AUR helper in verbose output,
    /// until it takes it back. Every prompt is typed meanwhile.
    pub handed: bool,
    /// The person said no to a question that defaults to yes, and which program got it, counted
    /// as they start. It then ends as if it failed, unless it goes on to ask again.
    declined: Option<usize>,
    program: usize,
    failed: Option<ops::Failed>,
    exit: Option<(i32, Instant)>,
    /// The unfinished line last answered, so it is answered once.
    answered: Option<String>,
    /// The passwords sudo was handed through its socket.
    given: usize,
    /// How often sudo asked for one, each time on a line of its own. Once more than it was
    /// handed, the person is asked.
    asks: usize,
    /// When output came last.
    heard: Instant,
    /// The unfinished line that asks in words not known here, until a line ends.
    asked: Option<String>,
    /// Since when it was asked to stop, and how often that was repeated.
    stopping: Option<(Instant, usize)>,
}

/// A side of the terminal, at least one cell.
fn cells(n: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(n).unwrap_or(std::num::NonZeroU16::MIN)
}

/// Answers what a program asks the terminal, as Neovim asks for the background to pick its own
/// and warns without the status after it. Without a colour, as on the console, none.
#[derive(Default)]
struct Replies {
    colours: [Option<[u8; 3]>; 2],
    out: Vec<u8>,
}

impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        match (i1, params, c) {
            (None, [[5]], 'n') => self.out.extend_from_slice(b"\x1b[0n"),
            (None, [[6]], 'n') => {
                let (row, col) = screen.cursor_position();
                let reply = format!("\x1b[{};{}R", row + 1, col + 1);
                self.out.extend_from_slice(reply.as_bytes());
            }
            _ => {}
        }
    }

    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        let slot = match params {
            [b"10", b"?"] => 0,
            [b"11", b"?"] => 1,
            _ => return,
        };
        if let Some([r, g, b]) = self.colours[slot] {
            let code = 10 + slot;
            let reply =
                format!("\x1b]{code};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x1b\\");
            self.out.extend_from_slice(reply.as_bytes());
        }
    }
}

impl Run {
    pub fn start(
        op: Op,
        args: &[String],
        size: (u16, u16),
        sink: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Run, Failure> {
        crate::info!("run {op} {args:?}");
        let session = Session::start(op, args, size, sink).map_err(|e| Failure::new(op, e))?;
        let mut run = Run::with(op, session, size);
        run.verbose = super::terminal();
        run.given = usize::from(run.session.holds());
        Ok(run)
    }

    /// A run of `script` in place of its own, for a test out of reach of the system.
    #[cfg(test)]
    pub fn standing_in(op: Op, script: &str, sink: impl Fn(Event) + Send + Sync + 'static) -> Run {
        let mut cmd = std::process::Command::new("/usr/bin/bash");
        cmd.args(["--noprofile", "--norc", "-c", script])
            .env_clear()
            .env("PATH", "");
        let session = Session::spawn_with(cmd, (24, 80), sink, Vec::new()).unwrap();
        Run::with(op, session, (24, 80))
    }

    fn with(op: Op, session: Session, size: (u16, u16)) -> Run {
        Run {
            op,
            session,
            screen: vt100::Parser::new_with_callbacks(
                cells(size.0),
                cells(size.1),
                HISTORY,
                Replies::default(),
            ),
            lines: Lines::default(),
            recent: VecDeque::new(),
            progress: Progress::default(),
            step: None,
            command: None,
            found: Vec::new(),
            prompt: None,
            rejected: false,
            tried: false,
            verbose: false,
            handed: false,
            declined: None,
            program: 0,
            failed: None,
            exit: None,
            answered: None,
            given: 0,
            asks: 0,
            heard: Instant::now(),
            asked: None,
            stopping: None,
        }
    }

    pub fn on_event(&mut self, event: Event) {
        match event {
            Event::Output(bytes) => {
                self.heard = Instant::now();
                self.screen.process(&bytes);
                let replies = std::mem::take(&mut self.screen.callbacks_mut().out);
                if !replies.is_empty() {
                    self.session.write(&replies);
                }
                let done = self.lines.feed(&bytes);
                // A finished line closes the question answered: the same may come again.
                if !done.is_empty() {
                    self.answered = None;
                    self.asked = None;
                }
                for line in done {
                    if self.verbose && line.trim_start().starts_with(TRACED) {
                        self.tried = false;
                        self.program += 1;
                        self.progress = Progress::default();
                    }
                    if line.contains(sudo::REJECTED) {
                        sudo::forget();
                        self.rejected = true;
                    }
                    if self.session.holds() && line.trim_end() == sudo::PROMPT.trim_end() {
                        self.asks += 1;
                    }
                    if prompt::declined(&line) {
                        self.declined = Some(self.program);
                    } else if self.declined == Some(self.program) && prompt::answered(&line) {
                        self.declined = None;
                    }
                    if !self.op.operation.private {
                        crate::log::write("OUT", &format!("{}| {line}", self.op));
                    }
                    self.progress.feed(&line);
                    if self.recent.len() == KEEP {
                        self.recent.pop_front();
                    }
                    self.recent.push_back(line);
                }
                self.check_prompt();
            }
            Event::Told(told) => match told {
                ops::Event::Step(key) => {
                    crate::info!("{}: step {key}", self.op);
                    let step = ops::text(self.op.operation.steps, &*key);
                    self.step = step.map(|s| t(s).to_string());
                }
                ops::Event::Program(command) => {
                    crate::log::write("RUN", &format!("{}| {command}", self.op));
                    self.trace(&command);
                    self.command = Some(command);
                    self.progress = Progress::default();
                    self.tried = false;
                    self.program += 1;
                }
                ops::Event::Terminal(handed) => self.handed = handed,
                ops::Event::Found(item) => self.found.push(item),
                ops::Event::Failed(failed) => drop(self.failed.get_or_insert(failed)),
                ops::Event::Refused => {
                    sudo::forget();
                    self.rejected = true;
                    self.session.release();
                }
                ops::Event::Settled => self.session.release(),
            },
            Event::Exit(code) => {
                crate::info!("{}: exit {code}", self.op);
                self.exit = Some((code, Instant::now()));
                self.prompt = None;
                self.handed = false;
                self.asked = None;
            }
        }
    }

    /// Looks at the unfinished line, on every tick too, since sudo silences echo just before asking
    /// and a question in unknown words shows only by standing still.
    pub fn check_prompt(&mut self) {
        if self.exit.is_some() {
            return;
        }
        let current = self.lines.current();
        // What the person types after it belongs to the question.
        if self.asked.as_ref().is_some_and(|q| !current.starts_with(q)) {
            self.asked = None;
        }
        // Its last blank may come after the answer went out.
        let asks = current.trim_end();
        if self.answered.as_deref().map(str::trim_end) == Some(asks) {
            return;
        }
        // sudo asks before it reads what its socket holds. Asking once more than it was handed,
        // it refused them all, whatever its words for that are.
        if self.session.holds() {
            if self.asks > self.given {
                sudo::forget();
                self.rejected = true;
                self.prompt = Some(Prompt::Password);
            }
            return;
        }
        // The last lines where they lie, not a copy at every chunk of output.
        let all = self.recent.make_contiguous();
        let recent = &all[all.len().saturating_sub(12)..];
        self.prompt = Prompt::detect(&current, recent);
        // A program on the whole screen, as an editor, asks in no line.
        if !self.screen.screen().alternate_screen()
            && self.prompt.is_none()
            && self.asked.is_none()
            && prompt::asks(&current)
            && self.heard.elapsed() >= QUIET
        {
            crate::info!("{}: waits on {}", self.op, loggable(self.op, &current));
            self.asked = Some(current.clone());
        }
        match &self.prompt {
            // Asked again right after an answer, sudo refused it, also where its words for
            // that are its own. The next program asking, as with `timestamp_timeout=0`,
            // refused nothing.
            Some(Prompt::Password)
                if self.tried
                    && recent
                        .iter()
                        .rev()
                        .take(3)
                        .any(|l| l.ends_with(sudo::PROMPT)) =>
            {
                sudo::forget();
                self.rejected = true;
            }
            Some(p) if !self.verbose && !self.handed => {
                if let Some(answer) = p.automatic() {
                    let to = loggable(self.op, &current);
                    crate::info!("{}: answered {answer:?} to {to}", self.op);
                    self.send(answer, current);
                }
            }
            _ => {}
        }
    }

    fn send(&mut self, text: &str, line: String) {
        self.session.write(text.as_bytes());
        self.session.write(b"\r");
        self.answered = Some(line);
        self.prompt = None;
        self.asked = None;
    }

    /// The person's answer to the open question.
    pub fn answer(&mut self, text: &str) {
        let line = self.lines.current();
        if self.prompt == Some(Prompt::Password) {
            // An empty one counts as a failed attempt towards the lock of pam_faillock. A
            // terminal that echoes would print it into the output and the log.
            let holds = self.session.holds();
            if text.is_empty() || !holds && self.session.echoes() {
                return;
            }
            sudo::set(text.to_string());
            self.rejected = false;
            if holds {
                self.session.hand(text);
                self.given += 1;
                self.prompt = None;
                return;
            }
            self.tried = true;
        } else {
            // Without the answer, as one the terminal hides is not for the log.
            let to = loggable(self.op, &line);
            crate::info!("{}: the person answered {to}", self.op);
            if text == "n" && matches!(self.prompt, Some(Prompt::YesNo { yes: true, .. })) {
                self.declined = Some(self.program);
            }
        }
        self.send(text, line);
    }

    /// Whether sudo waits for a password typed here. On the terminal it would show.
    pub fn refused(&self) -> bool {
        self.session.holds() && self.prompt == Some(Prompt::Password)
    }

    /// Whether the answer is for no eye. Below sudo the terminal is raw whatever is asked, so the
    /// words tell.
    pub fn hides(&self) -> bool {
        let line = self.lines.current().to_lowercase();
        let secret = |word: &str| ["password", "passphrase", "pin"].contains(&word);
        let named = || line.split(|c: char| !c.is_alphanumeric()).any(secret);
        self.session.hides() || (!self.session.echoes() && named())
    }

    /// Whether the person said no to a question that defaults to yes.
    pub fn declined(&self) -> bool {
        self.declined.is_some()
    }

    /// A question in words not known here waits on the terminal. On one shown anyway the person
    /// sees it.
    pub fn waiting(&self) -> Option<&str> {
        self.asked.as_deref().filter(|_| !self.verbose)
    }

    /// What passing time brings: a question that shows only by standing still, a stop to repeat.
    pub fn tick(&mut self) {
        self.check_prompt();
        if let Some((since, sent)) = self.stopping
            && INSIST
                .get(sent)
                .is_some_and(|after| since.elapsed() >= *after)
        {
            self.insist(sent == 1);
            self.stopping = Some((since, sent + 1));
        }
    }

    pub fn stop(&mut self) {
        // One that has ended keeps the end it came to.
        if self.stopping.is_none() && self.exit.is_none() {
            self.interrupt();
            self.stopping = Some((Instant::now(), 0));
        }
    }

    pub fn stopping(&self) -> bool {
        self.stopping.is_some()
    }

    /// What a stop now may leave behind. pacman then skips its last hooks, which put the kernel
    /// its first ones removed back into /boot.
    pub fn risk(&self) -> Option<&'static str> {
        let changes = [Phase::Install, Phase::Remove, Phase::Hooks];
        let changing = self.progress.phase.is_some_and(|p| changes.contains(&p));
        changing.then(|| t("The system may not start afterwards."))
    }

    /// A run that ended by the person: stopped, or canceled by a no, where the operation declares
    /// nothing of its own for that end.
    pub fn halted(&self, failure: &Failure) -> Option<&'static str> {
        if self.stopping() {
            return Some(t("Stopped"));
        }
        (self.declined() && failure.known.is_none()).then(|| t("Canceled"))
    }

    /// Keys typed into the details view go straight to the terminal, whose view comes back from
    /// the history.
    pub fn type_bytes(&mut self, bytes: &[u8]) {
        self.screen.screen_mut().set_scrollback(0);
        self.session.write(bytes);
    }

    /// Pasted text, as one.
    pub fn paste(&mut self, text: &str) {
        let text = pasted(text, self.screen.screen().bracketed_paste());
        self.type_bytes(text.as_bytes());
    }

    /// Moves the view up the history by `lines`, down where negative. Clamped to what it holds.
    pub fn scroll(&mut self, lines: isize) {
        let screen = self.screen.screen_mut();
        screen.set_scrollback(screen.scrollback().saturating_add_signed(lines));
    }

    /// How far up the history the view stands, and how far the history reaches.
    pub fn history(&mut self) -> (usize, usize) {
        let screen = self.screen.screen_mut();
        let at = screen.scrollback();
        screen.set_scrollback(usize::MAX);
        let reach = screen.scrollback();
        screen.set_scrollback(at);
        (at, reach)
    }

    /// Whether it stands at a question only the person answers, as last looked at.
    pub fn asks(&self) -> bool {
        self.exit.is_none() && (self.prompt.is_some() || self.asked.is_some())
    }

    /// As `asks`, where nobody is there to tell a question in unknown words from a build that says
    /// nothing in the middle of a line.
    pub fn stuck(&self) -> bool {
        self.asks() && (self.prompt.is_some() || self.heard.elapsed() >= PATIENCE)
    }

    pub fn interrupt(&self) {
        crate::info!("{}: interrupted", self.op);
        // Ended in any other way at its question, sudo counts one more failed attempt.
        if self.refused() {
            return self.session.signal(Signal::KILL);
        }
        // As a signal, since a typed ^C passes the operation by while sudo keeps the terminal raw.
        self.session.signal(Signal::INT);
        // For an editor that reads the interrupt as a key.
        if self.handed {
            self.session.signal(Signal::HUP);
        }
    }

    /// A stop that did not take, repeated as the signals pacman takes softly: the interrupt,
    /// then the hang-up. Not terminate, which pacman does not catch and which leaves its lock.
    pub fn insist(&self, hang_up: bool) {
        crate::info!("{}: stop repeated", self.op);
        self.session
            .signal(if hang_up { Signal::HUP } else { Signal::INT });
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        self.screen.screen_mut().set_size(cells(rows), cells(cols));
        self.session.resize(rows, cols);
    }

    /// Names `command` above its output after a blank line, as an operation does in verbose
    /// output, so the history holds every program and a scroll through it finds each at a glance.
    fn trace(&mut self, command: &str) {
        let gap = match self.screen.screen().cursor_position() {
            (0, 0) => "",
            (_, 0) => "\r\n",
            _ => "\r\n\r\n",
        };
        let text = format!("{gap}\x1b[1;36m$\x1b[0m \x1b[1m{command}\x1b[0m\r\n");
        self.screen.process(text.as_bytes());
    }

    /// Writes `line` under the output, a blank line between, bold in green or red.
    pub fn conclude(&mut self, line: &str, ok: bool) {
        let gap = match self.screen.screen().cursor_position() {
            (_, 0) => "\r\n",
            _ => "\r\n\r\n",
        };
        let colour = if ok { 32 } else { 31 };
        let text = format!("{gap}\x1b[1;{colour}m{line}\x1b[0m");
        self.screen.process(text.as_bytes());
    }

    /// The text and the background as the page draws them, which a program may ask for.
    pub fn colours(&mut self, text: Option<[u8; 3]>, background: Option<[u8; 3]>) {
        self.screen.callbacks_mut().colours = [text, background];
    }

    pub fn screen(&self) -> &vt100::Screen {
        self.screen.screen()
    }

    pub fn running(&self) -> bool {
        self.exit.is_none()
    }

    /// The last lines of its output, `lines` at most, and the unfinished one.
    pub fn tail(&self, lines: usize) -> Vec<String> {
        let first = self.recent.len().saturating_sub(lines);
        let mut tail: Vec<String> = self.recent.range(first..).cloned().collect();
        let current = self.lines.current();
        if !current.trim().is_empty() {
            tail.push(current);
        }
        tail
    }

    /// The outcome, once the run ended and its last output arrived.
    pub fn result(&self) -> Option<Result<(), Failure>> {
        let (code, at) = self.exit?;
        if at.elapsed() < SETTLE {
            return None;
        }
        // pacman takes a stop, leaves out what is to come and ends with 0.
        if code == 0 && !self.stopping() {
            return Some(Ok(()));
        }
        let mut failure =
            Failure::classify(self.op, Some(code), self.failed.as_ref(), self.tail(40));
        if self.declined.is_some()
            && let Some(text) = ops::text(self.op.area.declined, code)
        {
            failure.known = Some(text);
        }
        Some(Err(failure))
    }
}

/// Pasted text as a terminal hands it on: a line break as enter, no other control character,
/// marked as pasted where the program asks for that. Without escape no text ends the mark early.
fn pasted(text: &str, bracketed: bool) -> String {
    let text: String = text
        .replace("\r\n", "\r")
        .replace('\n', "\r")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\r' | '\t'))
        .collect();
    match bracketed {
        true => format!("\x1b[200~{text}\x1b[201~"),
        false => text,
    }
}

#[cfg(test)]
impl Run {
    /// A run sudo asks for another password, with what it tells from then on. Its program
    /// counts where a signal reaches it.
    pub fn asked_again() -> (Run, std::sync::mpsc::Receiver<Event>) {
        let mut cmd = std::process::Command::new("/usr/bin/bash");
        let script = r#"trap 'echo counted' INT TERM HUP EXIT
            echo "$0"; read -r first <&4; echo Sorry, try again.
            echo "$0"; read -r next <&4"#;
        cmd.args(["-c", script, sudo::PROMPT]).env_clear();
        let given = vec![sudo::holding("wrong").unwrap()];
        let (tx, events) = std::sync::mpsc::channel();
        let sink = move |event| drop(tx.send(event));
        let session = Session::spawn_with(cmd, (24, 80), sink, given).unwrap();
        let mut run = Run::with(crate::ops::system::VALIDATE, session, (24, 80));
        run.given = 1;
        while !run.refused() {
            run.on_event(events.recv_timeout(Duration::from_secs(10)).unwrap());
        }
        (run, events)
    }
}

/// An unfinished line as the log shows it.
fn loggable(op: Op, line: &str) -> String {
    if op.operation.private {
        "a private line".into()
    } else {
        format!("{line:?}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    #[test]
    fn the_sudo_that_refused_a_password_takes_the_next() {
        let _alone = sudo::alone();
        let mut cmd = std::process::Command::new("/usr/bin/bash");
        let script = r#"echo lecture; echo "$0"; sleep 0.3
            read -r first <&4; echo Sorry, try again.
            echo "$0"; read -r next <&4; echo '"Settled"' >&3
            read -r -d '' all <&5; echo "$first $next, ${all//$'\n'/ }""#;
        cmd.args(["-c", script, sudo::PROMPT]).env_clear();
        let given = [(); 2].map(|()| sudo::holding("wrong").unwrap());
        let (tx, events) = std::sync::mpsc::channel();
        let sink = move |event| drop(tx.send(event));
        let session = Session::spawn_with(cmd, (24, 80), sink, given.into()).unwrap();
        let mut run = Run::with(crate::ops::system::VALIDATE, session, (24, 80));
        run.given = 1;
        let mut asked = 0;
        while let Ok(event) = events.recv_timeout(Duration::from_secs(10)) {
            run.on_event(event);
            if run.refused() {
                asked += 1;
                assert!(run.rejected && run.asks == 2, "{:?}", run.recent);
                run.answer("right");
            }
        }
        sudo::forget();
        assert_eq!(asked, 1);
        assert!(!run.session.holds());
        let told = run.recent.iter().any(|l| l == "wrong right, wrong right");
        assert!(told, "{:?}", run.recent);
    }

    /// A run behind a sudo that prints the question it is given as it stands, and refuses in
    /// words of its own.
    #[test]
    fn the_person_is_asked_only_for_a_password_sudo_refused() {
        let _alone = sudo::alone();
        let mut cmd = std::process::Command::new("/usr/bin/bash");
        let script = r#"while printf '%s\n' "$0" && read -r word <&4; do
                if [ "$word" = right ]; then echo '"Settled"' >&3; exit 0; fi
                echo Wrong, again.
            done
            echo '"Refused"' >&3; exit 1"#;
        cmd.args(["-c", script, sudo::PROMPT]).env_clear();
        let given = vec![sudo::holding("wrong").unwrap()];
        let (tx, events) = std::sync::mpsc::channel();
        let sink = move |event| drop(tx.send(event));
        let session = Session::spawn_with(cmd, (24, 80), sink, given).unwrap();
        let mut run = Run::with(crate::ops::system::VALIDATE, session, (24, 80));
        run.given = 1;
        let (mut asked, mut stray) = (0, false);
        while let Ok(event) = events.recv_timeout(Duration::from_secs(5)) {
            run.on_event(event);
            run.check_prompt();
            stray |= run.prompt.is_some() && !run.session.holds();
            if run.refused() {
                asked += 1;
                run.answer("right");
            }
        }
        sudo::forget();
        assert_eq!((asked, stray), (1, false), "{:?}", run.recent);
        assert_eq!(run.exit.map(|(code, _)| code), Some(0));
    }

    #[test]
    fn a_check_left_at_its_question_ends_at_once() {
        let _alone = sudo::alone();
        let (mut run, events) = Run::asked_again();
        run.interrupt();
        while let Ok(event) = events.recv_timeout(Duration::from_secs(10)) {
            run.on_event(event);
        }
        sudo::forget();
        assert_eq!(run.exit.map(|(code, _)| code), Some(137));
        assert!(!run.recent.iter().any(|l| l.contains("counted")));
    }

    /// One test, as the log is one for the process.
    #[test]
    fn what_only_the_person_may_read_stays_out_of_the_log() {
        let log = crate::files::testing::TestPath::new("secret");
        crate::log::init(&log).unwrap();
        use std::sync::mpsc::RecvTimeoutError;
        let ran = |op, script: &str| {
            let mut cmd = std::process::Command::new("/usr/bin/bash");
            cmd.args(["-c", script]).env_clear();
            let (tx, events) = std::sync::mpsc::channel();
            let sink = move |event| drop(tx.send(event));
            let session = Session::spawn_with(cmd, (24, 80), sink, Vec::new()).unwrap();
            let mut run = Run::with(op, session, (24, 80));
            let started = Instant::now();
            // Output may still come after the exit, so the end is that of the channel.
            loop {
                assert!(started.elapsed() < Duration::from_secs(10));
                // Its ticks go on while the program is silent, as on the page.
                match events.recv_timeout(Duration::from_millis(100)) {
                    Ok(event) => run.on_event(event),
                    Err(RecvTimeoutError::Timeout) => run.check_prompt(),
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                if run.prompt.is_some() || run.asked.take().is_some() {
                    assert_eq!(run.hides(), run.prompt.is_some());
                    run.answer("open sesame");
                }
            }
            run.screen().contents()
        };
        let asks = "read -rsp '==> ' word; echo; echo ${#word} letters";
        ran(crate::ops::packages::INSTALL, asks);
        // A whole line, a question answered by itself and one the person answers.
        let merges = "echo root:hash; printf 'Proceed with installation? root:hash [Y/n] '; \
                      read -r; printf 'root:hash:'; read -r";
        assert!(ran(crate::ops::pacnew::MERGE, merges).contains("root:hash"));
        let logged = std::fs::read_to_string(&*log).unwrap();
        assert!(logged.contains("answered") && logged.contains("11 letters"));
        assert!(!logged.contains("open sesame"), "{logged}");
        assert!(!logged.contains("root:hash"), "{logged}");
    }

    fn run(script: &str) -> (Run, Receiver<Event>) {
        let (tx, rx) = channel();
        let sink = move |event| drop(tx.send(event));
        let run = Run::standing_in(crate::ops::services::USER, script, sink);
        (run, rx)
    }

    /// Takes what the script says until `done`.
    fn until(run: &mut Run, rx: &Receiver<Event>, done: impl Fn(&Run) -> bool) {
        let since = Instant::now();
        while !done(run) {
            assert!(
                since.elapsed() < Duration::from_secs(20),
                "{:?}",
                run.tail(9)
            );
            if let Ok(event) = rx.recv_timeout(Duration::from_millis(10)) {
                run.on_event(event);
            }
            run.tick();
        }
    }

    #[test]
    fn a_stop_that_does_not_take_is_repeated_and_then_hangs_up() {
        let (mut run, rx) = run(
            "trap 'echo interrupted' INT; trap 'echo gone; exit 3' HUP; echo up
            while :; do /usr/bin/sleep 0.1; done",
        );
        let said =
            |run: &Run, word: &str| run.tail(KEEP).iter().filter(|l| l.contains(word)).count();
        until(&mut run, &rx, |r| said(r, "up") == 1);
        run.stop();
        until(&mut run, &rx, |r| said(r, "interrupted") == 1);
        for after in INSIST {
            assert_eq!(said(&run, "gone"), 0);
            let (since, sent) = run.stopping.unwrap();
            run.stopping = Some((since.checked_sub(after).unwrap(), sent));
            let expected = sent + 2;
            until(&mut run, &rx, |r| {
                said(r, "interrupted") == expected || !r.running()
            });
        }
        until(&mut run, &rx, |r| r.result().is_some());
        let failure = run.result().unwrap().unwrap_err();
        assert_eq!(
            (failure.code, run.halted(&failure)),
            (Some(3), Some("Stopped"))
        );
        assert_eq!((said(&run, "interrupted"), said(&run, "gone")), (2, 1));
    }

    #[test]
    fn a_stopped_run_is_not_done_whatever_its_code_says() {
        let (mut run, rx) = run("trap 'exit 0' INT; echo up; while :; do /usr/bin/sleep 0.1; done");
        until(&mut run, &rx, |r| r.tail(KEEP).iter().any(|l| l == "up"));
        run.stop();
        until(&mut run, &rx, |r| r.result().is_some());
        let failure = run.result().unwrap().unwrap_err();
        assert_eq!(run.halted(&failure), Some("Stopped"));
        // One that came after the end changes nothing.
        let (mut run, rx) = run_to_its_end();
        run.stop();
        until(&mut run, &rx, |r| r.result().is_some());
        assert!(run.result().unwrap().is_ok());
    }

    #[test]
    fn a_stop_reaches_the_operation_behind_a_raw_terminal() {
        // As sudo sets it for its command, which alone would get a ^C typed.
        let (mut run, rx) = run(
            "/usr/bin/stty raw -echo; trap 'echo interrupted; exit 0' INT
            echo up; /usr/bin/head -c 1 >/dev/null; echo typed",
        );
        until(&mut run, &rx, |r| {
            r.tail(KEEP).iter().any(|l| l.contains("up"))
        });
        run.stop();
        until(&mut run, &rx, |r| r.result().is_some());
        let said = run.tail(KEEP).join(" ");
        assert!(
            said.contains("interrupted") && !said.contains("typed"),
            "{said}"
        );
    }

    fn run_to_its_end() -> (Run, Receiver<Event>) {
        let (mut run, rx) = run("");
        until(&mut run, &rx, |r| !r.running());
        (run, rx)
    }

    #[test]
    fn a_stop_is_a_risk_from_the_first_hook_to_the_end_of_pacman() {
        let (mut run, _rx) = run("");
        let mut risk = |line: &str| {
            run.on_event(Event::Output(format!("{line}\r\n").into_bytes()));
            run.risk().is_some()
        };
        for (line, risky) in [
            ("(1/3) checking package integrity", false),
            (":: Running pre-transaction hooks...", true),
            (":: Processing package changes...", true),
            ("(1/3) upgrading linux", true),
            (":: Running post-transaction hooks...", true),
        ] {
            assert_eq!(risk(line), risky, "{line}");
        }
        run.on_event(Event::Told(ops::Event::Program("flatpak update".into())));
        assert_eq!(run.risk(), None);
    }

    #[test]
    fn a_question_in_words_not_known_asks_on_a_terminal_shown_anyway_too() {
        for (verbose, waiting) in [(false, Some("Which one, then?")), (true, None)] {
            let (mut run, rx) = run("read -r -p 'Which one, then?' a");
            // As an AUR helper gets the terminal with verbose output.
            (run.verbose, run.handed) = (verbose, verbose);
            until(&mut run, &rx, Run::asks);
            assert_eq!(run.waiting(), waiting);
            // It may as well be a build at work.
            assert!(!run.stuck());
            run.heard -= PATIENCE;
            assert!(run.stuck());
        }
    }

    #[test]
    fn a_program_on_the_whole_screen_asks_nothing() {
        let (mut run, rx) = run("printf '\\e[?1049h:'; read -r a");
        run.handed = true;
        until(&mut run, &rx, |run| run.lines.current() == ":");
        run.heard -= QUIET;
        run.tick();
        assert!(!run.asks());
    }

    #[test]
    fn a_no_cancels_where_the_operation_names_no_error_of_its_own() {
        for (code, halted) in [(1, Some("Canceled")), (0, None)] {
            let script = format!("read -r -p 'Import it? [Y/n] ' a; exit {code}");
            let (mut run, rx) = run(&script);
            until(&mut run, &rx, Run::asks);
            run.answer("n");
            until(&mut run, &rx, |r| r.result().is_some());
            let result = run.result().unwrap();
            assert_eq!(result.err().and_then(|f| run.halted(&f)), halted);
        }
    }
}
