//! The connector as other programs reach it: the service file, a bus of its own and stand-ins
//! for what it runs.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use dbus::arg::{AppendAll, ArgType, PropMap, ReadAll, RefArg, Variant};
use dbus::blocking::Connection;
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::channel::Channel;

use super::*;

const NAME: &str = "io.github.murkl.SystemManager1";
const PATH: &str = "/io/github/murkl/SystemManager1";
const SERVICE: &str = include_str!("../../src/assets/io.github.murkl.SystemManager1.service");
const LONG: Duration = Duration::from_secs(20);

/// sudo that goes once the password was `right`, asks three times and hands what it runs to
/// `runs`, a program of the sandbox.
const SUDO: &str = r#"stamp="${0%/bin/*}/stamp"
case "$*" in
"--non-interactive --validate") [ -e "$stamp" ]; exit ;;
"--stdin --prompt="*)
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
        sandbox.stand_in("id", "echo someone");
        sandbox.file("home/.arch-os/settings.yaml", "connector: true");
        sandbox.stand_in("faillock", "exit 1");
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
        // The service refuses root, which the tests of the pipeline run as.
        if rustix::process::geteuid().is_root() {
            const NOBODY: u32 = 65534;
            let owner = format!("{NOBODY}:{NOBODY}");
            let mut chown = Command::new("/usr/bin/chown");
            assert!(chown.args(["-R", &owner, &dir]).status().unwrap().success());
            daemon.uid(NOBODY).gid(NOBODY);
        }
        let daemon = daemon
            .arg(format!("--config-file={}", config.display()))
            .arg("--nofork")
            .env_clear()
            .env("PATH", sandbox.path("bin"))
            .env("HOME", sandbox.path("home"))
            .env("XDG_RUNTIME_DIR", sandbox.path("runtime"))
            .env("TMPDIR", sandbox.path("tmp"))
            .env("LC_ALL", "C.UTF-8")
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let since = Instant::now();
        while !sandbox.dir.join("bus").exists() {
            assert!(since.elapsed() < LONG, "no bus");
            std::thread::sleep(Duration::from_millis(5));
        }
        Bus {
            daemon,
            address: format!("unix:path={dir}/bus"),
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
        // The bus ends with the test, and the monitor with it.
        while let Ok(message) = client
            .0
            .channel()
            .blocking_pop_message(Duration::from_secs(60))
        {
            let Some(message) = message else { break };
            seen += &format!("{:?}", message.member());
            let mut args = message.iter_init();
            while let Some(arg) = args.get_refarg() {
                if arg.arg_type() != ArgType::UnixFd {
                    seen += &format!("{arg:?}");
                }
                args.next();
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
    let since = Instant::now();
    while alive(pid) {
        assert!(since.elapsed() < LONG, "{pid} goes on");
        std::thread::sleep(Duration::from_millis(20));
    }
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
    let package = include_str!("../../aur/PKGBUILD");
    assert!(package.contains(&format!("src/assets/{NAME}.service")));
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
    assert!(output.contains(&"key y".to_string()), "{output:?}");
    assert!(bus.calls().contains(&"sudo pacman -Syu".to_string()));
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
    assert_eq!(client.call::<()>("Stop", (run,)).unwrap_err(), "Stale");
    let () = client.call("Dismiss", (run,)).unwrap();
    assert_eq!(client.run(), json!({}));
}

#[test]
fn a_stop_ends_the_run_and_the_next_asks_again() {
    let bus = Bus::new("stop", "await never");
    let client = bus.client();
    let run = client.begin("packages remove", &["foo"]);
    client.until(|run| run["state"] == "running");
    std::thread::sleep(Duration::from_millis(200));
    let () = client.call("Stop", (run,)).unwrap();
    assert_eq!(
        client.until(|run| run["state"] == "stopped")["headline"],
        "Stopped"
    );
    // The time stamp of sudo is over, and so is what the service held.
    std::fs::remove_file(bus.sandbox.path("stamp")).unwrap();
    let next = client.start("packages remove", &["foo"]).unwrap();
    let (question, asked) = client.asked(0, "password");
    assert_eq!(asked["rejected"], false);
    // Left at the question of the sudo that refused one.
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
    std::thread::sleep(Duration::from_millis(1500));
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
        let since = Instant::now();
        while !bus
            .calls()
            .iter()
            .any(|call| call.starts_with("pacman -Ss"))
        {
            assert!(since.elapsed() < LONG, "no reading");
            std::thread::sleep(Duration::from_millis(5));
        }
        signal(service, rustix::process::Signal::TERM);
        let since = Instant::now();
        while alive(service) && since.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let ended = !alive(service);
        bus.go("go");
        assert!(ended);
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
