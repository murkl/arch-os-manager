//! One window for each session: a second start hands its page to the window that is open and ends.

use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::time::{Duration, Instant};

use dbus::Error;
use dbus::arg::{PropMap, RefArg, Variant};
use dbus::blocking::Connection;
use dbus::blocking::stdintf::org_freedesktop_dbus::RequestNameReply;
use dbus_crossroads::{Crossroads, MethodErr};

use super::Msg;
use crate::target::Target;

const NAME: &str = "io.github.murkl.SystemManager";
const PATH: &str = "/io/github/murkl/SystemManager";
/// The interface of the desktop entry specification for a program that runs already.
const APPLICATION: &str = "org.freedesktop.Application";
/// How long the open window may take. One that hangs gets another beside it.
const LIMIT: Duration = Duration::from_secs(3);
/// How often a start asks at most, as the name may go to another start each time.
const ROUNDS: usize = 5;

/// The window as other starts reach it.
struct Open {
    send: Box<dyn Fn(Msg) + Send>,
    /// It is closed, and its process stays with a run.
    closed: bool,
}

impl Open {
    /// Answered once the window took it, so a start whose window hangs or is closed takes none.
    fn show(&mut self, target: Option<Target>) -> Result<(), MethodErr> {
        let (took, taken) = sync_channel(1);
        (self.send)(Msg::Show(target, took));
        let taken = taken.recv_timeout(LIMIT);
        self.closed = taken == Err(RecvTimeoutError::Disconnected);
        taken.map_err(|e| MethodErr::failed(&e))
    }
}

/// Whether the open window took the start. Else this process has the window of the session, and
/// `send` gets what later starts ask for. Without a bus every start has its own.
pub fn handed(target: Option<Target>, send: impl Fn(Msg) + Send + 'static) -> bool {
    if crate::paths::throwaway() {
        return false;
    }
    match Connection::new_session().and_then(|bus| claim(bus, target)) {
        Ok(None) => true,
        Ok(Some(bus)) => {
            std::thread::spawn(move || serve(&bus, send));
            false
        }
        Err(e) => {
            crate::warn!("no other window asked: {e}");
            false
        }
    }
}

/// The bus with the name of the window, none where the window that has it took the start.
fn claim(bus: Connection, target: Option<Target>) -> Result<Option<Connection>, Error> {
    // The window that has the name, then the starts that asked for it, in turn.
    let queue = || -> Result<Vec<String>, Error> {
        let daemon = bus.with_proxy("org.freedesktop.DBus", "/org/freedesktop/DBus", LIMIT);
        let (all,) = daemon.method_call("org.freedesktop.DBus", "ListQueuedOwners", (NAME,))?;
        Ok(all)
    };
    let mut replace = false;
    for _ in 0..ROUNDS {
        // Queued, a window replaced while it hung has the name again after the other.
        if bus.request_name(NAME, true, replace, false)? != RequestNameReply::InQueue {
            break;
        }
        let (before, since) = (queue()?, Instant::now());
        let window = bus.with_proxy(NAME, PATH, LIMIT);
        let taken: Result<(), Error> = match target {
            None => window.method_call(APPLICATION, "Activate", (PropMap::new(),)),
            Some(page) => {
                let parameter = Vec::<Variant<String>>::new();
                let args = (page.id(), parameter, PropMap::new());
                window.method_call(APPLICATION, "ActivateAction", args)
            }
        };
        let Err(e) = taken else {
            crate::info!("handed to the open window");
            return Ok(None);
        };
        crate::info!("the open window did not answer: {e}");
        // One that hangs is replaced by the first in turn. A closed one lets go.
        let now = queue()?;
        replace = since.elapsed() >= LIMIT
            && now.first() == before.first()
            && now.get(1).is_some_and(|next| *next == *bus.unique_name());
        std::thread::sleep(super::BEAT);
    }
    Ok(Some(bus))
}

/// Hands on what other starts ask for, until one asks for a closed window. The name goes with
/// the bus then.
fn serve(bus: &Connection, send: impl Fn(Msg) + Send + 'static) {
    let mut cr = Crossroads::new();
    let interface = cr.register(APPLICATION, |b| {
        b.method(
            "Activate",
            ("platform_data",),
            (),
            |_, open: &mut Open, _: (PropMap,)| open.show(None),
        );
        type Action = (String, Vec<Variant<Box<dyn RefArg>>>, PropMap);
        b.method(
            "ActivateAction",
            ("action_name", "parameter", "platform_data"),
            (),
            |_, open: &mut Open, (page, ..): Action| open.show(Target::from_id(&page)),
        );
    });
    let (send, closed) = (Box::new(send), false);
    cr.insert(PATH, &[interface], Open { send, closed });
    let path = PATH.into();
    loop {
        while let Some(call) = bus.channel().pop_message() {
            let _ = cr.handle_message(call, bus);
            if cr.data_mut::<Open>(&path).is_none_or(|open| open.closed) {
                bus.channel().flush();
                return;
            }
        }
        if bus.channel().read_write(None).is_err() {
            return;
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use dbus::channel::Channel;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc::{Receiver, channel};

    /// A bus out of reach of the session.
    pub struct Bus(Child, String);

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
            // Killed, the daemon leaves its socket behind.
            let path = self.1.strip_prefix("unix:path=");
            let _ = path
                .and_then(|path| path.split(',').next())
                .map(std::fs::remove_file);
        }
    }

    impl Bus {
        pub fn new() -> Bus {
            let mut daemon = Command::new("/usr/bin/dbus-daemon")
                .args(["--session", "--nofork", "--print-address"])
                .arg("--address=unix:tmpdir=/tmp")
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let mut address = String::new();
            let mut out = BufReader::new(daemon.stdout.as_mut().unwrap());
            out.read_line(&mut address).unwrap();
            Bus(daemon, address.trim_end().to_string())
        }

        pub fn connect(&self) -> Connection {
            let mut channel = Channel::open_private(&self.1).unwrap();
            channel.register().unwrap();
            channel.into()
        }

        /// What another start on this bus comes to.
        fn start(&self, target: Option<Target>) -> Option<Connection> {
            claim(self.connect(), target).unwrap()
        }

        /// The start of the window that then has the session, and what others ask of it.
        fn window(&self) -> Receiver<Msg> {
            let bus = self.start(None).expect("the window of the session");
            let (tx, asked) = channel();
            std::thread::spawn(move || serve(&bus, move |msg| drop(tx.send(msg))));
            asked
        }
    }

    #[test]
    fn a_second_start_hands_its_page_to_the_window_and_ends() {
        let bus = Bus::new();
        let asked = bus.window();
        let shown = std::thread::spawn(move || {
            let mut pages = Vec::new();
            for msg in asked.iter().take(2) {
                let Msg::Show(target, took) = msg else {
                    panic!("something else");
                };
                took.send(()).unwrap();
                pages.push(target);
            }
            pages
        });
        assert!(bus.start(Some(Target::News)).is_none());
        assert!(bus.start(None).is_none());
        assert_eq!(shown.join().unwrap(), [Some(Target::News), None]);
    }

    /// Whether the start is taken by the window that `asked` belongs to.
    fn takes(asked: &Receiver<Msg>, bus: &Bus) -> bool {
        std::thread::scope(|scope| {
            let start = scope.spawn(|| bus.start(None).is_none());
            let Ok(Msg::Show(_, took)) = asked.recv_timeout(2 * LIMIT) else {
                return false;
            };
            took.send(()).is_ok() && start.join().unwrap()
        })
    }

    #[test]
    fn a_closed_window_leaves_the_session_to_the_next_at_once() {
        let bus = Bus::new();
        // Its process stays with a run, and lets go of what it is asked.
        let closed = bus.window();
        std::thread::spawn(move || closed.iter().for_each(drop));
        let since = Instant::now();
        let next = bus.window();
        assert!(since.elapsed() < LIMIT / 2);
        assert!(takes(&next, &bus));
    }

    #[test]
    fn a_window_that_hung_has_the_session_again_after_the_one_opened_meanwhile() {
        let bus = Bus::new();
        let hung = bus.window();
        let next = bus.start(None).expect("a window beside it");
        // What it was asked meanwhile is given up.
        assert!(matches!(hung.recv(), Ok(Msg::Show(_, took)) if took.send(()).is_err()));
        drop(next);
        assert!(takes(&hung, &bus));
    }

    /// The windows `starts` at once come to.
    fn at_once(bus: &Bus, starts: usize) -> usize {
        let start = || {
            let Some(window) = bus.start(None) else {
                return 0;
            };
            let took = |msg| match msg {
                Msg::Show(_, took) => took.send(()).unwrap(),
                _ => unreachable!(),
            };
            std::thread::spawn(move || serve(&window, took));
            1
        };
        std::thread::scope(|scope| {
            let all: Vec<_> = (0..starts).map(|_| scope.spawn(start)).collect();
            all.into_iter().map(|one| one.join().unwrap()).sum()
        })
    }

    #[test]
    fn starts_at_once_come_to_one_window() {
        assert_eq!(at_once(&Bus::new(), 12), 1);
        // Also where the process of a closed window stays with a run.
        let bus = Bus::new();
        let closed = bus.window();
        std::thread::spawn(move || closed.iter().for_each(drop));
        assert_eq!(at_once(&bus, 12), 1);
        // And where the open one hangs.
        let bus = Bus::new();
        let _hangs = bus.window();
        assert_eq!(at_once(&bus, 4), 1);
    }
}
