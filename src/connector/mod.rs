//! The connector: what the interface reads and runs, for any program on the session bus. One loop
//! owns the run and answers, what takes long works on a thread of its own.

pub mod client;
pub mod read;
mod run;

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

use dbus::arg::{ArgType, OwnedFd, PropMap, RefArg, Variant};
use dbus::blocking::Connection;
use dbus::blocking::stdintf::org_freedesktop_dbus::RequestNameReply;
use dbus::{Message, channel::Sender};
use dbus_crossroads::{Crossroads, IfaceBuilder, MethodErr};
use serde_json::{Value, json};

use crate::ops::{self, Op};
use crate::run::{Failure, QUEUE, Run};
use run::{Engine, Msg};

pub const NAME: &str = "io.github.murkl.SystemManager1";
const PATH: &str = "/io/github/murkl/SystemManager1";
/// The signal of the interface that a run of its own ended.
const CHANGED: &str = "Changed";
/// The error for a run or a question that is over, below the name.
const STALE: &str = "Error.Stale";
/// How often a run is looked at, and told at most.
const BEAT: Duration = Duration::from_millis(200);
/// How often a signal to end is looked for while nothing is going on.
const CALM: Duration = Duration::from_secs(1);
/// How often a thread is asked for the answer a client waits for.
const SOON: Duration = Duration::from_millis(20);
/// Calls answered in a row at most, so a client that never stops calling holds up no run.
const CALLS: usize = 64;

// /////////////////////////////////////////////////////////////////////////////
// VALUES AND ERRORS
// /////////////////////////////////////////////////////////////////////////////

/// A text as the bus takes it: a client that sent a NUL would be thrown out.
fn plain(text: &str) -> String {
    text.replace('\0', "\u{fffd}")
}

/// JSON as the bus carries it: a record as a{sv}, a list as av.
fn variant(json: Value) -> Variant<Box<dyn RefArg>> {
    Variant(match json {
        Value::Null => Box::new(String::new()),
        Value::Bool(b) => Box::new(b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Box::new(i),
            None => Box::new(n.as_f64().unwrap_or_default()),
        },
        Value::String(s) => Box::new(plain(&s)),
        Value::Array(all) => Box::new(all.into_iter().map(variant).collect::<Vec<_>>()),
        Value::Object(_) => Box::new(record(json)),
    })
}

/// A record without the keys that have no value.
fn record(json: Value) -> PropMap {
    let Value::Object(map) = json else {
        return PropMap::new();
    };
    map.into_iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| (plain(&k), variant(v)))
        .collect()
}

/// The way back: a value from the bus as JSON, whatever variants it is wrapped in.
fn unwrapped(value: &dyn RefArg) -> Value {
    let held = || value.as_iter().into_iter().flatten().map(unwrapped);
    match value.arg_type() {
        ArgType::Variant => held().next().unwrap_or_default(),
        ArgType::Boolean => json!(value.as_i64() == Some(1)),
        ArgType::Double => json!(value.as_f64()),
        ArgType::Array if value.signature().starts_with("a{") => {
            let all: Vec<Value> = held().collect();
            let pair = |[k, v]: &[Value; 2]| Some((k.as_str()?.to_string(), v.clone()));
            let pairs = all.as_chunks().0.iter().filter_map(pair);
            Value::Object(pairs.collect())
        }
        ArgType::Array => held().collect(),
        _ => match value.as_str() {
            Some(text) => json!(text),
            None => json!(value.as_i64()),
        },
    }
}

fn error(name: String, why: impl std::fmt::Display) -> MethodErr {
    (name, plain(&why.to_string())).into()
}

/// The headline of a failure and below it the explanation, where there is one.
fn said(f: &Failure) -> String {
    let text = format!("{}\n{}", f.headline(), f.explanation());
    text.trim_end().to_string()
}

fn failed(f: &Failure) -> MethodErr {
    error(format!("{NAME}.Error.Failed"), said(f))
}

fn busy() -> MethodErr {
    let text = crate::i18n::t("Another operation running\nWait until it finishes.");
    error(format!("{NAME}.Error.Busy"), text)
}

fn disabled() -> MethodErr {
    let text = crate::i18n::t("Connector disabled\nEnable it in the settings.");
    error(format!("{NAME}.Error.Disabled"), text)
}

/// The run or the question is over.
fn stale(what: impl std::fmt::Display) -> MethodErr {
    error(format!("{NAME}.{STALE}"), what)
}

fn invalid(why: impl std::fmt::Display) -> MethodErr {
    error("org.freedesktop.DBus.Error.InvalidArgs".into(), why)
}

fn exceeded(why: impl std::fmt::Display) -> MethodErr {
    error("org.freedesktop.DBus.Error.LimitsExceeded".into(), why)
}

// /////////////////////////////////////////////////////////////////////////////
// INTERFACE
// /////////////////////////////////////////////////////////////////////////////

type Told = Box<dyn Fn(&dbus::Path, &dyn RefArg) -> Option<Message> + Send + Sync>;

/// The interface on its path, and what tells of a change of the run.
fn interface(engine: Engine) -> (Crossroads, Told) {
    let (mut cr, mut told) = (Crossroads::new(), None);
    let interface = cr.register(NAME, |b| told = Some(describe(b)));
    cr.insert(PATH, &[interface], engine);
    (cr, told.expect("described above"))
}

/// The engine behind the one path, which `interface` put there.
fn engine(cr: &mut Crossroads) -> &mut Engine {
    cr.data_mut(&PATH.into()).expect("inserted at the start")
}

fn describe(b: &mut IfaceBuilder<Engine>) -> Told {
    b.property("Version")
        .emits_changed_const()
        .get(|_, _| Ok(crate::version().to_string()));
    let told = b
        .property("Run")
        .get(|_, engine| Ok(record(engine.view())))
        .changed_msg_fn();
    b.signal::<(), _>(CHANGED, ());
    b.method("Operations", (), ("operations",), |_, engine, ()| {
        engine.serves()?;
        Ok((read::operations()
            .into_iter()
            .map(record)
            .collect::<Vec<_>>(),))
    });
    b.method_with_cr_custom::<(), (PropMap,), _, _>("Check", (), ("status",), |ctx, cr, ()| {
        let engine = engine(cr);
        let own = engine.running();
        engine.read(ctx, move || Ok((record(read::check(own)),)))
    });
    b.method_with_cr_custom::<_, (Variant<Box<dyn RefArg>>,), _, _>(
        "Read",
        ("operation", "arguments"),
        ("data",),
        |mut ctx, cr, (operation, args): (String, Vec<String>)| match read::reading(
            &operation, &args,
        ) {
            Ok(op) => engine(cr).read(ctx, move || {
                let data = read::asked(op, &args).map_err(|f| failed(&f))?;
                Ok((variant(data),))
            }),
            Err(e) => {
                ctx.reply::<()>(Err(e));
                Some(ctx)
            }
        },
    );
    b.method_with_cr_custom::<_, (u32,), _, _>(
        "Start",
        ("operation", "arguments"),
        ("run",),
        |ctx, cr, (operation, args): (String, Vec<String>)| engine(cr).start(ctx, &operation, args),
    );
    b.method(
        "Answer",
        ("question", "text"),
        (),
        |_, engine, (question, text): (u32, String)| engine.answer(question, &text),
    );
    b.method(
        "Password",
        ("question",),
        ("socket",),
        |_, engine, (question,): (u32,)| Ok((OwnedFd::from(engine.password(question)?),)),
    );
    b.method("Stop", ("run",), (), |_, engine, (run,): (u32,)| {
        engine.stop(run)
    });
    b.method("Dismiss", ("run",), (), |_, engine, (run,): (u32,)| {
        engine.dismiss(run)
    });
    b.method("Output", (), ("lines",), |_, engine, ()| {
        Ok((engine.output().iter().map(|l| plain(l)).collect::<Vec<_>>(),))
    });
    told
}

// /////////////////////////////////////////////////////////////////////////////
// LIFE
// /////////////////////////////////////////////////////////////////////////////

pub fn run() -> ExitCode {
    match serve() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            crate::error!("connector: {e}");
            eprintln!("system-manager: {e}");
            ExitCode::FAILURE
        }
    }
}

fn serve() -> Result<(), dbus::Error> {
    let failed = |e: std::io::Error| dbus::Error::new_failed(&e.to_string());
    let leaving = Arc::new(AtomicBool::new(false));
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    for signal in [SIGTERM, SIGHUP, SIGINT] {
        signal_hook::flag::register(signal, leaving.clone()).map_err(failed)?;
    }
    read::settings();
    let (tx, rx) = sync_channel(QUEUE);
    let start =
        Box::new(|op, args: &[String], sink| Run::start(op, &given(op, args)?, (24, 80), sink));
    let (cr, told) = interface(Engine::new(tx, leaving.clone(), start, enabled));
    let bus = Connection::new_session()?;
    if !own(&bus)? {
        return Err(dbus::Error::new_failed("The connector runs already."));
    }
    let mut service = Service {
        bus,
        cr,
        rx,
        told,
        shown: json!({}),
        at: Instant::now(),
        behind: false,
        untold: false,
        held: None,
    };
    let ended = loop {
        match service.round() {
            Ok(false) => {}
            Ok(true) => return Ok(()),
            Err(e) => break e,
        }
    };
    // Without the bus nobody answers or stops the run any more, but it goes on to its end.
    crate::warn!("connector: {ended}");
    leaving.store(true, Ordering::Relaxed);
    while engine(&mut service.cr).busy() {
        service.work();
        std::thread::sleep(SOON);
    }
    Err(ended)
}

/// The arguments as the operation takes them. A mirror list goes as a file of this process, as one
/// of the client could change after it was checked.
fn given(op: Op, args: &[String]) -> Result<Vec<String>, Failure> {
    match args {
        [text] if op == ops::mirrors::SAVE => Ok(vec![crate::run::handed(op, text)?]),
        _ => Ok(args.to_vec()),
    }
}

/// Off where the settings cannot be read, too.
fn enabled() -> bool {
    read::settings().connector == Some(true)
}

/// Asks for the name, never from another connector, and says whether it is ours.
fn own(bus: &Connection) -> Result<bool, dbus::Error> {
    Ok(bus.request_name(NAME, false, false, true)? == RequestNameReply::PrimaryOwner)
}

struct Service {
    bus: Connection,
    cr: Crossroads,
    rx: Receiver<Msg>,
    told: Told,
    /// The run as clients were told last, and when.
    shown: Value,
    at: Instant,
    /// More waits than one round takes.
    behind: bool,
    /// A change waits, as the last was told just before.
    untold: bool,
    /// The run a logout is held off for.
    held: Option<u32>,
}

/// Sends, and logs what cannot be sent.
struct Post<'a>(&'a Connection);

impl Sender for Post<'_> {
    fn send(&self, msg: Message) -> Result<u32, ()> {
        let sent = self.0.send(msg);
        if sent.is_err() {
            crate::warn!("connector: a message could not be sent");
        }
        sent
    }
}

impl Service {
    /// Answers what came in, works on, tells of it. True once the service may end.
    fn round(&mut self) -> Result<bool, dbus::Error> {
        let wait = self.wait();
        let channel = self.bus.channel();
        let first = channel.blocking_pop_message(wait)?;
        let calls: Vec<Message> = first
            .into_iter()
            .chain(std::iter::from_fn(|| channel.pop_message()))
            .take(CALLS)
            .collect();
        for call in calls {
            self.answer(call);
        }
        self.work();
        self.hold();
        self.untold = self.tell();
        Ok(!self.untold && engine(&mut self.cr).idle() && self.leave()?)
    }

    fn wait(&mut self) -> Duration {
        let engine = engine(&mut self.cr);
        match (engine.owes(), engine.busy()) {
            _ if self.behind => Duration::ZERO,
            _ if self.untold => BEAT,
            (true, _) => SOON,
            (_, true) => BEAT,
            _ => CALM,
        }
    }

    fn answer(&mut self, call: Message) {
        engine(&mut self.cr).heard();
        let _ = self.cr.handle_message(call, &Post(&self.bus));
    }

    /// Takes what the threads say, and goes on where a program ended.
    fn work(&mut self) {
        let engine = engine(&mut self.cr);
        let msgs: Vec<Msg> = self.rx.try_iter().take(QUEUE).collect();
        self.behind = msgs.len() == QUEUE;
        for msg in msgs {
            if let Some(mut answer) = engine.on(msg) {
                let _ = answer.flush_messages(&Post(&self.bus));
            }
        }
        engine.tick();
    }

    /// Tells how the run stands where that changed, and says whether it has to wait with it.
    fn tell(&mut self) -> bool {
        let view = engine(&mut self.cr).view();
        if view == self.shown {
            return false;
        }
        if self.at.elapsed() < BEAT {
            return true;
        }
        if let Some(msg) = (self.told)(&PATH.into(), &record(view.clone())) {
            let _ = Post(&self.bus).send(msg);
        }
        (self.shown, self.at) = (view, Instant::now());
        false
    }

    /// Holds a logout off while a run is going on, as it would kill pacman in the middle of its
    /// work. Where no portal answers, nothing does.
    fn hold(&mut self) {
        let going = engine(&mut self.cr).going();
        if self.held == going.map(|(id, _)| id) {
            return;
        }
        const PORTAL: &str = "/org/freedesktop/portal/desktop";
        let token = |id: u32| format!("system_manager_{id}");
        let call = |path: String, interface: &str, method: &str| {
            let to = "org.freedesktop.portal.Desktop";
            let mut msg = Message::call_with_args(to, path, interface, method, ());
            msg.set_no_reply(true);
            msg
        };
        if let Some(id) = self.held.take() {
            // The path of the request follows from the token, so no answer has to be read.
            let sender = self.bus.unique_name().replace(':', "").replace('.', "_");
            let path = format!("{PORTAL}/request/{sender}/{}", token(id));
            let msg = call(path, "org.freedesktop.portal.Request", "Close");
            let _ = Post(&self.bus).send(msg);
        }
        if let Some((id, title)) = going {
            const LOGOUT: u32 = 1;
            let options = record(json!({"reason": title, "handle_token": token(id)}));
            let mut msg = call(PORTAL.into(), "org.freedesktop.portal.Inhibit", "Inhibit");
            msg.append_all(("", LOGOUT, options));
            let _ = Post(&self.bus).send(msg);
            self.held = Some(id);
        }
    }

    /// Gives the name back, so the next call starts the program as installed, and works on what
    /// had arrived. True where none of it goes on.
    fn leave(&mut self) -> Result<bool, dbus::Error> {
        self.bus.release_name(NAME)?;
        let until = Instant::now() + BEAT;
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            if let Some(call) = self.bus.channel().blocking_pop_message(left)? {
                self.answer(call);
            }
        }
        let engine = engine(&mut self.cr);
        if engine.free() {
            self.bus.channel().flush();
            return Ok(true);
        }
        // Another one took the name meanwhile: a run here would be found by nobody.
        if !own(&self.bus)? {
            engine.refuse();
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbus::arg::AppendAll;
    use std::cell::RefCell;

    #[test]
    fn data_reaches_the_bus_without_a_nul_and_without_keys_of_no_value() {
        let data = json!({"a\0b": "c\0d", "none": null, "all": [1, 2.5, true, {"x": "y"}]});
        let msg = Message::new_signal("/x", "x.y", "Z").unwrap();
        let msg = msg.append1(record(data));
        let read: PropMap = msg.read1().unwrap();
        let mut keys: Vec<&str> = read.keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, ["all", "a\u{fffd}b"]);
        assert_eq!(read["a\u{fffd}b"].0.as_str(), Some("c\u{fffd}d"));
        let types: Vec<ArgType> = read["all"]
            .0
            .as_iter()
            .unwrap()
            .map(|v| v.arg_type())
            .collect();
        assert_eq!(types, [ArgType::Variant; 4]);
        let inner = |v: &dyn RefArg| v.as_iter().unwrap().next().unwrap().arg_type();
        let inner: Vec<ArgType> = read["all"].0.as_iter().unwrap().map(inner).collect();
        use ArgType::{Array, Boolean, Double, Int64};
        assert_eq!(inner, [Int64, Double, Boolean, Array]);
    }

    /// The service without its bus, on which a run fails before it begins.
    fn served() -> (Crossroads, Receiver<Msg>) {
        let (tx, rx) = sync_channel(QUEUE);
        let launch = Box::new(|op, _: &[String], _| Err(Failure::new(op, "a\0b")));
        let engine = Engine::new(tx, Arc::default(), launch, || true);
        (interface(engine).0, rx)
    }

    fn asked(interface: &str, method: &str) -> Message {
        let mut msg = Message::new_method_call(NAME, PATH, interface, method).unwrap();
        msg.set_serial(1);
        msg
    }

    /// What a client gets: the answer, or the name and the text of the error.
    fn got(sent: RefCell<Vec<Message>>) -> Result<Message, (String, String)> {
        let mut answer = sent.into_inner().pop().unwrap();
        match answer.as_result() {
            Ok(_) => Ok(answer),
            Err(e) => {
                let text = |s: Option<&str>| s.unwrap_or_default().to_string();
                Err((text(e.name()), text(e.message())))
            }
        }
    }

    fn call(
        cr: &mut Crossroads,
        interface: &str,
        method: &str,
        args: impl AppendAll,
    ) -> Result<Message, (String, String)> {
        let (mut msg, sent) = (asked(interface, method), RefCell::default());
        msg.append_all(args);
        cr.handle_message(msg, &sent).unwrap();
        got(sent)
    }

    #[test]
    fn a_call_that_cannot_be_served_is_refused_by_name() {
        let (mut cr, _rx) = served();
        let none = Vec::<String>::new;
        let pin = |text: &str| ["--pin", "yay", "0", text].map(String::from).to_vec();
        const INVALID: &str = "org.freedesktop.DBus.Error.InvalidArgs";
        for (method, operation, args) in [
            ("Read", "upgrade run", none()),
            ("Read", "system validate", none()),
            ("Read", "none", none()),
            ("Start", "upgrade list", none()),
            ("Start", "pacnew merge", none()),
            ("Start", "", none()),
            ("Start", "upgrade run", pin("pkgname=yay")),
            ("Start", "upgrade run", pin("")[..3].to_vec()),
            ("Start", "upgrade run", [pin(""), pin("")].concat()),
        ] {
            let refused = call(&mut cr, NAME, method, (operation, args.clone()));
            assert_eq!(
                refused.unwrap_err().0,
                INVALID,
                "{method} {operation} {args:?}"
            );
        }
        let stale = format!("{NAME}.Error.Stale");
        for method in ["Stop", "Dismiss", "Password"] {
            let refused = call(&mut cr, NAME, method, (7u32,));
            assert_eq!(refused.unwrap_err().0, stale, "{method}");
        }
        let refused = call(&mut cr, NAME, "Answer", (7u32, "y"));
        assert_eq!(refused.unwrap_err().0, stale);
    }

    #[test]
    fn a_failure_is_its_headline_and_below_its_explanation() {
        let mut f = Failure::new(ops::upgrade::LIST.op, "why\0");
        f.known = Some("Head\0line\nTry again.\n");
        let mut ctx = dbus_crossroads::Context::new(asked(NAME, "Read")).unwrap();
        ctx.reply::<()>(Err(failed(&f)));
        let sent = RefCell::default();
        ctx.flush_messages(&sent).unwrap();
        let (name, text) = got(sent).unwrap_err();
        assert_eq!(name, format!("{NAME}.Error.Failed"));
        assert_eq!(text, "Head\u{fffd}line\nTry again.");
    }

    #[test]
    fn a_run_answers_with_its_number_and_the_property_shows_how_it_ended() {
        let (mut cr, _rx) = served();
        let ctx = dbus_crossroads::Context::new(asked(NAME, "Start")).unwrap();
        let ready = Msg::Ready(ctx, ops::repair::FILES, Ok(Vec::new()));
        assert!(engine(&mut cr).on(ready).unwrap().has_reply());
        let run = engine(&mut cr).view();
        assert_eq!(
            (&run["state"], &run["operation"]),
            (&json!("failed"), &json!("repair files"))
        );
        let properties = "org.freedesktop.DBus.Properties";
        let answer = call(&mut cr, properties, "GetAll", (NAME,)).unwrap();
        let all: std::collections::HashMap<String, Variant<Box<dyn RefArg>>> =
            answer.read1().unwrap();
        assert_eq!(all["Version"].0.as_str(), Some(crate::version()));
        assert_eq!(
            all["Run"].0.as_iter().unwrap().count(),
            2 * record(run).len()
        );
    }

    #[test]
    fn the_seventeenth_reading_at_once_is_refused() {
        let (mut cr, _rx) = served();
        let ctx = || dbus_crossroads::Context::new(asked(NAME, "Check")).unwrap();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Arc::new(std::sync::Mutex::new(wait));
        for _ in 0..16 {
            let wait = wait.clone();
            let read = move || Ok((wait.lock().unwrap().recv().is_err(),));
            assert!(engine(&mut cr).read(ctx(), read).is_none());
        }
        let refused = engine(&mut cr).read(ctx(), || Ok((true,))).unwrap();
        assert!(refused.has_error() && engine(&mut cr).owes());
        drop(go);
    }
}
