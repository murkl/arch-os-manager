//! The command line: the interface, or a command for installers, scripts, timers, bug reports and
//! other programs.

use std::ffi::OsString;
use std::io::{ErrorKind, IsTerminal, Write};
use std::process::ExitCode;
use std::time::Duration;

use crate::data::updates::{self, Pending, Source};
use crate::i18n;
use crate::ops;
use crate::run::{self, Failure, query, query_bytes_within};
use crate::settings::Settings;
use crate::target::{PAGES, Target};

/// How to start the program, in English as every answer in the terminal.
fn help() -> String {
    // Two lines, as one is too long for a small terminal.
    let (first, last) = PAGES.split_at(PAGES.len().div_ceil(2));
    let [first, last] = [first, last].map(|pages| {
        let ids: Vec<_> = pages.iter().map(|page| page.id()).collect();
        ids.join(", ")
    });
    format!(
        "\
Usage
  system-manager [--window] [<page>]
  system-manager <command>

Pages
  {first}
  {last}

Commands
  init       Sets up the update notification and the update indicator.
  check      Lists pending updates. Exits with 2 if there are none.
  notify     Notifies about pending updates. With --new, only about new ones.
  connector  Serves other programs on the session bus.
  report     Writes a bug report from the log.

"
    )
}

/// Prints an answer and ends as `code` says, or fails where it is lost. A reader that has read
/// enough, as `head` does, is no failure.
fn say(answer: &str, code: ExitCode) -> ExitCode {
    let mut out = std::io::stdout();
    match out.write_all(answer.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => {
            eprintln!("system-manager: {e}");
            ExitCode::FAILURE
        }
        _ => code,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Command {
    Init,
    Connector,
    Check,
    Notify,
    Report,
}

#[derive(Debug, PartialEq)]
enum Ask {
    Help,
    Version,
    /// Without a command the interface.
    Start {
        window: bool,
        target: Option<Target>,
        command: Option<Command>,
        only_new: bool,
    },
}

/// The arguments after the program's name, or why they ask for nothing it does.
fn parse(args: &[String]) -> Result<Ask, String> {
    let (mut window, mut target, mut command, mut only_new) = (false, None, None, false);
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Ask::Help),
            "-V" | "--version" => return Ok(Ask::Version),
            "-w" | "--window" => window = true,
            "--new" => only_new = true,
            "init" => command = Some(Command::Init),
            "connector" => command = Some(Command::Connector),
            "check" => command = Some(Command::Check),
            "notify" => command = Some(Command::Notify),
            "report" => command = Some(Command::Report),
            page => match PAGES.into_iter().find(|known| known.id() == page) {
                Some(known) => target = Some(known),
                None => return Err(format!("unknown argument {page}")),
            },
        }
    }
    if only_new && command != Some(Command::Notify) {
        return Err("--new goes with notify".into());
    }
    if args.iter().filter(|arg| !arg.starts_with('-')).count() > 1 {
        return Err("only one page or command".into());
    }
    if window && command.is_some() {
        return Err("--window goes with a page".into());
    }
    Ok(Ask::Start {
        window,
        target,
        command,
        only_new,
    })
}

/// Says why the arguments ask for nothing the program does, and what it does.
fn refuse(why: &str) -> ExitCode {
    eprint!("system-manager: {why}\n\n{}", help());
    ExitCode::from(64)
}

pub fn main() -> ExitCode {
    // An AUR helper runs the program under this name in place of makepkg, where a review came
    // with the build.
    let mut words = std::env::args_os();
    let name = words.next().unwrap_or_default();
    if std::path::Path::new(&name).file_name() == Some("makepkg".as_ref()) {
        return crate::ops::makepkg(&words.collect::<Vec<_>>());
    }
    let args = match words
        .map(OsString::into_string)
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(args) => args,
        Err(word) => return refuse(&format!("unknown argument {}", word.display())),
    };
    // What the program starts itself, never a person's command.
    if let [command, operation @ ..] = args.as_slice()
        && command == "op"
    {
        return crate::ops::main(operation);
    }
    let (window, target, command, only_new) = match parse(&args) {
        Ok(Ask::Help) => return say(&help(), ExitCode::SUCCESS),
        Ok(Ask::Version) => {
            let version = format!("system-manager {}\n", crate::version());
            return say(&version, ExitCode::SUCCESS);
        }
        Ok(Ask::Start {
            window,
            target,
            command,
            only_new,
        }) => (window, target, command, only_new),
        Err(why) => return refuse(&why),
    };
    if rustix::process::geteuid().is_root() && refuses_root(command) {
        eprintln!("system-manager: runs as the user and asks for the password itself");
        return ExitCode::FAILURE;
    }
    if !crate::paths::home().is_absolute() {
        eprintln!("system-manager: HOME is not an absolute path");
        return ExitCode::FAILURE;
    }
    if let Err(e) = crate::log::init(&crate::paths::log()) {
        eprintln!(
            "system-manager: no log at {}: {e}",
            crate::paths::log().display()
        );
    }
    // A panic ends the process at once: said in the log first.
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        crate::error!("{info}");
        before(info);
    }));
    // Found before an update can replace the file.
    if let Err(e) = crate::paths::program() {
        crate::warn!("no path of this program: {e}");
    }
    crate::info!("start {} {args:?}", crate::version());
    crate::info!("{}", environment());
    // The connector sees its run to the end first.
    if command.is_some_and(|command| command != Command::Connector) {
        end_on_signals();
    }
    let code = match command {
        Some(Command::Init) => init(),
        Some(Command::Connector) => crate::connector::run(),
        Some(Command::Check) => check(),
        Some(Command::Notify) => notify(only_new),
        Some(Command::Report) => report(),
        None => {
            let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
            let result = if window || !terminal {
                crate::ui::window::run(target)
            } else {
                crate::ui::term::run(target)
            };
            match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    crate::error!("{e}");
                    eprintln!("system-manager: {e}");
                    ExitCode::FAILURE
                }
            }
        }
    };
    // The interface stays with a run it left. Whatever still runs ends its work first.
    run::wait();
    // What was chosen right before quitting may still be on its way to the disk.
    if !crate::ui::settle(WRITES) {
        crate::warn!(
            "settings or state still being written after {} s",
            WRITES.as_secs()
        );
        eprintln!(
            "system-manager: settings or state still being written after {} s",
            WRITES.as_secs()
        );
    }
    run::cleanup();
    code
}

/// Ends a command as the signal does, once the texts it wrote out are gone. The interface ends
/// in order on each of them.
fn end_on_signals() {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_else(|e| {
        crate::warn!("signals: {e}");
        String::new()
    });
    let ends = crate::process::ending(&status, &[SIGTERM, SIGHUP, SIGINT]);
    match signal_hook::iterator::Signals::new(ends) {
        Ok(mut signals) => {
            std::thread::spawn(move || {
                if let Some(signal) = signals.forever().next() {
                    crate::info!("signal {signal}");
                    run::cleanup();
                    let _ = signal_hook::low_level::emulate_default_handler(signal);
                }
            });
        }
        Err(e) => crate::warn!("signals: {e}"),
    }
}

/// How long the end waits for the settings and the state to be written.
const WRITES: Duration = Duration::from_secs(10);

/// Whether a command refuses root: makepkg does, and the files it writes would be root's in the
/// user's home. Only reading the updates is the same for root.
fn refuses_root(command: Option<Command>) -> bool {
    command != Some(Command::Check)
}

/// The settings in force, in their language, as a start of the interface reads them.
fn settings() -> Settings {
    let (settings, unusable) = Settings::load();
    if let Some(e) = unusable {
        crate::warn!("settings.yaml not used: {e}");
        eprintln!("system-manager: settings.yaml not used: {e}");
    }
    i18n::set(settings.language());
    settings
}

/// What a bug may depend on besides the version, a line each for the system and the settings.
fn environment() -> String {
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let mut line = format!("kernel {}", kernel.trim_end());
    for name in [
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_TYPE",
        "TERM",
        "LC_ALL",
        "LC_MESSAGES",
        "LANG",
    ] {
        if let Ok(value) = std::env::var(name) {
            line += &format!(" {name}={value}");
        }
    }
    // The hidden messages are the person's journal.
    let settings = Settings {
        hidden_log: Vec::new(),
        ..Settings::load().0
    };
    let settings = serde_json::to_string(&settings).unwrap_or_default();
    format!("{line}\nsettings {settings}")
}

/// How much of the log a report holds.
const REPORT: usize = 2000;

fn report() -> ExitCode {
    let path = crate::paths::report();
    let written = crate::log::recent(&crate::paths::log(), REPORT)
        .and_then(|text| crate::files::replace(&path, text.as_bytes()));
    match written {
        Ok(()) => {
            let project = env!("CARGO_PKG_REPOSITORY");
            let answer = format!("report: {}\nsend to: {project}/issues\n", path.display());
            say(&answer, ExitCode::SUCCESS)
        }
        Err(e) => {
            crate::error!("report: {e}");
            eprintln!("system-manager: report: {e}");
            ExitCode::FAILURE
        }
    }
}

fn init() -> ExitCode {
    let settings = settings();
    let applied = run::features().and_then(|features| {
        run::configure(&settings, Some(&features));
        crate::integration::apply(&settings, &features)
    });
    match applied {
        Ok(a) => {
            let indicator = if a.indicator { "on" } else { "off" };
            let answer = format!(
                "update notification: {}\nupdate indicator: {indicator}\n",
                a.notify
            );
            say(&answer, ExitCode::SUCCESS)
        }
        Err(f) => {
            eprintln!("system-manager: {}: {}", f.headline(), f.detail);
            ExitCode::FAILURE
        }
    }
}

/// How long a check waits for an upgrade of this user to end.
const UPGRADE: Duration = Duration::from_secs(60 * 60);

/// The pending updates, with the AUR helper the settings choose, once an upgrade of this user has
/// ended.
fn pending(settings: &Settings) -> Result<Pending, Failure> {
    run::configure_sources(settings)?;
    // The query outlasts the operation's own wait, which says why it gave up.
    let wait = UPGRADE.as_secs().to_string();
    query_bytes_within(
        ops::upgrade::IDLE,
        &[&wait],
        UPGRADE + Duration::from_secs(60),
    )?;
    query(ops::upgrade::LIST, &[])
}

fn check() -> ExitCode {
    match pending(&settings()) {
        Ok(p) => {
            let code = match (p.updates.is_empty(), p.failed.is_empty()) {
                (false, _) => ExitCode::SUCCESS,
                (true, true) => ExitCode::from(2),
                (true, false) => ExitCode::FAILURE,
            };
            let code = say(&updates::checkupdates_format(&p.updates), code);
            for source in &p.failed {
                let name = match source {
                    Source::Repo => "repositories",
                    Source::Aur => "AUR",
                    Source::Flatpak => "Flatpak",
                };
                eprintln!("system-manager: {name} not checked");
            }
            code
        }
        Err(f) => {
            eprintln!("system-manager: {}: {}", f.headline(), f.detail);
            ExitCode::FAILURE
        }
    }
}

fn notify(only_new: bool) -> ExitCode {
    let settings = settings();
    if only_new && let Some(why) = crate::integration::held_back(&settings) {
        crate::info!("notify: {why}");
        return say(&format!("updates: {why}\n"), ExitCode::SUCCESS);
    }
    let read = pending(&settings);
    let page = crate::ui::window::can_open().then(|| Target::Upgrade.id());
    let update = crate::connector::client::update;
    let shown = read
        .and_then(|pending| crate::integration::notify(&settings, pending, only_new, page, update));
    match shown {
        Ok(status) => say(&status, ExitCode::SUCCESS),
        Err(f) => {
            crate::warn!("notify: {}", f.detail);
            ExitCode::FAILURE
        }
    }
}
