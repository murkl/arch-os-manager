//! The connector from the other side of the bus: the run it has, for the interface to show and
//! answer. Only `update` starts the service.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dbus::arg::{AppendAll, OwnedFd, PropMap, RefArg, TypeMismatchError, Variant};
use dbus::blocking::Connection;
use dbus::{Error, Message};
use serde::Deserialize;
use serde_json::{Value, json};

use super::run::{ended, going};
use super::{BEAT, CHANGED, CLIENT, NAME, PATH, PROGRESS, STALE, record, unwrapped};
use crate::data::news;
use crate::data::updates::{Source, Update};
use crate::i18n::t;
use crate::ops::{self, Op};
use crate::run::sudo;
use crate::settings::Settings;

/// How long the service may take for a call. It answers these at once.
const LIMIT: Duration = Duration::from_secs(10);
/// How long it may take to start a run, for which it reads the optional packages.
const START: Duration = Duration::from_secs(180);
/// How long the news may take after a click, as nothing shows that they load.
const NEWS: Duration = Duration::from_secs(5);

const BUS: &str = "org.freedesktop.DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Starting,
    Running,
    Stopping,
    Done,
    Stopped,
    Failed,
}

/// The property `Run`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Run {
    pub id: u32,
    operation: String,
    pub title: String,
    pub state: State,
    pub step: Option<String>,
    pub phase: Option<String>,
    pub item: Option<String>,
    pub risk: Option<String>,
    #[serde(default)]
    pub done: u32,
    #[serde(default)]
    pub total: u32,
    pub question: Option<Question>,
    pub headline: Option<String>,
    pub explanation: Option<String>,
    pub page: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Question {
    pub id: u32,
    pub text: String,
    #[serde(flatten)]
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Kind {
    Password {
        rejected: bool,
    },
    Confirm {
        default: String,
    },
    Choice {
        default: String,
        options: Vec<Choice>,
    },
    Text,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

impl Run {
    pub fn going(&self) -> bool {
        matches!(
            self.state,
            State::Starting | State::Running | State::Stopping
        )
    }

    /// None where the service is of another version and runs what is not known here.
    pub fn op(&self) -> Option<Op> {
        ops::all().find(|op| op.to_string() == self.operation)
    }

    /// The end of a run whose service is gone, none where it had not begun or was over.
    fn lost(self) -> Option<Run> {
        let begun = matches!(self.state, State::Running | State::Stopping);
        begun.then(|| Run {
            state: State::Failed,
            question: None,
            headline: Some(t("Operation interrupted").into()),
            explanation: Some(t("The connector ended unexpectedly.").into()),
            ..self
        })
    }

    /// None without a run, and for one this version cannot read.
    pub(super) fn read(record: &dyn RefArg) -> Option<Run> {
        let record = unwrapped(record);
        if record.as_object().is_none_or(|keys| keys.is_empty()) {
            return None;
        }
        serde_json::from_value(record)
            .inspect_err(|e| crate::warn!("run of the connector: {e}"))
            .ok()
    }
}

// /////////////////////////////////////////////////////////////////////////////
// FOLLOWING
// /////////////////////////////////////////////////////////////////////////////

/// Tells of the run whenever it changes, until `tell` says false or the bus is gone. In between
/// it sleeps in the kernel.
pub fn follow(tell: impl Fn(Option<Run>) -> bool) -> Result<(), Error> {
    let bus = Connection::new_session()?;
    bus.add_match_no_cb(&format!(
        "type='signal',sender='{NAME}',path='{PATH}',interface='{PROPERTIES}',member='PropertiesChanged'"
    ))?;
    bus.add_match_no_cb(&format!(
        "type='signal',sender='{BUS}',interface='{BUS}',member='NameOwnerChanged',arg0='{NAME}'"
    ))?;
    let last = std::cell::RefCell::new(None);
    let tell = |run: Option<Run>| {
        *last.borrow_mut() = run.clone();
        tell(run)
    };
    let mut open = tell(current(&bus));
    while open {
        while let Some(msg) = bus.channel().pop_message() {
            match msg.member().as_deref() {
                Some("PropertiesChanged") => {
                    if let Some(run) = changed(&msg) {
                        open &= tell(run);
                    }
                }
                Some("NameOwnerChanged") => {
                    let there = msg
                        .read3::<&str, &str, &str>()
                        .is_ok_and(|(_, _, owner)| !owner.is_empty());
                    let run = match there {
                        true => current(&bus),
                        false => last.take().and_then(Run::lost),
                    };
                    open &= tell(run);
                }
                _ => {}
            }
        }
        if open && bus.channel().read_write(None).is_err() {
            return Err(Error::new_failed("the session bus is gone"));
        }
    }
    Ok(())
}

/// The run as it stands, none where no service has the name.
fn current(bus: &Connection) -> Option<Run> {
    let answer = ask(bus, PROPERTIES, "Get", (NAME, "Run")).ok()?;
    let run: Variant<Box<dyn RefArg>> = answer.read1().ok()?;
    Run::read(&run)
}

/// The run a signal tells of, where it does.
fn changed(msg: &Message) -> Option<Option<Run>> {
    let (_, properties) = msg.read2::<&str, PropMap>().ok()?;
    properties.get("Run").map(|run| Run::read(run))
}

// /////////////////////////////////////////////////////////////////////////////
// CALLS
// /////////////////////////////////////////////////////////////////////////////

/// Never starts the service: without it there is no run.
fn ask(bus: &Connection, on: &str, method: &str, args: impl AppendAll) -> Result<Message, Error> {
    let mut msg = Message::call_with_args(NAME, PATH, on, method, args);
    msg.set_auto_start(false);
    bus.channel().send_with_reply_and_block(msg, LIMIT)
}

fn call(method: &str, args: impl AppendAll) -> Result<Message, Error> {
    // A unit test never reaches the service of who runs it.
    if cfg!(test) {
        return Err(Error::new_failed("no service in a unit test"));
    }
    ask(&Connection::new_session()?, NAME, method, args)
}

/// Starts an update without anything to show it, and tells whether it did. The window is left what
/// needs it: no client shows the run, a run goes on, or something is to be read before the update,
/// as every AUR package in review or news that are unread or out of reach.
pub fn update(updates: &[Update]) -> bool {
    let (settings, _) = Settings::load();
    let review = settings.aur_review.unwrap_or(true);
    let installs = |update: &Update| !review || update.source != Source::Aur;
    if settings.connector != Some(true) || !updates.iter().any(installs) || !attended() {
        return false;
    }
    let read = crate::state::State::load().news_read;
    let mut is_read = false;
    let news = crate::run::query_each(ops::upgrade::NEWS, &[], NEWS, |news| {
        is_read = news::unread(&news, read.as_deref()).is_empty();
    });
    if news.is_err() || !is_read {
        return false;
    }
    let started = start(ops::upgrade::RUN);
    if let Err(e) = &started {
        crate::warn!("connector: Start: {e}");
    }
    started.is_ok()
}

/// Whether a program shows the run and has its questions answered.
fn attended() -> bool {
    let asked = Connection::new_session().and_then(|bus| {
        let daemon = bus.with_proxy(BUS, "/org/freedesktop/DBus", LIMIT);
        daemon.method_call(BUS, "NameHasOwner", (CLIENT,))
    });
    asked.is_ok_and(|(owned,): (bool,)| owned)
}

/// Starts a run without arguments, and the service where there is none yet.
fn start(op: Op) -> Result<(), Error> {
    let bus = Connection::new_session()?;
    let service = bus.with_proxy(NAME, PATH, START);
    let args = (op.to_string(), Vec::<String>::new());
    service
        .method_call(NAME, "Start", args)
        .map(|(_,): (u32,)| ())
}

/// Whether the question or the run is over by the call. What another client was faster with is
/// no failure, the run goes on from there.
fn told(method: &str, answer: Result<(), Error>) -> bool {
    let Err(e) = answer else {
        return true;
    };
    crate::warn!("connector: {method}: {e}");
    e.name() == Some(&format!("{NAME}.{STALE}"))
}

pub fn answer(question: u32, text: &str) -> bool {
    told("Answer", call("Answer", (question, text)).map(drop))
}

pub fn stop(run: u32) {
    told("Stop", call("Stop", (run,)).map(drop));
}

/// Puts away a run that failed, once the person saw that.
pub fn dismiss(run: u32) {
    told("Dismiss", call("Dismiss", (run,)).map(drop));
}

pub fn password(question: u32, text: String) -> bool {
    let socket = call("Password", (question,));
    let sent = socket.and_then(|answer| {
        send(answer.read1::<OwnedFd>(), &text).map_err(|e| Error::new_failed(&e))
    });
    sudo::wipe(text);
    told("Password", sent)
}

fn send(socket: Result<OwnedFd, TypeMismatchError>, text: &str) -> Result<(), String> {
    let socket = socket.map_err(|e| e.to_string())?;
    let mut socket = UnixStream::from(socket);
    let sent = socket.write_all(text.as_bytes());
    sent.and_then(|()| socket.write_all(b"\n"))
        .map_err(|e| e.to_string())
}

/// Tells every program that what `Check` reads may have changed, by a run or its end. It comes
/// from here, as the service knows nothing of a run of the interface, and does not start that.
pub fn announce() {
    let told = Connection::new_session().and_then(|bus| signal(&bus, CHANGED, ()));
    if let Err(e) = told {
        crate::warn!("connector: {CHANGED}: {e}");
    }
}

fn signal(bus: &Connection, name: &str, args: impl AppendAll) -> Result<(), Error> {
    let mut msg = Message::new_signal(PATH, NAME, name).map_err(|e| Error::new_failed(&e))?;
    msg.append_all(args);
    let sent = bus.channel().send(msg);
    sent.map_err(|()| Error::new_failed("not sent"))?;
    bus.channel().flush();
    Ok(())
}

/// How often a run is told of again while nothing changes, for who starts to listen meanwhile.
const REPEAT: Duration = Duration::from_secs(2);

/// Tells other programs how a run of the interface stands. It leaves the bus with the run, by
/// which they know the end, also where the interface is killed.
pub struct Teller {
    views: Sender<Value>,
    thread: JoinHandle<()>,
}

impl Teller {
    pub fn start() -> Teller {
        let (views, rx) = channel();
        let thread = std::thread::spawn(move || {
            if let Err(e) = tell_each(&rx) {
                crate::warn!("connector: {PROGRESS}: {e}");
            }
        });
        Teller { views, thread }
    }

    /// The question is a text alone, as only the interface answers it.
    pub fn tell(&self, run: &crate::run::Run, question: Option<String>) {
        let mut view = going(run);
        view["question"] = question.map(|text| json!({"text": text})).into();
        self.send(run, view);
    }

    /// The last thing told: whether the run is done, stopped or failed.
    pub fn tell_end(&self, run: &crate::run::Run, result: &Result<(), crate::run::Failure>) {
        let end = ended(run, result.clone(), false);
        self.send(run, json!({"state": end["state"]}));
    }

    fn send(&self, run: &crate::run::Run, mut view: Value) {
        view["operation"] = run.op.to_string().into();
        view["title"] = run.op.title().into();
        let _ = self.views.send(view);
    }

    /// Waits until all is told and it has left the bus.
    pub fn close(self) {
        drop(self.views);
        let _ = self.thread.join();
    }
}

/// The newest of what came, as often as the service tells of its run.
fn tell_each(views: &Receiver<Value>) -> Result<(), Error> {
    let bus = Connection::new_session()?;
    let mut told: Option<(Value, Instant)> = None;
    while let Ok(view) = views.recv() {
        let view = views.try_iter().last().unwrap_or(view);
        let known = |(last, at): &(Value, Instant)| *last == view && at.elapsed() < REPEAT;
        if !told.as_ref().is_some_and(known) {
            signal(&bus, PROGRESS, (record(view.clone()),))?;
            told = Some((view, Instant::now()));
            std::thread::sleep(BEAT);
        }
    }
    Ok(())
}

/// The last lines of the run, none where the service is gone.
pub fn output() -> Option<Vec<String>> {
    call("Output", ()).ok()?.read1().ok()
}

/// The run as a client reads it from the bus.
#[cfg(test)]
pub fn crossed(view: serde_json::Value) -> Option<Run> {
    let msg = Message::new_signal("/x", "x.y", "Z").unwrap();
    let msg = msg.append1(super::record(view));
    Run::read(&msg.read1::<PropMap>().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_run_and_one_of_another_version_are_none() {
        assert_eq!(crossed(json!({})), None);
        let mut view = json!({"id": 7, "operation": "upgrade run", "title": "x", "state": "done"});
        let run = crossed(view.clone()).unwrap();
        assert!(!run.going() && run.op() == Some(ops::upgrade::RUN));
        view["state"] = "resting".into();
        assert_eq!(crossed(view.clone()), None);
        view["state"] = "running".into();
        view["operation"] = "upgrade twice".into();
        assert_eq!(crossed(view).unwrap().op(), None);
    }
}
