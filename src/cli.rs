//! The command line: the interface, or one of three answers for installers, scripts and timers.

use std::io::IsTerminal;
use std::process::ExitCode;
use std::time::Duration;

use crate::data::features::Features;
use crate::data::updates::{self, Pending, Source};
use crate::i18n::{self, Lang, t, tn};
use crate::ops;
use crate::ops::desktop::Notice;
use crate::run::{self, Failure, query, query_bytes, query_bytes_within};
use crate::settings::Settings;
use crate::state::State;
use crate::ui::Target;

/// The pages the command line opens, as the help names them.
pub const PAGES: [&str; 12] = [
    "upgrade", "news", "packages", "services", "log", "cleanup", "pacnew", "mirrors", "firmware",
    "repair", "settings", "features",
];

/// The command line under its heading, each row a command and what it does. The help and the
/// about page show it. An option of a command stands in what it does, so the command fits the
/// label column of the page.
pub fn commands() -> (&'static str, Vec<(&'static str, String)>) {
    let s = |text: &str| text.to_string();
    let rows = vec![
        ("system-manager", s("[--window] [<page>]")),
        ("<page>", PAGES.join(", ")),
        (
            "system-manager check",
            s(t("Lists pending updates. Exits with 2 if there are none.")),
        ),
        (
            "system-manager notify",
            s(t(
                "Notifies about pending updates. With --new, only about new ones.",
            )),
        ),
    ];
    (t("Commands"), rows)
}

fn help() -> String {
    let (title, rows) = commands();
    let width = rows.iter().map(|(arg, _)| arg.len()).max().unwrap_or(0) + 2;
    let mut help = format!("{title}\n");
    for (arg, what) in rows {
        help += &format!("  {arg:<width$} {what}\n");
    }
    help + "\n"
}

#[derive(Debug, PartialEq)]
enum Ask {
    Help,
    Version,
    Start {
        window: bool,
        target: Option<Target>,
        command: Option<&'static str>,
        only_new: bool,
    },
}

/// The arguments after the program's name, or why they ask for nothing it does.
fn parse(args: impl IntoIterator<Item = String>) -> Result<Ask, String> {
    let (mut window, mut target, mut command, mut only_new) = (false, None, None, false);
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Ask::Help),
            "-V" | "--version" => return Ok(Ask::Version),
            "-w" | "--window" => window = true,
            "--new" => only_new = true,
            "init" => command = Some("init"),
            "check" => command = Some("check"),
            "notify" => command = Some("notify"),
            page => match PAGES.contains(&page).then(|| Target::from_id(page)) {
                Some(Some(t)) => target = Some(t),
                _ => return Err(format!("unknown argument {page}")),
            },
        }
    }
    if only_new && command != Some("notify") {
        return Err("--new goes with notify".into());
    }
    Ok(Ask::Start {
        window,
        target,
        command,
        only_new,
    })
}

pub fn main() -> ExitCode {
    // An AUR helper runs the program under this name in place of makepkg, where a review came
    // with the build.
    let mut words = std::env::args_os();
    let name = words.next().unwrap_or_default();
    if std::path::Path::new(&name).file_name() == Some("makepkg".as_ref()) {
        return crate::ops::makepkg(&words.collect::<Vec<_>>());
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    // What the program starts itself, never a person's command: an operation, and the renewal
    // an operation starts for a run.
    if let [command, operation @ ..] = args.as_slice()
        && command == "op"
    {
        return crate::ops::main(operation);
    }
    if let [command, parent, every] = args.as_slice()
        && command == "sudo-renew"
        && let (Ok(parent), Ok(every)) = (parent.parse(), every.parse())
    {
        return run::sudo::renew(parent, Duration::from_secs(every));
    }
    let (window, target, command, only_new) = match parse(args) {
        Ok(Ask::Help) => {
            print!("{}", help());
            return ExitCode::SUCCESS;
        }
        Ok(Ask::Version) => {
            println!("system-manager {}", crate::version());
            return ExitCode::SUCCESS;
        }
        Ok(Ask::Start {
            window,
            target,
            command,
            only_new,
        }) => (window, target, command, only_new),
        Err(why) => {
            eprint!("system-manager: {why}\n\n{}", help());
            return ExitCode::from(64);
        }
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
    crate::info!(
        "start {} {:?}",
        crate::version(),
        std::env::args().skip(1).collect::<Vec<_>>()
    );
    if command.is_some() {
        end_on_signals();
    }
    let code = match command {
        Some("init") => init(),
        Some("check") => check(),
        Some("notify") => notify(only_new),
        _ => {
            let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
            let result = if window || !terminal {
                crate::window::run(target)
            } else {
                crate::term::run(target)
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

/// Ends a command as the signal does, once the texts it wrote out are gone. All but the
/// interrupt end the interface too.
fn end_on_signals() {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_else(|e| {
        crate::warn!("signals: {e}");
        String::new()
    });
    let ends = ending(&status, &[SIGTERM, SIGHUP, SIGINT]);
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

/// Those of `signals` that end a command, not the ones the program was started to ignore: a shell without
/// job control starts a background command so for the interrupt, `nohup` for the hang-up, and a
/// handler would take that away. A status that does not tell leaves all as they are.
/// `man 5 proc_pid_status`
pub(crate) fn ending(status: &str, signals: &[i32]) -> Vec<i32> {
    let ignored = status.lines().find_map(|line| line.strip_prefix("SigIgn:"));
    let Some(ignored) = ignored.and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok()) else {
        return Vec::new();
    };
    let taken = |signal: &i32| ignored >> (signal - 1) & 1 == 0;
    signals.iter().copied().filter(taken).collect()
}

/// How long the end waits for the settings and the state to be written.
const WRITES: Duration = Duration::from_secs(10);

/// Whether a command refuses root: makepkg does, and the files it writes would be root's in the
/// user's home. Only reading the updates is the same for root.
fn refuses_root(command: Option<&str>) -> bool {
    command != Some("check")
}

/// The settings in force and the optional packages there, as a start of the interface reads them.
fn setup() -> Result<(Settings, Features), Failure> {
    let (settings, _) = Settings::load();
    i18n::set(
        settings
            .language
            .as_deref()
            .and_then(Lang::from_code)
            .unwrap_or_else(Lang::detect),
    );
    let features = Features::load()?;
    run::configure(&settings, Some(&features));
    Ok((settings, features))
}

fn init() -> ExitCode {
    let applied =
        setup().and_then(|(settings, features)| crate::integration::apply(&settings, &features));
    match applied {
        Ok(a) => {
            let on = |b: bool| if b { "on" } else { "off" };
            println!(
                "app menu entry: {}\nupdate notification: {}\nupdate indicator: {}",
                on(a.entry),
                a.timer,
                on(a.indicator)
            );
            ExitCode::SUCCESS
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
fn pending(features: &Features) -> Result<Pending, Failure> {
    if let Some(p) = run::missing(ops::upgrade::LIST.op, features) {
        return Err(Failure::new(ops::upgrade::LIST.op, format!("needs {p}")));
    }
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
    match setup().and_then(|(_, features)| pending(&features)) {
        Ok(p) => {
            print!("{}", updates::checkupdates_format(&p.updates));
            for source in &p.failed {
                let name = match source {
                    Source::Repo => "repositories",
                    Source::Aur => "AUR",
                    Source::Flatpak => "Flatpak",
                };
                eprintln!("system-manager: {name} not checked");
            }
            match (p.updates.is_empty(), p.failed.is_empty()) {
                (false, _) => ExitCode::SUCCESS,
                (true, true) => ExitCode::from(2),
                (true, false) => ExitCode::FAILURE,
            }
        }
        Err(f) => {
            eprintln!("system-manager: {}: {}", f.headline(), f.detail);
            ExitCode::FAILURE
        }
    }
}

/// What a notification came to: the handle the operation gave it, and the answer.
#[derive(Debug, Default, PartialEq)]
struct Answer {
    shown: Option<String>,
    open: bool,
    /// The time ran out unanswered, and it still stands.
    standing: bool,
}

impl Answer {
    fn take(&mut self, notice: Notice) {
        match notice {
            Notice::Shown(handle) => self.shown = Some(handle),
            Notice::Chosen(action) => self.open |= action == "open",
            Notice::Standing => self.standing = true,
        }
    }

    /// What it leaves in the state: the updates it announced, and itself where it still stands.
    /// One another run showed meanwhile stays.
    fn settle(&self, state: &mut State, now: Vec<String>) {
        state.notified = now;
        match &self.shown {
            Some(handle) if self.standing => state.notification = Some(handle.clone()),
            shown if state.notification == *shown => state.notification = None,
            _ => {}
        }
    }
}

/// What `notify` prints instead of a notification, when it shows none.
fn quiet(pending: usize, fresh: bool, only_new: bool) -> Option<String> {
    if pending == 0 {
        Some("updates: none".into())
    } else if only_new && !fresh {
        Some(format!("updates: {pending}, announced before"))
    } else {
        None
    }
}

/// Whether the updates are news: one not announced yet, or a notification still standing, which
/// they bring up to date.
fn fresh(now: &[String], state: &State) -> bool {
    now.iter().any(|u| !state.notified.contains(u)) || state.notification.is_some()
}

fn notify(only_new: bool) -> ExitCode {
    let read = setup().and_then(|(settings, features)| Ok((settings, pending(&features)?)));
    let (settings, list, complete) = match read {
        Ok((settings, p)) => (settings, p.updates, p.failed.is_empty()),
        Err(f) => {
            crate::warn!("notify: {}", f.detail);
            return ExitCode::FAILURE;
        }
    };
    let now: Vec<String> = list
        .iter()
        .map(|u| format!("{} {}", u.name, u.new))
        .collect();
    let state = State::load();
    if list.is_empty() && complete {
        crate::integration::withdraw();
    }
    if let Some(status) = quiet(list.len(), fresh(&now, &state), only_new) {
        // Nothing pending forgets what was announced, unless a source could not tell.
        if list.is_empty() && complete {
            State::update(|s| s.notified = now);
        }
        crate::info!("notify: {status}");
        println!("{status}");
        return ExitCode::SUCCESS;
    }
    let text = tn(
        "{n} update available.",
        "{n} updates available.",
        list.len(),
        &[],
    );
    // It waits for a click until the timer is due again, which then takes its place. The
    // operation stops waiting by itself, the limit catches one that does not.
    let every = settings.every();
    let mut answer = Answer::default();
    let shown = run::query_each(
        ops::desktop::NOTIFY,
        &[
            t("System update"),
            &text,
            // The button opens the window.
            if crate::window::can_open() {
                t("Update")
            } else {
                ""
            },
            &every.as_secs().to_string(),
            state.notification.as_deref().unwrap_or_default(),
        ],
        every + Duration::from_secs(60),
        // Kept as soon as it shows, so the manager can close it while it waits.
        |notice| {
            if let Notice::Shown(handle) = &notice {
                State::update(|s| s.notification = Some(handle.clone()));
            }
            answer.take(notice);
        },
    );
    let answer = shown.map(|()| answer);
    // Remembered only once shown, so one the desktop missed comes again.
    if let Ok(answer) = &answer {
        State::update(|s| answer.settle(s, now));
    }
    match answer {
        Ok(answer) if answer.open => {
            let exe = crate::paths::program()
                .unwrap_or_default()
                .display()
                .to_string();
            if let Err(f) = query_bytes(ops::desktop::OPEN, &[&exe, Target::Upgrade.id()]) {
                crate::warn!("notify: {}", f.detail);
            }
            ExitCode::SUCCESS
        }
        Ok(_) => ExitCode::SUCCESS,
        Err(f) => {
            crate::warn!("notify: {}", f.detail);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

    #[test]
    fn a_signal_ignored_at_the_start_stays_ignored() {
        let all = [SIGTERM, SIGHUP, SIGINT];
        let status = |mask: &str| format!("Name:\tsystem-manager\nSigIgn:\t{mask}\n");
        let ending = |mask: &str| ending(&status(mask), &all);
        assert_eq!(ending("0000000000001000"), [SIGTERM, SIGHUP, SIGINT]);
        assert_eq!(ending("0000000000001002"), [SIGTERM, SIGHUP]);
        assert_eq!(ending("0000000000001001"), [SIGTERM, SIGINT]);
        assert!(ending("no mask").is_empty());
        let own = std::fs::read_to_string("/proc/self/status").unwrap();
        assert!(super::ending(&own, &all).contains(&SIGTERM), "{own}");
    }
}
