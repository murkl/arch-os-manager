//! The app menu entry, the update notification and the update indicator, kept as the
//! settings and the optional packages say.

use std::time::Duration;

use crate::data::updates::Pending;
use crate::i18n::{t, tn};
use crate::ops;
use crate::ops::desktop::{Applied, Notice};
use crate::ops::features::Features;
use crate::run::{self, Failure, query_bytes};
use crate::settings::Settings;
use crate::state::State;
use crate::ui::Target;

/// Writes or removes the entry, its icon and the timer, for this program where it lies now.
/// The update indicator, where it is installed, checks and updates through this program.
pub fn apply(settings: &Settings, features: &Features) -> Result<Applied, Failure> {
    let exe =
        crate::paths::program().map_err(|e| Failure::new(ops::desktop::APPLY, e.to_string()))?;
    // Removed while running: an entry would point at nothing.
    if !exe.is_file() {
        let gone = format!("{} is gone", exe.display());
        return Err(Failure::new(ops::desktop::APPLY, gone));
    }
    let applied = plan(settings, features);
    let args = exe.display().to_string();
    query_bytes(ops::desktop::APPLY, &applied.args(&args))?;
    Ok(applied)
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

/// Announces the updates pending, with a button that opens the page.
pub fn notify(settings: &Settings, pending: Pending, only_new: bool) -> Result<(), Failure> {
    let (list, complete) = (pending.updates, pending.failed.is_empty());
    let now: Vec<String> = list
        .iter()
        .map(|u| format!("{} {}", u.name, u.new))
        .collect();
    let state = State::load();
    if list.is_empty() && complete {
        withdraw();
    }
    if let Some(status) = quiet(list.len(), fresh(&now, &state), only_new) {
        // Nothing pending forgets what was announced, unless a source could not tell.
        if list.is_empty() && complete {
            State::update(|s| s.notified = now);
        }
        crate::info!("notify: {status}");
        println!("{status}");
        return Ok(());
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
    if answer?.open {
        let exe = crate::paths::program().unwrap_or_default();
        let exe = exe.display().to_string();
        if let Err(f) = query_bytes(ops::desktop::OPEN, &[&exe, Target::Upgrade.id()]) {
            crate::warn!("notify: {}", f.detail);
        }
    }
    Ok(())
}

/// Closes the notification still standing, now that no update is pending, and forgets it.
pub fn withdraw() {
    let Some(handle) = State::load().notification else {
        return;
    };
    if let Err(f) = query_bytes(ops::desktop::CLOSE, &[&handle]) {
        crate::warn!("notification not closed: {}", f.detail);
    }
    // A notification shown meanwhile stays.
    State::update(|s| {
        if s.notification.as_ref() == Some(&handle) {
            s.notification = None;
        }
    });
}

/// What the settings ask for, as far as the system offers it: the entry needs a Wayland session,
/// the timer a desktop and libnotify. Without them the settings wait.
fn plan(settings: &Settings, features: &Features) -> Applied {
    let desktop = features.lacks("desktop").is_none();
    Applied {
        entry: settings.app_menu.unwrap_or(true) && features.lacks("wayland").is_none(),
        timer: match desktop && run::available(ops::desktop::NOTIFY.op, features) {
            true => settings.notify(),
            false => "off",
        },
        indicator: features.ok("gnome-arch-update"),
    }
}
