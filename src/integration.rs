//! The update notification and the update indicator, kept as the settings and the optional
//! packages say.

use std::sync::mpsc::Receiver;
use std::time::Duration;

use crate::data::updates::{Pending, Update};
use crate::i18n::{t, tn};
use crate::ops;
use crate::ops::desktop::{BUTTON, Notice, OFF, TEXT};
use crate::ops::features::Features;
use crate::run::{self, Failure, query_bytes};
use crate::settings::Settings;
use crate::state::State;

/// What `apply` puts in place.
pub struct Applied {
    /// How often updates are announced, or `off`. None where the settings do not say.
    pub notify: Option<&'static str>,
    /// The update indicator, set up only where installed.
    pub indicator: bool,
}

/// Sets up both, each also where the other failed. Without usable settings the timer stays as
/// it is.
pub fn apply(settings: Option<&Settings>, features: &Features) -> Result<Applied, Failure> {
    let applied = plan(settings, features);
    let timer = applied.notify.map_or(Ok(()), switch_timer);
    let indicator = match applied.indicator {
        true => point_indicator(),
        false => Ok(()),
    };
    if let (Err(_), Err(f)) = (&timer, &indicator) {
        crate::warn!("update indicator: {}", f.detail);
    }
    timer.and(indicator).map(|()| applied)
}

/// Switches the timer where another interval is due than last time, so one switched by hand
/// stays as it is.
fn switch_timer(notify: &str) -> Result<(), Failure> {
    // The timer is the session's, which a throwaway run leaves alone.
    if crate::paths::throwaway() || State::load().timer.as_deref() == Some(notify) {
        return Ok(());
    }
    let on = if notify == OFF { "off" } else { "on" };
    query_bytes(ops::desktop::TIMER, &[on])?;
    State::update(|s| s.timer = Some(notify.into()));
    Ok(())
}

/// Points the update indicator at this program where it lies now.
fn point_indicator() -> Result<(), Failure> {
    let failed = |why| Failure::new(ops::desktop::INDICATOR, why);
    let exe = crate::paths::program().map_err(|e| failed(e.to_string()))?;
    // Removed while running: the indicator would start nothing.
    if !exe.is_file() {
        return Err(failed(format!("{} is gone", exe.display())));
    }
    query_bytes(ops::desktop::INDICATOR, &[&exe.display().to_string()]).map(drop)
}

/// What a notification came to: the handle the operation gave it, and the answer.
#[derive(Debug, Default, PartialEq)]
struct Answer {
    shown: Option<String>,
    /// The button or the text, where the person clicked.
    chosen: Option<String>,
    /// The time ran out unanswered, and it still stands.
    standing: bool,
}

impl Answer {
    fn take(&mut self, notice: Notice) {
        match notice {
            Notice::Shown(handle) => self.shown = Some(handle),
            Notice::Chosen(action) if [TEXT, BUTTON].contains(&&*action) => {
                self.chosen = Some(action);
            }
            Notice::Chosen(_) => {}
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

/// How often the timer starts `notify --new`.
const TIMER: Duration = Duration::from_secs(60 * 60);

/// Whether the interval is over at `now`. The timer comes up to its own time late, which would
/// add up. A check in the future is from before the clock was set back.
fn due(checked: Option<i64>, now: i64, every: Duration) -> bool {
    let passed = checked.and_then(|then| u64::try_from(now.checked_sub(then)?).ok());
    passed.is_none_or(|passed| Duration::from_secs(passed).saturating_add(TIMER) >= every)
}

/// Why the timer leaves out a check, which the next hour asks again.
pub fn held_back(settings: &Settings) -> Option<&'static str> {
    if !due(State::load().checked, clock(), settings.every()) {
        return Some("not due");
    }
    let metered = run::query(ops::desktop::METERED, &[]).is_ok_and(|metered| metered);
    metered.then_some("metered connection")
}

fn clock() -> i64 {
    jiff::Timestamp::now().as_second()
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

/// Announces the updates pending, with a button, none where no window can open. It takes `update`,
/// and `page` where that starts nothing. Returns what to print where nothing is announced.
pub fn notify(
    settings: &Settings,
    pending: Pending,
    only_new: bool,
    page: Option<&str>,
    update: fn(&[Update]) -> bool,
) -> Result<String, Failure> {
    let every = settings.every();
    // A source that failed is asked again in the next hour. The timer keeps to its own interval,
    // so the file changes with no check of it.
    let checked = (pending.failed.is_empty() && every > TIMER).then(clock);
    let count = |s: &mut State| s.checked = checked.or(s.checked);
    let (none, list) = (pending.none(), pending.updates);
    let now: Vec<String> = list
        .iter()
        .map(|u| format!("{} {}", u.name, u.new))
        .collect();
    let state = State::load();
    if none {
        withdraw();
    }
    if let Some(status) = quiet(list.len(), fresh(&now, &state), only_new) {
        // Nothing pending forgets what was announced, unless a source could not tell.
        if none || checked.is_some() {
            State::update(|s| {
                count(s);
                if none {
                    s.notified = now;
                }
            });
        }
        crate::info!("notify: {status}");
        return Ok(format!("{status}\n"));
    }
    let text = tn(
        "{n} update available.",
        "{n} updates available.",
        list.len(),
        &[],
    );
    // It waits for a click until the timer is due again, which then takes its place. The
    // operation stops waiting by itself, the limit catches one that does not.
    let mut answer = Answer::default();
    let shown = run::query_each(
        ops::desktop::NOTIFY,
        &[
            t("System update"),
            &text,
            page.map_or("", |_| t("Update")),
            &every.as_secs().to_string(),
            state.notification.as_deref().unwrap_or_default(),
        ],
        every + Duration::from_secs(60),
        // Kept as soon as it shows, so the manager can close it while it waits.
        |notice| {
            if let Notice::Shown(handle) = &notice {
                State::update(|s| {
                    count(s);
                    s.notification = Some(handle.clone());
                });
            }
            answer.take(notice);
        },
    );
    let answer = shown.map(|()| answer);
    // Remembered only once shown, so one the desktop missed comes again.
    if let Ok(answer) = &answer {
        State::update(|s| {
            // One without a handle has not counted yet.
            if answer.shown.is_none() {
                count(s);
            }
            answer.settle(s, now);
        });
    }
    if let Some(clicked) = answer?.chosen
        && let Some(page) = page
        && !(clicked == BUTTON && update(&list))
    {
        let exe = crate::paths::program().unwrap_or_default();
        let exe = exe.display().to_string();
        if let Err(f) = query_bytes(ops::desktop::OPEN, &[&exe, page]) {
            crate::warn!("notify: {}", f.detail);
        }
    }
    Ok(String::new())
}

/// Closes the notification still standing where a run installed what it is about, and no page is
/// left to read that.
pub fn recheck() {
    let standing = State::load().notification.is_some();
    if standing && run::query(ops::upgrade::LIST, &[]).is_ok_and(|pending| pending.none()) {
        withdraw();
    }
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

/// Shows what nobody is left to read in the interface, until the person closes it. GNOME takes a
/// notification away with the program that showed it, so that is a unit of its own, which holds up
/// neither this end nor a logout.
pub fn tell(title: &str, text: &str) {
    let exe = crate::paths::program().unwrap_or_default();
    let exe = exe.display().to_string();
    let show = ["op", "desktop", "notify", title, text, "", "0", ""];
    let args = [&[&*exe], &show[..]].concat();
    if let Err(f) = run::query_bytes_within(ops::desktop::OPEN, &args, Duration::from_secs(10)) {
        crate::warn!("end of a run not notified: {}", f.detail);
    }
}

/// The notification of a question a run waits with.
pub struct Reminder(Receiver<String>);

impl Reminder {
    /// Shows it beside the caller. Without an action a click brings the window, which is the
    /// desktop's part.
    pub fn show(question: String) -> Reminder {
        const DAY: Duration = Duration::from_secs(24 * 60 * 60);
        let (tx, handle) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let seconds = DAY.as_secs().to_string();
            let args = [t("Answer required"), &question, "", &seconds, ""];
            let limit = DAY + Duration::from_secs(60);
            let shown = run::query_each(ops::desktop::NOTIFY, &args, limit, |notice| {
                if let Notice::Shown(handle) = notice {
                    let _ = tx.send(handle);
                }
            });
            if let Err(f) = shown {
                crate::warn!("question not notified: {}", f.detail);
            }
        });
        Reminder(handle)
    }

    /// Closes it, once it shows, which a frozen desktop keeps from happening.
    pub fn withdraw(self) {
        if let Ok(handle) = self.0.recv_timeout(Duration::from_secs(30)) {
            let _ = query_bytes(ops::desktop::CLOSE, &[&handle]);
        }
    }
}

/// What the settings ask for, as far as the system offers it: the notification needs a desktop
/// and libnotify. Without them the setting waits.
fn plan(settings: Option<&Settings>, features: &Features) -> Applied {
    let desktop = features.lacks("desktop").is_none();
    Applied {
        notify: settings.map(|settings| {
            match desktop && run::available(ops::desktop::NOTIFY.op, features) {
                true => settings.interval().name,
                false => OFF,
            }
        }),
        indicator: features.ok("gnome-arch-update"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standing(handle: &str, notified: &[&str]) -> State {
        State {
            notified: notified.iter().map(|u| u.to_string()).collect(),
            notification: Some(handle.into()),
            ..State::default()
        }
    }

    fn left(notices: Vec<Notice>, before: &State) -> Option<String> {
        let mut answer = Answer::default();
        notices.into_iter().for_each(|notice| answer.take(notice));
        let mut state = State {
            notified: before.notified.clone(),
            notification: before.notification.clone(),
            ..State::default()
        };
        answer.settle(&mut state, vec!["foo 2".into()]);
        assert_eq!(state.notified, ["foo 2"]);
        state.notification
    }

    #[test]
    fn a_notification_is_remembered_while_it_stands() {
        let shown = || Notice::Shown("7".into());
        assert_eq!(
            left(vec![shown(), Notice::Standing], &State::default()),
            Some("7".into())
        );
        // A click on the text as well as on the button.
        for action in [TEXT, BUTTON] {
            let opened = Notice::Chosen(action.into());
            assert_eq!(left(vec![shown(), opened], &standing("7", &[])), None);
        }
        // Another run took its place.
        assert_eq!(left(vec![shown()], &standing("8", &[])), Some("8".into()));
    }

    #[test]
    fn only_news_is_announced_again() {
        let now = ["foo 2".to_string()];
        let told = State {
            notified: now.to_vec(),
            ..State::default()
        };
        assert!(fresh(&now, &State::default()));
        assert!(!fresh(&now, &told));
        assert!(fresh(&now, &standing("7", &["foo 2"])));

        assert_eq!(quiet(0, false, false).as_deref(), Some("updates: none"));
        assert_eq!(
            quiet(1, false, true).as_deref(),
            Some("updates: 1, announced before")
        );
        assert_eq!(quiet(1, true, true), None);
        assert_eq!(quiet(1, false, false), None);
    }
}
