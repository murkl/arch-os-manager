//! The connector as other programs reach it: the service file, a bus of its own and stand-ins
//! for what it runs.

use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::process::{Child, ExitStatus};

use dbus::arg::{AppendAll, ArgType, PropMap, ReadAll, RefArg, Variant};
use dbus::blocking::Connection;
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::channel::Channel;

use super::*;

const NAME: &str = "io.github.murkl.SystemManager1";
const PATH: &str = "/io/github/murkl/SystemManager1";
const SERVICE: &str = include_str!("../../assets/io.github.murkl.SystemManager1.service");

/// sudo that goes once the password was `right`, asks three times and hands what it runs to
/// `runs`, a program of the sandbox.
const SUDO: &str = r#"stamp="${0%/bin/*}/stamp"
case "$*" in
"--non-interactive --validate") [ -e "$stamp" ]; exit ;;
"--stdin --prompt="*)
    [ ! -e "$stamp" ] || exit 0
    prompt="${2#--prompt=}"
    for _ in 1 2 3; do
        printf %s "$prompt"
        read -r word || exit 1
        if [ "$word" = right ]; then echo >"$stamp"; exit 0; fi
        echo Sorry, try again.
    done
    echo "sudo: 3 incorrect password attempts"
    exit 1 ;;
esac
[ -e "$stamp" ] || exit 1
exec "${0%/*}/runs" "$@""#;

/// Goes on once the test laid out the file `$1`, and ends with the sandbox.
const AWAIT: &str = r#"await() { until [ -e "${0%/bin/*}/$1" ]; do
    [ -d "${0%/*}" ] || exit 1
    /usr/bin/sleep 0.02
done; }"#;

/// A notification server, and the state with a notification it still shows.
const SERVER: &str =
    r#"case "$*" in *GetId) echo 's "bus1"' ;; *GetNameOwner*) echo 's ":1.42"' ;; esac"#;
const STANDING: &str = "notification: 'bus1 :1.42 7'";

struct Bus {
    daemon: Child,
    address: String,
    sandbox: Sandbox,
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

impl Bus {
    /// A bus whose only service is the connector, whose elevated programs do `runs`.
    fn new(name: &str, runs: &str) -> Bus {
        let sandbox = Sandbox::new(&format!("connector-{name}"));
        sandbox.stand_in("sudo", SUDO);
        sandbox.stand_in("runs", &format!("{AWAIT}\n{runs}"));
        sandbox.stand_in(
            "pacman",
            r#"if [ "$*" = "-Q pacman" ]; then echo "pacman 7"; fi"#,
        );
        sandbox.file("home/.arch-os/settings.yaml", "connector: true");
        let program = SERVICE.replace("/usr/bin/system-manager", PROGRAM);
        assert_ne!(program, SERVICE);
        sandbox.file(&format!("services/{NAME}.service"), &program);
        let dir = sandbox.dir.display().to_string();
        let config = format!(
            r#"<busconfig><type>session</type><listen>unix:path={dir}/bus</listen>
            <servicedir>{dir}/services</servicedir><policy context="default">
            <allow user="*"/><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/>
            </policy></busconfig>"#
        );
        let config = sandbox.file("bus.conf", &config);
        let mut daemon = Command::new("/usr/bin/dbus-daemon");
        handed(&mut daemon, &sandbox.dir);
        let mut daemon = daemon
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address"])
            .env_clear()
            .env("PATH", sandbox.path("bin"))
            .env("HOME", sandbox.path("home"))
            .env("XDG_RUNTIME_DIR", sandbox.path("runtime"))
            .env("TMPDIR", sandbox.path("tmp"))
            .env("LC_ALL", "C.UTF-8")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // The address comes once the bus listens, the socket is there before.
        let mut address = String::new();
        let mut out = BufReader::new(daemon.stdout.as_mut().unwrap());
        out.read_line(&mut address).unwrap();
        assert!(address.starts_with("unix:"), "no bus");
        Bus {
            daemon,
            address: address.trim_end().to_string(),
            sandbox,
        }
    }

    fn client(&self) -> Client {
        let mut channel = Channel::open_private(&self.address).unwrap();
        channel.register().unwrap();
        Client(channel.into())
    }

    /// Lets the stand-ins past an `await`.
    fn go(&self, name: &str) {
        self.sandbox.file(name, "");
    }

    fn calls(&self) -> Vec<String> {
        let calls = std::fs::read_to_string(self.sandbox.path("calls")).unwrap_or_default();
        calls.lines().map(settled).collect()
    }

    /// Whether a stand-in was called with a line that starts like this.
    fn called(&self, start: &str) -> bool {
        self.calls().iter().any(|call| call.starts_with(start))
    }

    /// The process of the service.
    fn service(&self, client: &Client) -> u32 {
        let bus = client
            .0
            .with_proxy("org.freedesktop.DBus", "/org/freedesktop/DBus", LONG);
        let asked = bus.method_call(
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            (NAME,),
        );
        let (pid,): (u32,) = asked.unwrap();
        pid
    }
}

/// A value from the bus as JSON, whatever variants it is wrapped in.
fn plain(value: &dyn RefArg) -> Value {
    match value.arg_type() {
        ArgType::Variant => plain(&*value.as_iter().unwrap().next().unwrap().box_clone()),
        ArgType::Boolean => json!(value.as_i64().unwrap() != 0),
        ArgType::Double => json!(value.as_f64().unwrap()),
        ArgType::String => json!(value.as_str().unwrap()),
        ArgType::Array if value.signature().starts_with("a{") => {
            let all: Vec<Value> = value
                .as_iter()
                .unwrap()
                .map(|v| plain(&v.box_clone()))
                .collect();
            let pairs = all
                .chunks(2)
                .map(|kv| (kv[0].as_str().unwrap().to_string(), kv[1].clone()));
            pairs.collect::<serde_json::Map<_, _>>().into()
        }
        ArgType::Array => value
            .as_iter()
            .unwrap()
            .map(|v| plain(&v.box_clone()))
            .collect(),
        _ => json!(value.as_i64().unwrap()),
    }
}

struct Client(Connection);

impl Client {
    fn call<R: ReadAll>(&self, method: &str, args: impl AppendAll) -> Result<R, String> {
        let service = self.0.with_proxy(NAME, PATH, LONG);
        let answer = service.method_call(NAME, method, args);
        answer.map_err(|e: dbus::Error| {
            e.name()
                .unwrap_or_default()
                .rsplit('.')
                .next()
                .unwrap()
                .to_string()
        })
    }

    fn start(&self, operation: &str, args: &[&str]) -> Result<u32, String> {
        self.call("Start", (operation, args.to_vec()))
            .map(|(run,)| run)
    }

    fn read(&self, operation: &str, args: &[&str]) -> Result<Value, String> {
        let answer: Result<(Variant<Box<dyn RefArg>>,), String> =
            self.call("Read", (operation, args.to_vec()));
        answer.map(|(data,)| plain(&data.0))
    }

    fn run(&self) -> Value {
        let service = self.0.with_proxy(NAME, PATH, LONG);
        plain(&service.get::<PropMap>(NAME, "Run").unwrap())
    }

    fn until(&self, awaited: impl Fn(&Value) -> bool) -> Value {
        let since = Instant::now();
        loop {
            let run = self.run();
            if awaited(&run) {
                return run;
            }
            assert!(since.elapsed() < LONG, "{run}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The question open after `last`, of this kind.
    fn asked(&self, last: u32, kind: &str) -> (u32, Value) {
        let run = self.until(|run| {
            run["question"]["id"]
                .as_u64()
                .is_some_and(|id| id != u64::from(last))
        });
        let question = run["question"].clone();
        assert_eq!(question["kind"], kind, "{run}");
        (question["id"].as_u64().unwrap() as u32, question)
    }

    fn password(&self, question: u32, text: &str) {
        let (socket,): (dbus::arg::OwnedFd,) = self.call("Password", (question,)).unwrap();
        UnixStream::from(socket).write_all(text.as_bytes()).unwrap();
    }

    /// Starts an elevated run and gives it the password.
    fn begin(&self, operation: &str, args: &[&str]) -> u32 {
        let run = self.start(operation, args).unwrap();
        let (question, _) = self.asked(0, "password");
        self.password(question, "right\n");
        run
    }
}

/// Everything that crosses the bus from now on.
fn monitored(bus: &Bus) -> impl FnOnce() -> String + use<> {
    let client = bus.client();
    let daemon = client
        .0
        .with_proxy("org.freedesktop.DBus", "/org/freedesktop/DBus", LONG);
    let everything = (Vec::<String>::new(), 0u32);
    let _: () = daemon
        .method_call(
            "org.freedesktop.DBus.Monitoring",
            "BecomeMonitor",
            everything,
        )
        .unwrap();
    let watch = std::thread::spawn(move || {
        let mut seen = String::new();
        let channel = client.0.channel();
        // The bus ends with the test, and the monitor with it: once what came last is read. A
        // message that is there in part only is none yet.
        let mut open = true;
        while open {
            open = channel.read_write(Some(LONG)).is_ok();
            while let Some(message) = channel.pop_message() {
                seen += &format!("{:?}", message.member());
                let mut args = message.iter_init();
                while let Some(arg) = args.get_refarg() {
                    if arg.arg_type() != ArgType::UnixFd {
                        seen += &format!("{arg:?}");
                    }
                    args.next();
                }
            }
        }
        seen
    });
    move || watch.join().unwrap()
}

fn signal(pid: u32, signal: rustix::process::Signal) {
    let pid = rustix::process::Pid::from_raw(pid as i32).unwrap();
    rustix::process::kill_process(pid, signal).unwrap();
}

fn alive(pid: u32) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
    stat.is_ok_and(|stat| !stat.contains(") Z"))
}

fn ends(pid: u32) {
    wait_until("the end of the service", || !alive(pid));
}

/// An update with everything a client meets, held at each stage until the test lets it go.
const UPDATE: &str = r#"echo ':: Starting full system upgrade...'
echo '( 3/12) installing foo...'
await middle
read -r -p ':: Import PGP key ABCD? [Y/n] ' key
echo "key $key"
await end"#;

#[test]
fn the_service_file_starts_the_connector() {
    let lines: Vec<&str> = SERVICE.lines().collect();
    let expected = [
        "[D-BUS Service]",
        &format!("Name={NAME}"),
        "Exec=/usr/bin/system-manager connector",
    ];
    assert_eq!(lines, expected);
    let source = include_str!("../../src/connector/mod.rs");
    assert!(source.contains(&format!("const NAME: &str = \"{NAME}\";")));
    assert!(source.contains(&format!("const CLIENT: &str = \"{CLIENT}\";")));
    let installed = include_str!("../../Makefile");
    assert!(installed.contains(&format!(" assets/{NAME}.service")));
}

#[test]
fn an_update_runs_from_the_password_to_its_end() {
    let bus = Bus::new("update", UPDATE);
    let client = bus.client();
    let seen = monitored(&bus);
    let run = client.start("upgrade run", &[]).unwrap();
    let (first, question) = client.asked(0, "password");
    assert_eq!(
        (&question["rejected"], &question["text"]),
        (&json!(false), &json!("Updating the system"))
    );
    client.password(first, "wrong-secret\n");
    let (second, question) = client.asked(first, "password");
    assert_eq!(question["rejected"], true);
    assert_eq!(
        client.call::<()>("Answer", (first, "y")).unwrap_err(),
        "Stale"
    );
    client.password(second, "right\n");
    let going = client.until(|run| run["done"] == 3);
    assert_eq!(
        (&going["state"], &going["total"]),
        (&json!("running"), &json!(12))
    );
    assert_eq!(going["percent"], 62);
    assert_eq!(
        (&going["step"], &going["item"]),
        (&json!("Official packages"), &json!("foo"))
    );

    // Nobody but root reads the memory with the password.
    let service = bus.service(&client);
    if !rustix::process::geteuid().is_root() {
        assert!(std::fs::File::open(format!("/proc/{service}/environ")).is_err());
        assert!(std::fs::File::open(format!("/proc/{service}/mem")).is_err());
    }
    // Another client takes over the question.
    drop(client);
    let client = bus.client();
    bus.go("middle");
    let (third, question) = client.asked(second, "confirm");
    assert_eq!(question["default"], "y");
    assert_eq!(
        client.call::<()>("Answer", (third, "maybe")).unwrap_err(),
        "InvalidArgs"
    );
    let () = client.call("Answer", (third, "y")).unwrap();
    bus.go("end");
    let end = client.until(|run| run["state"] == "done");
    assert_eq!(
        (&end["id"], &end["operation"]),
        (&json!(run), &json!("upgrade run"))
    );
    let (output,): (Vec<String>,) = client.call("Output", ()).unwrap();
    assert!(output.iter().any(|line| line == "key y"), "{output:?}");
    assert!(bus.calls().iter().any(|call| call == "sudo pacman -Syu"));
    let () = client.call("Dismiss", (run,)).unwrap();
    assert_eq!(client.run(), json!({}));

    let log = std::fs::read_to_string(bus.sandbox.path("home/.arch-os/logs/system-manager.log"));
    let log = log.unwrap();
    assert!(log.contains("upgrade run"));
    drop(bus);
    let seen = seen();
    assert!(seen.contains("PropertiesChanged") && seen.contains("Import PGP key"));
    for secret in ["wrong-secret", "right"] {
        assert!(!log.contains(secret), "{log}");
        assert!(!seen.contains(secret));
    }
}

/// Whether the service runs.
fn owned(client: &Client) -> bool {
    let daemon = client
        .0
        .with_proxy("org.freedesktop.DBus", "/org/freedesktop/DBus", LONG);
    let owned: Result<(bool,), _> =
        daemon.method_call("org.freedesktop.DBus", "NameHasOwner", (NAME,));
    owned.unwrap().0
}

/// The interface on a terminal of its own.
struct Screen {
    program: Child,
    terminal: std::fs::File,
    shown: std::sync::Arc<std::sync::Mutex<vt100::Parser>>,
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

impl Screen {
    fn new(bus: &Bus, page: &str) -> Screen {
        use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC);
        let master = master.unwrap();
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let name = ptsname(&master, Vec::new()).unwrap();
        let size = rustix::termios::Winsize {
            ws_row: 24,
            ws_col: 80,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        rustix::termios::tcsetwinsize(&master, size).unwrap();
        let mut slave = std::fs::File::options();
        let slave = slave.read(true).write(true);
        let slave = slave.open(name.to_str().unwrap()).unwrap();
        let mut program = bus.sandbox.command(&[PROGRAM.into(), page.into()], &[], "");
        program
            .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
            .env("TERM", "xterm-256color")
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        handed(&mut program, &bus.sandbox.dir);
        let terminal = std::fs::File::from(master);
        let cells = |n| std::num::NonZeroU16::new(n).unwrap();
        let shown = vt100::Parser::new(cells(size.ws_row), cells(size.ws_col), 0);
        let shown = std::sync::Arc::new(std::sync::Mutex::new(shown));
        let (mut from, into) = (terminal.try_clone().unwrap(), shown.clone());
        std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = from.read(&mut buf) {
                into.lock().unwrap().process(&buf[..n]);
            }
        });
        Screen {
            program: program.spawn().unwrap(),
            terminal,
            shown,
        }
    }

    fn shows(&self, text: &str) {
        let since = Instant::now();
        loop {
            let shown = self.shown.lock().unwrap().screen().contents();
            if shown.contains(text) {
                return;
            }
            assert!(since.elapsed() < LONG, "no {text:?} in:\n{shown}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn types(&mut self, keys: &str) {
        self.terminal.write_all(keys.as_bytes()).unwrap();
    }

    /// Types the first letter of a password, from which on the kernel has the files of the
    /// process belong to root.
    fn guards_from(&mut self, letter: &str) {
        let memory = format!("/proc/{}/mem", self.program.id());
        let guarded = || std::fs::metadata(&memory).unwrap().uid() == 0;
        assert!(!guarded());
        self.types(letter);
        wait_until("the guard", guarded);
    }
}

#[test]
fn the_interface_follows_and_answers_an_update_another_program_started() {
    let bus = Bus::new("follow", UPDATE);
    let mut screen = Screen::new(&bus, "upgrade");
    // It looks for the run and does not start the service for that.
    screen.shows("Update");
    let client = bus.client();
    wait_until("the listening", || {
        let daemon = client
            .0
            .with_proxy("org.freedesktop.DBus", "/org/freedesktop/DBus", LONG);
        let names: Result<(Vec<String>,), _> =
            daemon.method_call("org.freedesktop.DBus", "ListNames", ());
        // This client and the interface, which listens to the connector and to the desktop.
        names
            .unwrap()
            .0
            .iter()
            .filter(|n| n.starts_with(':'))
            .count()
            == 3
    });
    // A service the bus starts has its name only after a while.
    let since = Instant::now();
    while since.elapsed() < Duration::from_millis(500) {
        assert!(!owned(&client));
        std::thread::sleep(Duration::from_millis(20));
    }

    let run = client.start("upgrade run", &[]).unwrap();
    screen.shows("Authentication required");
    screen.guards_from("w");
    screen.types("rong\r");
    screen.shows("Wrong password.");
    screen.types("right\r");
    screen.shows("3 of 12 done");
    bus.go("middle");
    screen.shows("Import the PGP key ABCD");
    screen.types("\r");
    client.until(|run| run["question"].is_null());
    screen.types("\t");
    screen.shows("key y");
    bus.go("end");
    client.until(|run| run["state"] == "done");
    screen.shows("Done");
    let () = client.call("Dismiss", (run,)).unwrap();
}

#[test]
fn an_update_whose_service_died_shows_as_interrupted() {
    let bus = Bus::new("died", UPDATE);
    let client = bus.client();
    client.begin("upgrade run", &[]);
    let screen = Screen::new(&bus, "upgrade");
    screen.shows("3 of 12 done");
    signal(bus.service(&client), rustix::process::Signal::KILL);
    screen.shows("Operation interrupted");
}

#[test]
fn a_password_typed_before_a_run_is_guarded_from_its_first_letter() {
    let bus = Bus::new("guard", "exit 0");
    let mut screen = Screen::new(&bus, "repair");
    screen.shows("Package management");
    screen.types("\r");
    screen.shows("Authentication required");
    screen.guards_from("w");
}

#[test]
fn every_run_of_the_interface_asks_sudo_anew() {
    let bus = Bus::new("asks-anew", "exit 0");
    let mut screen = Screen::new(&bus, "repair");
    for _ in 0..2 {
        screen.shows("Package management");
        screen.types("\r");
        screen.shows("Enter the sudo password.");
        screen.types("wrong\r");
        screen.shows("Wrong password.");
        screen.types("right\r");
        // How it ends is no matter here.
        screen.shows("Output");
        // The time stamp is that of the terminal of a run.
        std::fs::remove_file(bus.sandbox.path("stamp")).unwrap();
        // A result takes no key at first.
        std::thread::sleep(Duration::from_millis(1000));
        screen.types("\x1b");
    }
    let log = std::fs::read_to_string(bus.sandbox.path("home/.arch-os/logs/system-manager.log"));
    let log = log.unwrap();
    assert!(!log.contains("wrong") && !log.contains("right"), "{log}");
}

#[test]
fn an_update_is_followed_after_the_connector_was_switched_off() {
    let bus = Bus::new("follow-off", UPDATE);
    let client = bus.client();
    client.begin("upgrade run", &[]);
    client.until(|run| run["done"] == 3);
    bus.sandbox
        .file("home/.arch-os/settings.yaml", "connector: false");
    let screen = Screen::new(&bus, "upgrade");
    screen.shows("3 of 12 done");
    bus.go("middle");
    screen.shows("Import the PGP key ABCD");
}

/// A service of the test in place of the connector fails the first answer and is past the
/// question at the second.
#[test]
fn an_answer_that_failed_is_asked_for_again_and_one_too_late_is_not() {
    use dbus::channel::{MatchingReceiver, Sender};
    use std::sync::{Arc, atomic::AtomicUsize, atomic::Ordering};
    let bus = Bus::new("answer-failed", "exit 0");
    let service = bus.client();
    service.0.request_name(NAME, false, false, true).unwrap();
    let answers = Arc::new(AtomicUsize::new(0));
    let count = answers.clone();
    let serve = move |call: dbus::Message, bus: &Connection| {
        let record = |pairs: &[(&str, &str)]| -> PropMap {
            let held = |text: &str| Variant(Box::new(text.to_string()) as Box<dyn RefArg>);
            let pairs = pairs.iter().map(|(k, v)| (k.to_string(), held(v)));
            pairs.collect()
        };
        let answer = match call.member().as_deref() {
            Some("Get") => {
                let mut question = record(&[
                    ("kind", "confirm"),
                    ("text", "Import it?"),
                    ("default", "y"),
                ]);
                question.insert("id".into(), Variant(Box::new(8i64)));
                let mut run = record(&[
                    ("operation", "upgrade run"),
                    ("title", "Updating"),
                    ("state", "running"),
                ]);
                run.insert("id".into(), Variant(Box::new(7i64)));
                run.insert("question".into(), Variant(Box::new(question)));
                call.method_return().append1(Variant(run))
            }
            _ => {
                let error = match count.fetch_add(1, Ordering::Relaxed) {
                    0 => format!("{NAME}.Error.Failed"),
                    _ => format!("{NAME}.Error.Stale"),
                };
                call.error(&error.into(), c"why")
            }
        };
        bus.send(answer).unwrap();
        true
    };
    let calls = dbus::message::MatchRule::new_method_call();
    service.0.start_receive(calls, Box::new(serve));
    let mut screen = Screen::new(&bus, "upgrade");
    // Presses Enter now and then, as one held would answer nothing.
    let mut presses = |answered: usize| {
        for _ in 0..5 {
            screen.types("\r");
            let since = Instant::now();
            while since.elapsed() < Duration::from_secs(1) {
                service.0.process(Duration::from_millis(20)).unwrap();
            }
            if answers.load(Ordering::Relaxed) == answered {
                return true;
            }
        }
        false
    };
    assert!(presses(1), "no answer");
    assert!(presses(2), "not asked again");
    assert!(!presses(3), "asked again after the question was over");
}

/// Starts the one failed service in the interface, whose systemctl then does `starts`, and lets
/// `meanwhile` act on that run. How often its end was announced.
fn announced(name: &str, on: bool, starts: &str, meanwhile: impl FnOnce(&Bus, Screen)) -> usize {
    use std::sync::{Arc, atomic::AtomicUsize, atomic::Ordering};
    let bus = Bus::new(name, "exit 0");
    let settings = format!("connector: {on}");
    bus.sandbox.file("home/.arch-os/settings.yaml", &settings);
    let units = r#"case "$*" in
        *list-unit-files*) echo '[]' ;;
        "--user list-units"*) echo '[{"unit":"a.service","load":"loaded","active":"failed"}]' ;;
        *list-units*) echo '[]' ;;
        "--user start"*) STARTS ;;
    esac"#;
    let units = units.replace("STARTS", starts);
    bus.sandbox
        .stand_in("systemctl", &format!("{AWAIT}\n{units}"));
    let client = bus.client();
    let told = Arc::new(AtomicUsize::new(0));
    let count = told.clone();
    let rule = dbus::message::MatchRule::new_signal(NAME, "Changed").with_path(PATH);
    let heard = move |(): (), _: &Connection, _: &dbus::Message| {
        count.fetch_add(1, Ordering::Relaxed);
        true
    };
    client.0.add_match(rule, heard).unwrap();

    let mut screen = Screen::new(&bus, "services");
    screen.shows("Failed");
    screen.types("\r");
    screen.shows("Start");
    // A second Enter this soon would count as the first one held.
    screen.types("l");
    wait_until("the run", || bus.called("systemctl --user start"));
    meanwhile(&bus, screen);
    let since = Instant::now();
    while since.elapsed() < Duration::from_millis(500) {
        client.0.process(Duration::from_millis(20)).unwrap();
    }
    assert!(!owned(&client));
    told.load(Ordering::Relaxed)
}

#[test]
fn a_run_of_the_interface_is_announced_with_the_connector_on_and_starts_no_service() {
    for on in [true, false] {
        let name = format!("announced-{on}");
        let told = announced(&name, on, "exit 0", |_, screen| screen.shows("Done"));
        assert_eq!(told, usize::from(on));
    }
}

#[test]
fn an_update_of_the_interface_is_announced_once_a_check_sees_it_and_at_its_end() {
    let bus = Bus::new("announced-update", "await go");
    bus.sandbox.stand_in("checkupdates", "echo 'foo 1 -> 2'");
    let client = bus.client();
    let told = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = told.clone();
    let rule = dbus::message::MatchRule::new_signal(NAME, "Changed").with_path(PATH);
    let heard = move |(): (), _: &Connection, _: &dbus::Message| {
        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        true
    };
    client.0.add_match(rule, heard).unwrap();
    let times = |n: usize| {
        wait_until("the signal", || {
            client.0.process(Duration::from_millis(20)).unwrap();
            told.load(std::sync::atomic::Ordering::Relaxed) == n
        })
    };
    let lock = bus.sandbox.file("runtime/system-manager-upgrade.lock", "");
    let lock = std::fs::File::open(lock).unwrap();
    let mut screen = Screen::new(&bus, "upgrade");
    screen.shows("Install now");
    screen.types("\r");
    screen.shows("Password");
    screen.types("right\r");
    times(1);
    let free = rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive);
    assert!(free.is_err(), "told before the run holds its lock");
    let before = bus
        .calls()
        .iter()
        .filter(|c| c.contains("checkupdates"))
        .count();
    let (status,): (PropMap,) = client.call("Check", ()).unwrap();
    assert_eq!(status["running"].0.as_str(), Some("upgrade"));
    assert!(!status.contains_key("updates"));
    let after = bus
        .calls()
        .iter()
        .filter(|c| c.contains("checkupdates"))
        .count();
    assert_eq!(before, after);
    bus.go("go");
    screen.shows("Done");
    times(2);
}

#[test]
fn a_failure_of_the_interface_is_logged_once_with_the_connector_on() {
    let bus = Bus::new(
        "failure",
        "echo 'error: failed to init transaction (unable to lock database)'; exit 1",
    );
    bus.sandbox.stand_in("checkupdates", "echo 'foo 1 -> 2'");
    let mut screen = Screen::new(&bus, "upgrade");
    screen.shows("Install now");
    screen.types("\r");
    screen.shows("Password");
    screen.types("right\r");
    screen.shows("Package database locked");
    let log = bus.sandbox.path("home/.arch-os/logs/system-manager.log");
    let log = std::fs::read_to_string(log).unwrap();
    let kept = log.lines().filter(|line| line.contains(" FAIL "));
    let kept = kept.filter(|line| line.contains(" upgrade run: "));
    assert_eq!(kept.count(), 1, "{log}");
}

#[test]
fn an_update_of_the_interface_tells_how_it_stands_until_it_leaves_the_bus() {
    for on in [true, false] {
        let bus = Bus::new(&format!("progress-{on}"), UPDATE);
        let settings = format!("connector: {on}");
        bus.sandbox.file("home/.arch-os/settings.yaml", &settings);
        bus.sandbox.stand_in("checkupdates", "echo 'foo 1 -> 2'");
        let client = bus.client();
        let told = std::sync::Arc::new(std::sync::Mutex::new(None));
        let rule = dbus::message::MatchRule::new_signal(NAME, "Progress").with_path(PATH);
        let last = told.clone();
        let heard = move |(run,): (PropMap,), _: &Connection, msg: &dbus::Message| {
            *last.lock().unwrap() = Some((plain(&run), msg.sender().unwrap().to_string()));
            true
        };
        client.0.add_match(rule, heard).unwrap();
        let until = |awaited: &dyn Fn(&Value) -> bool| {
            wait_until("the progress", || {
                client.0.process(Duration::from_millis(20)).unwrap();
                told.lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|(run, _)| awaited(run))
            });
            told.lock().unwrap().clone().unwrap()
        };
        let mut screen = Screen::new(&bus, "upgrade");
        screen.shows("Install now");
        screen.types("\r");
        screen.shows("Password");
        screen.types("right\r");
        if !on {
            bus.go("middle");
            screen.shows("Import the PGP key");
            client.0.process(Duration::from_millis(500)).unwrap();
            assert_eq!(*told.lock().unwrap(), None);
            continue;
        }
        let (run, sender) = until(&|run| run["phase"] == "Installing");
        let expected = json!({
            "state": "running", "operation": "upgrade run", "title": "Updating the system",
            "step": "Official packages", "phase": "Installing", "done": 3, "total": 12,
            "item": "foo", "percent": run["percent"], "risk": run["risk"],
        });
        assert_eq!(run, expected);
        assert!(run["percent"].as_i64().unwrap() > 0);
        bus.go("middle");
        let (run, _) = until(&|run| run["question"].is_object());
        assert_eq!(
            run["question"],
            json!({"text": "Import the PGP key ABCD? of ?"})
        );
        // Who starts to listen meanwhile hears it as well.
        *told.lock().unwrap() = None;
        assert_eq!(until(&|_| true).0, run);
        screen.types("\r");
        until(&|run| run["question"].is_null());
        let daemon = client
            .0
            .with_proxy("org.freedesktop.DBus", "/org/freedesktop/DBus", LONG);
        let there = || {
            let asked = daemon.method_call("org.freedesktop.DBus", "NameHasOwner", (&*sender,));
            asked.is_ok_and(|(there,): (bool,)| there)
        };
        assert!(there());
        bus.go("end");
        screen.shows("Done");
        let (end, _) = until(&|run| run["state"] != "running");
        let expected = json!({
            "state": "done", "operation": "upgrade run", "title": "Updating the system",
        });
        assert_eq!(end, expected);
        wait_until("the end of the sender", || !there());
    }
}

#[test]
fn a_run_the_interface_was_left_with_is_announced_at_its_end() {
    let told = announced("left", true, "await go", |bus, mut screen| {
        let pid = rustix::process::Pid::from_child(&screen.program);
        rustix::process::kill_process(pid, rustix::process::Signal::HUP).unwrap();
        screen.shows("waiting for the run to end");
        bus.go("go");
        assert!(screen.program.wait().unwrap().success());
    });
    assert_eq!(told, 1);
}

/// No page is left to read what the run installed.
#[test]
fn the_end_of_a_run_the_interface_was_left_with_closes_the_notification_of_updates() {
    for (checked, closes) in [("exit 2", true), ("echo 'foo 1 -> 2'", false)] {
        announced("left-notified", false, "await go", |bus, mut screen| {
            let sandbox = &bus.sandbox;
            sandbox.stand_in("busctl", SERVER);
            sandbox.stand_in("checkupdates", checked);
            sandbox.file("home/.arch-os/state.yaml", STANDING);
            let pid = rustix::process::Pid::from_child(&screen.program);
            rustix::process::kill_process(pid, rustix::process::Signal::HUP).unwrap();
            screen.shows("waiting for the run to end");
            let closed = || {
                bus.calls()
                    .iter()
                    .any(|c| c.ends_with("CloseNotification u 7"))
            };
            assert!(!closed());
            bus.go("go");
            assert!(screen.program.wait().unwrap().success());
            assert_eq!(closed(), closes, "{checked}");
        });
    }
}

#[test]
fn the_update_page_offers_none_while_another_manager_updates() {
    let bus = Bus::new("elsewhere", "exit 0");
    bus.sandbox.stand_in("checkupdates", "echo 'foo 1 -> 2'");
    let lock = bus.sandbox.file("runtime/system-manager-upgrade.lock", "");
    let lock = std::fs::File::open(lock).unwrap();
    let hold = || rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive).unwrap();
    let screen = Screen::new(&bus, "upgrade");
    screen.shows("Install now");
    // On the page that is open, and on the one opened meanwhile.
    hold();
    screen.shows("Another operation running");
    let late = Screen::new(&bus, "upgrade");
    late.shows("Another operation running");
    for screen in [&screen, &late] {
        let shown = screen.shown.lock().unwrap().screen().contents();
        assert!(
            !shown.contains("Install now") && !shown.contains("foo"),
            "{shown}"
        );
    }
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::Unlock).unwrap();
    screen.shows("Install now");
    late.shows("Install now");
}

#[test]
fn the_interface_switches_the_timer_only_by_settings_it_can_read() {
    let bus = Bus::new("timer", "exit 0");
    bus.sandbox.stand_in("env", r#"exec /usr/bin/env "$@""#);
    let settings = bus.sandbox.path("home/.arch-os/settings.yaml");
    let switches = format!(
        r#"case "$*" in *system-manager-notify.timer)
            echo "$2 $(/usr/bin/grep -c mistyped '{settings}')" >>"${{0%/bin/*}}/switched" ;;
        esac"#
    );
    bus.sandbox.stand_in("systemctl", &switches);
    bus.sandbox
        .file("home/.arch-os/state.yaml", "timer: daily\n");
    bus.sandbox
        .file("home/.arch-os/settings.yaml", "mistyped: true\n");
    let mut screen = Screen::new(&bus, "settings");
    // Behind the probe, which the timer follows. What is missing depends on the machine.
    screen.shows("needs ");
    std::thread::sleep(Duration::from_millis(500));
    bus.sandbox
        .file("home/.arch-os/settings.yaml", "notify: off\n");
    screen.types("h");
    let switched = || std::fs::read_to_string(bus.sandbox.path("switched")).unwrap_or_default();
    // The start page takes the key once its own readings are through.
    let since = Instant::now();
    while switched().is_empty() && since.elapsed() < LONG {
        screen.types("r");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(switched(), "disable 0\n");
}

/// Its end shows only a moment after the program is gone, for its last output.
#[test]
fn a_run_that_ended_right_before_the_interface_is_announced() {
    let starts = r#"echo $PPID >"${0%/bin/*}/operation""#;
    let told = announced("ended", true, starts, |bus, mut screen| {
        let noted = || std::fs::read_to_string(bus.sandbox.path("operation")).ok();
        let operation = || noted()?.trim().parse::<u32>().ok();
        wait_until("the operation", || operation().is_some());
        ends(operation().unwrap());
        let pid = rustix::process::Pid::from_child(&screen.program);
        rustix::process::kill_process(pid, rustix::process::Signal::HUP).unwrap();
        assert!(screen.program.wait().unwrap().success());
    });
    assert_eq!(told, 1);
}

#[test]
fn a_connector_switched_off_only_sees_its_run_to_the_end() {
    let bus = Bus::new("off", "await go");
    let settings = |text: &str| bus.sandbox.file("home/.arch-os/settings.yaml", text);
    let client = bus.client();
    let refuses = || {
        let reading = client.read("system state", &[]).unwrap_err();
        let check = client.call::<(PropMap,)>("Check", ()).unwrap_err();
        let list = client.call::<(Vec<PropMap>,)>("Operations", ());
        let run = client.start("packages remove", &["foo"]).unwrap_err();
        assert_eq!([reading, check, list.unwrap_err(), run], ["Disabled"; 4]);
    };
    for off in ["", "connector: false", "connector: maybe"] {
        settings(off);
        refuses();
    }
    assert!(bus.calls().is_empty(), "{:?}", bus.calls());

    settings("connector: true");
    client.read("system state", &[]).unwrap();
    let run = client.start("packages remove", &["foo"]).unwrap();
    let (question, _) = client.asked(0, "password");
    settings("");
    refuses();
    client.password(question, "right\n");
    client.until(|run| run["state"] == "running");
    bus.go("go");
    client.until(|run| run["state"] == "done");
    let () = client.call("Dismiss", (run,)).unwrap();
}

#[test]
fn one_run_at_a_time_and_a_failure_stays_until_dismissed() {
    let bus = Bus::new(
        "failure",
        "await go; echo 'error: failed to init transaction (unable to lock database)'; exit 1",
    );
    let client = bus.client();
    let run = client.begin("packages remove", &["foo"]);
    client.until(|run| run["state"] == "running");
    for operation in ["packages remove", "services user"] {
        assert_eq!(client.start(operation, &["foo"]).unwrap_err(), "Busy");
    }
    assert_eq!(client.call::<()>("Dismiss", (run,)).unwrap_err(), "Busy");
    // Reading goes on beside it.
    assert_eq!(client.read("system state", &[]).unwrap()["pacman"], "7");
    let mut second = Command::new(PROGRAM);
    let second = second
        .arg("connector")
        .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
        .env("HOME", bus.sandbox.path("home"))
        .env("XDG_RUNTIME_DIR", bus.sandbox.path("runtime"));
    let refused: ExitStatus = second.stderr(Stdio::null()).status().unwrap();
    assert_eq!(refused.code(), Some(1));
    bus.go("go");
    let failed = client.until(|run| run["state"] == "failed");
    assert_eq!(
        (&failed["headline"], &failed["page"]),
        (&json!("Package database locked"), &json!("repair"))
    );
    let log = bus.sandbox.path("home/.arch-os/logs/system-manager.log");
    let log = std::fs::read_to_string(log).unwrap();
    let kept = log.lines().filter(|line| line.contains(" FAIL "));
    let kept = kept.filter(|line| line.ends_with(", Package database locked"));
    assert_eq!(kept.count(), 1, "{log}");
    assert_eq!(client.call::<()>("Stop", (run,)).unwrap_err(), "Stale");
    let () = client.call("Dismiss", (run,)).unwrap();
    assert_eq!(client.run(), json!({}));
}

#[test]
fn a_stop_ends_the_run_and_the_next_asks_again() {
    let bus = Bus::new("stop", "await never");
    let client = bus.client();
    let run = client.begin("packages remove", &["foo"]);
    wait_until("the program to stop", || bus.called("runs"));
    let () = client.call("Stop", (run,)).unwrap();
    assert_eq!(
        client.until(|run| run["state"] == "stopped")["headline"],
        "Stopped"
    );
    // The time stamp of sudo is over.
    std::fs::remove_file(bus.sandbox.path("stamp")).unwrap();
    let next = client.start("packages remove", &["foo"]).unwrap();
    let (question, asked) = client.asked(0, "password");
    assert_eq!(asked["rejected"], false);
    // Left at the second question.
    client.password(question, "wrong\n");
    client.asked(question, "password");
    let () = client.call("Stop", (next,)).unwrap();
    assert_eq!(client.run(), json!({}));
}

#[test]
fn checks_at_once_see_no_run_in_each_other() {
    let bus = Bus::new("checks", "exit 0");
    let client = bus.client();
    client.begin("packages remove", &["foo"]);
    client.until(|run| run["state"] == "done");
    // The lock of a run that ended goes a moment later.
    wait_until("the end of the lock", || {
        let (status,): (PropMap,) = client.call("Check", ()).unwrap();
        !status.contains_key("running")
    });
    std::thread::scope(|clients| {
        for _ in 0..8 {
            clients.spawn(|| {
                let client = bus.client();
                for _ in 0..12 {
                    let (status,): (PropMap,) = client.call("Check", ()).unwrap();
                    assert!(!status.contains_key("running"), "{status:?}");
                }
            });
        }
    });
}

#[test]
fn a_reading_probes_only_what_it_is_given() {
    let bus = Bus::new("probe", "exit 0");
    bus.sandbox.stand_in("timeout", r#"shift; "$@""#);
    bus.sandbox.stand_in("vim", "exit 0");
    helper(
        &bus.sandbox,
        "paru",
        "exit 9",
        "exit 0",
        "echo 'bar 1 -> 2'",
    );
    bus.sandbox.stand_in("checkupdates", "exit 2");
    let client = bus.client();
    client.read("system state", &[]).unwrap();
    assert!(!bus.called("timeout"), "{:?}", bus.calls());
    let pending = client.read("upgrade list", &[]).unwrap();
    assert_eq!(pending["updates"][0]["name"], "bar");
    assert!(bus.called("timeout 10 paru --version"));
    assert!(!bus.called("timeout 10 vim"), "{:?}", bus.calls());
    let (status,): (PropMap,) = client.call("Check", ()).unwrap();
    assert!(status.contains_key("updates"), "{status:?}");
    assert!(bus.called("timeout 10 vim --version"));
}

#[test]
fn a_check_tells_what_needs_attention_and_what_it_could_not_read() {
    let bus = Bus::new("check", "exit 0");
    let sandbox = &bus.sandbox;
    sandbox.stand_in("timeout", r#"shift; "$@""#);
    // Four of the sources end only once each of them has started.
    let met = r#"meet() {
        : >"${0%/bin/*}/met-$1"
        for _ in {1..150}; do
            met=("${0%/bin/*}"/met-*)
            if [ "${#met[@]}" -ge 4 ]; then return; fi
            /usr/bin/sleep 0.02
        done
        exit 1
    }"#;
    let item = |name: &str| {
        format!("<item><title>{name}</title><link>https://archlinux.org/news/{name}/</link></item>")
    };
    let feed = format!("<rss>{}{}{}</rss>", item("new"), item("read"), item("old"));
    sandbox.stand_in("curl", &format!("{met}\nmeet news; echo '{feed}'"));
    let read = "news-read:\n- https://archlinux.org/news/read/\n";
    sandbox.file("home/.arch-os/state.yaml", read);
    // One service failed, and those of the user are not told.
    let units = r#"case "$*" in
        --user*) exit 1 ;;
        *list-unit-files*) echo '[]' ;;
        *list-units*) meet services
            echo '[{"unit":"a.service","load":"loaded","active":"failed"},
            {"unit":"b.service","load":"loaded","active":"active"}]' ;;
    esac"#;
    sandbox.stand_in("systemctl", &format!("{met}\n{units}"));
    let files = "printf '%s\\n' /etc/a.pacnew /etc/b.pacnew /etc/c.pacsave";
    sandbox.stand_in("pacdiff", &format!("{met}\nmeet pacnew; {files}"));
    let devices = r#"{"Devices":[{"Name":"UEFI","Version":"1","Releases":[{"Version":"2"}]}]}"#;
    let listed = r#"if [ "$1" = get-updates ]; then meet firmware; fi"#;
    sandbox.stand_in("fwupdmgr", &format!("{met}\n{listed}; echo '{devices}'"));
    sandbox.stand_in("checkupdates", "echo 'foo 1 -> 2'");
    sandbox.stand_in("pacman", "echo 'pacman 7.1.0-2'");
    sandbox.logged(&["transaction started", "upgraded foo (0-1 -> 1-1)"]);
    let (status,): (PropMap,) = bus.client().call("Check", ()).unwrap();
    let status = status
        .iter()
        .map(|(key, value)| (key.clone(), plain(&value.0)));
    let status: serde_json::Map<String, Value> = status.collect();
    let notice = |page: &str, title: &str, text: &str, level: &str| json!({"page": page, "title": title, "text": text, "level": level});
    let update = json!({
        "source": "repo", "name": "foo", "old": "1", "new": "2", "title": "", "branch": "",
    });
    let expected = json!({
        "updates": [update],
        "failed": [],
        "review": true,
        "unknown": {"services list": "Listing the services failed"},
        "notices": [
            notice("finish", "Finish update", "required", "error"),
            notice("news", "News", "2 unread", "warning"),
            notice("services", "Services", "1 failed", "error"),
            notice("pacnew", "Config updates", "3 open", "warning"),
            notice("firmware", "Firmware", "1 update", "info"),
        ],
    });
    assert_eq!(Value::from(status), expected);
}

#[test]
fn an_update_that_leaves_the_aur_to_its_review_is_done() {
    let bus = Bus::new("left-out", "exit 0");
    bus.sandbox.stand_in("timeout", r#"shift; "$@""#);
    bus.sandbox.stand_in("pgrep", "exit 1");
    helper(
        &bus.sandbox,
        "paru",
        "exit 9",
        "exit 0",
        "echo 'bar 1 -> 2'",
    );
    let client = bus.client();
    client.begin("upgrade run", &[]);
    let end = client.until(|run| ["done", "failed"].map(Value::from).contains(&run["state"]));
    assert_eq!(
        (&end["state"], &end["headline"], &end["explanation"]),
        (
            &json!("done"),
            &json!("AUR updates left out"),
            &json!("Everything else is up to date.")
        )
    );
}

#[test]
fn an_update_without_the_review_asks_for_the_password_alone() {
    let agree = "read -r -p ':: Proceed with installation? [Y/n] ' yes; [ \"$yes\" = y ]";
    // What each prints behind the question, as its `ask` or `ContinueTask` does.
    for (name, tag) in [("paru", "[y/N]: "), ("yay", "[y/N] ")] {
        let bus = Bus::new(&format!("automatic-{name}"), &format!("{agree} || exit 1"));
        let settings = format!("connector: true\naur-review: false\naur-helper: {name}");
        bus.sandbox.file("home/.arch-os/settings.yaml", &settings);
        bus.sandbox.stand_in("timeout", r#"shift; "$@""#);
        bus.sandbox.stand_in("pgrep", "exit 1");
        let remove = format!("read -r -p ':: Remove make dependencies after install? {tag}' yes");
        let update = format!("{remove}; echo \"removes $yes\"; {agree} && echo built");
        helper(&bus.sandbox, name, &update, "exit 0", "exit 0");
        let client = bus.client();
        client.begin("upgrade run", &[]);
        // The question answered with the password may still show at first.
        let end = client.until(|run| {
            let asked = run["question"]["kind"].as_str().unwrap_or("");
            assert!(["password", ""].contains(&asked), "{name}: {run}");
            ["done", "failed"].map(Value::from).contains(&run["state"])
        });
        assert_eq!(
            (&end["state"], &end["headline"]),
            (&json!("done"), &Value::Null)
        );
        let (output,): (Vec<String>,) = client.call("Output", ()).unwrap();
        for line in ["removes n", "built"] {
            assert!(output.iter().any(|said| said == line), "{output:?}");
        }
    }
}

#[test]
fn a_check_says_why_the_updates_are_unknown() {
    let bus = Bus::new("unknown", "exit 0");
    bus.sandbox.stand_in("checkupdates", "exit 1");
    let (status,): (PropMap,) = bus.client().call("Check", ()).unwrap();
    assert!(!status.contains_key("updates"));
    assert_eq!(
        plain(&status["unknown"].0)["upgrade list"],
        "Update check failed\nMirrors unreachable."
    );
}

#[test]
fn a_check_without_updates_closes_their_notification() {
    let bus = Bus::new("withdrawn", "exit 0");
    let sandbox = &bus.sandbox;
    sandbox.stand_in("busctl", SERVER);
    let closed = |updates: &str| {
        sandbox.file("home/.arch-os/state.yaml", STANDING);
        sandbox.stand_in("checkupdates", updates);
        let (_,): (PropMap,) = bus.client().call("Check", ()).unwrap();
        let state = std::fs::read_to_string(sandbox.path("home/.arch-os/state.yaml")).unwrap();
        let close = |call: &String| call.contains("CloseNotification u 7");
        (bus.calls().iter().any(close), !state.contains("bus1"))
    };
    assert_eq!(closed("echo 'foo 1 -> 2'"), (false, false));
    // Out of reach is not up to date.
    assert_eq!(closed("exit 1"), (false, false));
    assert_eq!(closed("exit 2"), (true, true));
}

#[test]
fn a_mirror_list_is_saved_as_the_client_sent_it() {
    let kept = r#"if [ "$1" = install ]; then /usr/bin/cp -- "${@: -2:1}" "${0%/bin/*}/saved"; fi"#;
    let bus = Bus::new("mirrors", kept);
    let client = bus.client();
    let list = "# Germany\nServer = https://example.org/$repo\n";
    client.begin("mirrors save", &[list]);
    client.until(|run| run["state"] == "done");
    assert_eq!(
        std::fs::read_to_string(bus.sandbox.path("saved")).unwrap(),
        list
    );
    // sudo still knows the password.
    client
        .start("mirrors save", &["Server = a\nInclude = /tmp/a\n"])
        .unwrap();
    let failed = client.until(|run| run["state"] == "failed");
    assert_eq!(failed["headline"], "Mirror list with other settings");
}

/// A service of the test in place of the portal, as the desktop has it.
struct Portal(Client);

impl Portal {
    fn new(bus: &Bus) -> Portal {
        let portal = bus.client();
        let name = "org.freedesktop.portal.Desktop";
        portal.0.request_name(name, false, false, true).unwrap();
        Portal(portal)
    }

    /// The next hold of a logout it is asked for: by whom and why.
    fn held(&self) -> Option<(String, String)> {
        let next = || self.0.0.channel().blocking_pop_message(LONG / 20).unwrap();
        let mut named = None;
        while let Some(call) = next() {
            if call.member().as_deref() == Some("Register") {
                let who = call.sender().unwrap().to_string();
                named = Some((who, call.read1::<String>().unwrap()));
            }
            if call.member().as_deref() == Some("Inhibit") {
                let who = call.sender().unwrap().to_string();
                let app = "system-manager".to_string();
                assert_eq!(named, Some((who, app)), "no menu entry named");
                let (_, what, options): (String, u32, PropMap) = call.read3().unwrap();
                assert_eq!(what, 1, "no logout");
                let why = options["reason"].0.as_str().unwrap().to_string();
                return Some((call.sender().unwrap().to_string(), why));
            }
        }
        None
    }

    /// Whether who asked is still on the bus, for which the portal keeps the hold.
    fn keeps(&self, who: &str) -> bool {
        let bus = "org.freedesktop.DBus";
        let daemon = self.0.0.with_proxy(bus, "/org/freedesktop/DBus", LONG);
        let there: (bool,) = daemon.method_call(bus, "NameHasOwner", (who,)).unwrap();
        there.0
    }
}

#[test]
fn a_run_that_elevates_holds_a_logout_off_until_it_ends() {
    let bus = Bus::new("logout", "await go");
    bus.sandbox.file("stamp", "");
    let portal = Portal::new(&bus);
    let start = |also: &[(&str, &str)]| {
        let op = as_program("packages remove foo");
        let mut run = bus.sandbox.command(&op, &[RUN, also].concat(), "");
        run.env("DBUS_SESSION_BUS_ADDRESS", &bus.address);
        handed(&mut run, &bus.sandbox.dir);
        run.stderr(Stdio::null()).spawn().unwrap()
    };
    // Whoever started it may be gone.
    let mut run = start(&[]);
    let (who, why) = portal.held().expect("a hold");
    assert_eq!(why, "Test");
    wait_until("the program", || bus.called("runs"));
    assert!(portal.keeps(&who));
    // Over SSH the logout of the desktop ends nothing.
    let mut remote = start(&[("SSH_CONNECTION", "a 1 b 22")]);
    assert_eq!(portal.held(), None);
    bus.go("go");
    assert!(run.wait().unwrap().success() && remote.wait().unwrap().success());
    wait_until("the end of the hold", || !portal.keeps(&who));
}

#[test]
fn a_run_of_the_connector_holds_a_logout_off_once() {
    let bus = Bus::new("logout-once", "await go");
    let portal = Portal::new(&bus);
    let client = bus.client();
    client.begin("packages remove", &["foo"]);
    client.until(|run| run["state"] == "running");
    let held: Vec<_> = std::iter::from_fn(|| portal.held()).collect();
    let held: Vec<_> = held.iter().filter(|(who, _)| portal.keeps(who)).collect();
    let [(who, why)] = held[..] else {
        panic!("{held:?}");
    };
    assert_eq!(why, "Removing");
    bus.go("go");
    client.until(|run| run["state"] == "done");
    wait_until("the end of the hold", || !portal.keeps(who));
}

#[test]
fn asked_to_end_the_service_waits_for_its_run() {
    let bus = Bus::new(
        "terminated",
        "await go; echo done >\"${0%/bin/*}/finished\"",
    );
    let client = bus.client();
    client.begin("packages remove", &["foo"]);
    client.until(|run| run["state"] == "running");
    let service = bus.service(&client);
    signal(service, rustix::process::Signal::TERM);
    std::thread::sleep(Duration::from_millis(400));
    assert!(alive(service));
    assert_eq!(
        client.start("packages remove", &["foo"]).unwrap_err(),
        "Busy"
    );
    bus.go("go");
    ends(service);
    assert!(bus.sandbox.dir.join("finished").exists());
    assert_eq!(
        std::fs::read_dir(bus.sandbox.path("tmp")).unwrap().count(),
        0
    );
}

#[test]
fn asked_to_end_the_service_waits_for_no_reading() {
    let bus = Bus::new("terminated-reading", "exit 0");
    bus.sandbox
        .stand_in("pacman", &format!("{AWAIT}\n[ \"$1\" != -Ss ] || await go"));
    let client = bus.client();
    client.run();
    let service = bus.service(&client);
    std::thread::scope(|other| {
        other.spawn(|| bus.client().read("packages search", &["foo"]));
        wait_until("the reading", || bus.called("pacman -Ss"));
        signal(service, rustix::process::Signal::TERM);
        ends(service);
        bus.go("go");
    });
}

#[test]
fn a_lost_bus_leaves_the_run_its_work() {
    let mut bus = Bus::new("lost", "await go; echo done >\"${0%/bin/*}/finished\"");
    let client = bus.client();
    client.begin("packages remove", &["foo"]);
    client.until(|run| run["state"] == "running");
    let service = bus.service(&client);
    bus.daemon.kill().unwrap();
    bus.daemon.wait().unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert!(alive(service));
    bus.go("go");
    ends(service);
    assert!(bus.sandbox.dir.join("finished").exists());
}

#[test]
fn calls_at_random_leave_the_run_alone() {
    let bus = Bus::new("random", "await go");
    let client = bus.client();
    let run = client.begin("packages remove", &["foo"]);
    client.until(|run| run["state"] == "running");
    std::thread::scope(|all| {
        for seed in 0..4u32 {
            let bus = &bus;
            all.spawn(move || {
                let client = bus.client();
                let mut drawn = seed.wrapping_mul(2654435761) | 1;
                for _ in 0..150 {
                    drawn ^= drawn << 13;
                    drawn ^= drawn >> 17;
                    drawn ^= drawn << 5;
                    let refused = match drawn % 7 {
                        0 => client.call::<()>("Answer", (drawn, "y")),
                        1 => client
                            .call::<(dbus::arg::OwnedFd,)>("Password", (drawn,))
                            .map(drop),
                        2 => client.call::<()>("Stop", (run ^ (drawn | 1 << 31),)),
                        3 => client.call::<()>("Dismiss", (drawn,)),
                        4 => client.start("upgrade run", &["--reviewed"]).map(drop),
                        5 => client.read("upgrade run", &[]).map(drop),
                        _ => client
                            .read("system state", &["x"])
                            .map(drop)
                            .and(Err("read".into())),
                    };
                    let why = refused.unwrap_err();
                    let known = ["Stale", "Busy", "InvalidArgs", "read", "LimitsExceeded"];
                    assert!(known.contains(&&*why), "{why}");
                }
            });
        }
    });
    assert_eq!(client.run()["state"], "running");
    bus.go("go");
    client.until(|run| run["state"] == "done");
}

const CLIENT: &str = "io.github.murkl.SystemManager1.Client";

/// Where a click on the notification of an update leads, `update` to the run of the connector and
/// `window` to the page. A client is there and the news are read, but for what `lay` changes.
fn clicked(name: &str, action: &str, lay: impl FnOnce(&Bus, &Client)) -> &'static str {
    let bus = Bus::new(&format!("button-{name}"), "exit 0");
    let sandbox = &bus.sandbox;
    let answered = format!("*notify-send*) echo 17 >&4; echo {action} ;;");
    let passed = r#"*) shift; "$@" ;;"#;
    sandbox.stand_in(
        "timeout",
        &format!("case \"$*\" in {answered} {passed} esac"),
    );
    sandbox.stand_in("notify-send", "exit 0");
    sandbox.stand_in("busctl", SERVER);
    sandbox.stand_in("systemd-run", "exit 0");
    sandbox.stand_in("checkupdates", "echo 'foo 1 -> 2'");
    helper(sandbox, "paru", "exit 0", "exit 0", "echo 'bar 1 -> 2'");
    let feed = "<rss><item><link>https://archlinux.org/news/new/</link></item></rss>";
    sandbox.stand_in("curl", &format!("echo '{feed}'"));
    let read = "news-read:\n- https://archlinux.org/news/new/\n";
    sandbox.file("home/.arch-os/state.yaml", read);
    sandbox.file("runtime/display", "");
    let client = bus.client();
    client.0.request_name(CLIENT, false, false, false).unwrap();
    lay(&bus, &client);
    let env = [
        ("DBUS_SESSION_BUS_ADDRESS", &*bus.address),
        ("WAYLAND_DISPLAY", "display"),
    ];
    let mut notify = sandbox.command(&[PROGRAM.into(), "notify".into()], &env, "");
    handed(&mut notify, &sandbox.dir);
    let ended = notify.output().unwrap();
    assert!(ended.status.success(), "{ended:?}");
    let page = format!("systemd-run --user --collect --quiet -- {PROGRAM} upgrade");
    let started = owned(&client) && client.run()["operation"] == "upgrade run";
    // Taken back once sudo has noted its call, or the note comes while the sandbox is removed.
    if started {
        client.asked(0, "password");
        let run = client.run()["id"].as_u64().unwrap() as u32;
        let () = client.call("Stop", (run,)).unwrap();
    }
    match (started, bus.calls().contains(&page)) {
        (true, false) => "update",
        (false, true) => "window",
        both => panic!("{name}: {both:?} {:?}", bus.calls()),
    }
}

#[test]
fn the_button_of_a_notification_updates_where_a_client_shows_the_run() {
    assert_eq!(clicked("client", "open", |_, _| ()), "update");
    assert_eq!(clicked("text", "default", |_, _| ()), "window");
}

#[test]
fn the_button_of_a_notification_opens_the_window_where_the_connector_cannot_update() {
    let without = clicked("alone", "open", |_, client| {
        client.0.release_name(CLIENT).unwrap();
    });
    assert_eq!(without, "window");
    let off = clicked("off", "open", |bus, _| {
        bus.sandbox.file("home/.arch-os/settings.yaml", "");
    });
    assert_eq!(off, "window");
    let busy = clicked("busy", "open", |_, client| {
        client.start("repair run", &[]).unwrap();
    });
    assert_eq!(busy, "window");
}

#[test]
fn the_button_of_a_notification_opens_the_window_where_something_is_to_be_read_first() {
    let only_aur = |bus: &Bus| {
        bus.sandbox.stand_in("checkupdates", "exit 2");
    };
    assert_eq!(clicked("review", "open", |bus, _| only_aur(bus)), "window");
    let unreviewed = clicked("unreviewed", "open", |bus, _| {
        only_aur(bus);
        let settings = "connector: true\naur-review: false";
        bus.sandbox.file("home/.arch-os/settings.yaml", settings);
    });
    assert_eq!(unreviewed, "update");
    let unread = clicked("news", "open", |bus, _| {
        bus.sandbox
            .file("home/.arch-os/state.yaml", "news-read: []\n");
    });
    assert_eq!(unread, "window");
    let unknown = clicked("no-news", "open", |bus, _| {
        bus.sandbox.stand_in("curl", "exit 22");
    });
    assert_eq!(unknown, "window");
    let slow = clicked("slow-news", "open", |bus, _| {
        bus.sandbox
            .stand_in("curl", "/usr/bin/sleep 8; echo '<rss></rss>'");
    });
    assert_eq!(slow, "window");
}
