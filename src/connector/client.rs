//! The connector from the other side of the bus: the run it has, for the interface to show and
//! answer. No call starts the service.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use dbus::arg::{AppendAll, OwnedFd, PropMap, RefArg, TypeMismatchError, Variant};
use dbus::blocking::Connection;
use dbus::{Error, Message};
use serde::Deserialize;

use super::{CHANGED, NAME, PATH, STALE, unwrapped};
use crate::ops::{self, Op};
use crate::run::sudo;

/// How long the service may take for a call. It answers these at once.
const LIMIT: Duration = Duration::from_secs(10);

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
                    let run = msg
                        .read3::<&str, &str, &str>()
                        .is_ok_and(|(_, _, owner)| !owner.is_empty())
                        .then(|| current(&bus));
                    open &= tell(run.flatten());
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
    ask(&Connection::new_session()?, NAME, method, args)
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

/// Tells every program that what `Check` reads may have changed. It comes from here, as the
/// service knows nothing of a run of the interface, and does not start that.
pub fn announce() {
    let told = Connection::new_session().and_then(|bus| {
        let msg = Message::new_signal(PATH, NAME, CHANGED).map_err(|e| Error::new_failed(&e))?;
        let sent = bus.channel().send(msg);
        sent.map_err(|()| Error::new_failed("not sent"))?;
        bus.channel().flush();
        Ok(())
    });
    if let Err(e) = told {
        crate::warn!("connector: {CHANGED}: {e}");
    }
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
