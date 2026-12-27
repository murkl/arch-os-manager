//! What the desktop asks of a program's looks, as its settings portal tells it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::time::Duration;

use dbus::Error;
use dbus::arg::{PropMap, RefArg, prop_cast};
use dbus::blocking::Connection;
use dbus::message::MatchRule;

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.portal.Settings";
const APPEARANCE: &str = "org.freedesktop.appearance";
/// Has the setting behind Large Text in GNOME.
const INTERFACE: &str = "org.gnome.desktop.interface";
const LIMIT: Duration = Duration::from_secs(5);
/// The longest between two looks at the bus.
const IDLE: Duration = Duration::from_secs(60 * 60);
/// How long the first frame waits for the portal, which answers in a few milliseconds.
const FIRST: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Desktop {
    /// How many times as large text is.
    pub text: f64,
    pub light: bool,
    /// Red, green and blue, each from 0 to 1.
    pub accent: Option<[f64; 3]>,
}

/// Where no portal tells.
impl Default for Desktop {
    fn default() -> Desktop {
        Desktop {
            text: 1.0,
            light: false,
            accent: None,
        }
    }
}

impl Desktop {
    fn read(settings: &std::collections::HashMap<String, PropMap>) -> Desktop {
        let known = Desktop::default();
        let appearance = settings.get(APPEARANCE);
        let scheme = appearance.and_then(|all| prop_cast::<u32>(all, "color-scheme"));
        let accent = appearance.and_then(|all| all.get("accent-color"));
        let text = settings.get(INTERFACE);
        let text = text.and_then(|all| prop_cast::<f64>(all, "text-scaling-factor"));
        Desktop {
            text: text.map_or(known.text, |factor| sane(*factor)),
            // No preference, which is 0, is light in GNOME.
            light: scheme.map_or(known.light, |scheme| *scheme != 1),
            accent: accent.and_then(|accent| colour(&accent.0)),
        }
    }
}

/// A colour of the portal, none where a part is out of range, which stands for no preference.
fn colour(value: &dyn RefArg) -> Option<[f64; 3]> {
    let parts: Option<Vec<f64>> = value.as_iter()?.map(|part| part.as_f64()).collect();
    let parts: [f64; 3] = parts?.try_into().ok()?;
    let valid = parts.iter().all(|part| (0.0..=1.0).contains(part));
    valid.then_some(parts)
}

/// Within what GNOME allows, as the whole window is laid out by it.
fn sane(factor: f64) -> f64 {
    if factor.is_finite() {
        factor.clamp(0.5, 3.0)
    } else {
        1.0
    }
}

/// What the desktop asks for, and tells `send` each change, beside the caller. An answer that
/// takes longer than the first frame may wait is told as a change. Over SSH the desktop of this
/// machine is not the one the interface shows on.
pub fn follow(send: impl Fn(Desktop) + Send + 'static) -> Desktop {
    if std::env::var_os("SSH_CONNECTION").is_some() {
        return Desktop::default();
    }
    // Without room it hands over only what is still waited for.
    let (first, told) = sync_channel(0);
    std::thread::spawn(move || {
        let mut first = Some(first);
        let tell = |desktop: Option<Desktop>| {
            // Without an answer the first frame waits no longer.
            let first = first.take();
            let Some(desktop) = desktop else {
                return;
            };
            let waited = first.is_some_and(|first| first.send(desktop).is_ok());
            if !waited {
                send(desktop);
            }
        };
        if let Err(e) = Connection::new_session().and_then(|bus| listen(&bus, LIMIT, tell)) {
            crate::info!("looks of the desktop not known: {e}");
        }
    });
    told.recv_timeout(FIRST).unwrap_or_default()
}

/// Tells what the desktop asks for at first and after each change, or none where the portal does
/// not answer within `limit`. It is then asked again, each time after twice as long, as it may
/// still start. Ends only with the bus.
fn listen(
    bus: &Connection,
    limit: Duration,
    mut tell: impl FnMut(Option<Desktop>),
) -> Result<(), Error> {
    let changed = Arc::new(AtomicBool::new(true));
    let noted = changed.clone();
    // Listened to before the first question, so no change falls between them.
    bus.add_match(
        MatchRule::new_signal(SETTINGS, "SettingChanged").with_path(PATH),
        move |(space,): (String,), _, _| {
            if [APPEARANCE, INTERFACE].contains(&&*space) {
                noted.store(true, Ordering::Relaxed);
            }
            true
        },
    )?;
    let portal = bus.with_proxy(PORTAL, PATH, limit);
    let mut again = None;
    loop {
        while changed.swap(false, Ordering::Relaxed) {
            let asked = (vec![APPEARANCE, INTERFACE],);
            let answer: Result<(_,), _> = portal.method_call(SETTINGS, "ReadAll", asked);
            again = match (&answer, again) {
                (Ok(_), _) => None,
                (Err(_), Some(wait)) => Some(IDLE.min(wait * 2)),
                (Err(e), None) => {
                    crate::info!("looks of the desktop not known: {e}");
                    Some(limit)
                }
            };
            tell(answer.ok().map(|(settings,)| Desktop::read(&settings)));
        }
        let quiet = !bus.process(again.unwrap_or(IDLE))?;
        if quiet && again.is_some() {
            changed.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::mpsc::channel;

    use dbus::arg::Variant;
    use dbus::channel::Sender;
    use dbus::{Message, Path};
    use dbus_crossroads::Crossroads;

    use super::*;
    use crate::ui::instance::tests::Bus;

    type Accent = (f64, f64, f64);
    /// `color-scheme`, `accent-color` and `text-scaling-factor`.
    type Said = (u32, Accent, f64);

    const BLUE: Accent = (0.2, 0.5, 0.9);

    fn settings((scheme, accent, text): Said) -> HashMap<String, PropMap> {
        fn all<const N: usize>(all: [(&str, Box<dyn RefArg>); N]) -> PropMap {
            let all = all.into_iter();
            all.map(|(key, value)| (key.to_string(), Variant(value)))
                .collect()
        }
        let appearance = all([
            ("color-scheme", Box::new(scheme)),
            ("accent-color", Box::new(accent)),
        ]);
        let interface = all([("text-scaling-factor", Box::new(text))]);
        HashMap::from([
            (APPEARANCE.to_string(), appearance),
            (INTERFACE.to_string(), interface),
        ])
    }

    #[test]
    fn the_looks_of_the_desktop_are_told_at_first_and_after_each_change() {
        let bus = Bus::new();
        let portal = bus.connect();
        portal.request_name(PORTAL, false, false, true).unwrap();
        let said = Arc::new(Mutex::new((1, BLUE, 1.25)));
        let mut cr = Crossroads::new();
        let answers = cr.register(SETTINGS, |b| {
            let told = ("value",);
            b.method("ReadAll", ("namespaces",), told, |_, said, asked| {
                let said: &mut Arc<Mutex<Said>> = said;
                let (spaces,): (Vec<String>,) = asked;
                assert_eq!(spaces, [APPEARANCE, INTERFACE]);
                Ok((settings(*said.lock().unwrap()),))
            });
        });
        cr.insert(PATH, &[answers], said.clone());
        std::thread::spawn(move || cr.serve(&portal));

        let (tx, told) = channel();
        let desktop = bus.connect();
        std::thread::spawn(move || listen(&desktop, LIMIT, |looks| tx.send(looks).unwrap()));
        let next = || told.recv_timeout(LIMIT).unwrap().unwrap();
        let mut looks = Desktop {
            text: 1.25,
            light: false,
            accent: Some([0.2, 0.5, 0.9]),
        };
        assert_eq!(next(), looks);
        let person = bus.connect();
        let change = |space: &str, key: &str, now: Said| {
            *said.lock().unwrap() = now;
            let (path, name) = (Path::from(PATH), "SettingChanged".into());
            let signal = Message::signal(&path, &SETTINGS.into(), &name);
            person.send(signal.append3(space, key, Variant(0))).unwrap();
            person.channel().flush();
        };
        change("org.gnome.desktop.sound", "event-sounds", (1, BLUE, 3.0));
        change(APPEARANCE, "color-scheme", (2, BLUE, 1.5));
        (looks.text, looks.light) = (1.5, true);
        assert_eq!(next(), looks);
        change(APPEARANCE, "accent-color", (0, (1.0, 0.0, 0.0), 1.5));
        looks.accent = Some([1.0, 0.0, 0.0]);
        assert_eq!(next(), looks);
    }

    #[test]
    fn a_portal_that_does_not_answer_yet_is_asked_again() {
        let limit = Duration::from_millis(50);
        let bus = Bus::new();
        let portal = bus.connect();
        portal.request_name(PORTAL, false, false, true).unwrap();
        let (tx, told) = channel();
        let desktop = bus.connect();
        std::thread::spawn(move || listen(&desktop, limit, |looks| tx.send(looks).unwrap()));
        let next = || told.recv_timeout(LIMIT).unwrap();
        // The first frame is not held back, and the questions become rare.
        assert_eq!(next(), None);
        std::thread::sleep(limit * 10);
        assert!(told.try_iter().count() <= 4);

        let mut cr = Crossroads::new();
        let answers = cr.register(SETTINGS, |b| {
            let told = ("value",);
            b.method(
                "ReadAll",
                ("namespaces",),
                told,
                |_, (), _: (Vec<String>,)| Ok((settings((1, BLUE, 1.25)),)),
            );
        });
        cr.insert(PATH, &[answers], ());
        std::thread::spawn(move || cr.serve(&portal));
        let looks = std::iter::repeat_with(next).flatten().next();
        assert_eq!(looks.unwrap().text, 1.25);
    }

    #[test]
    fn a_portal_without_the_settings_leaves_the_default() {
        assert_eq!(Desktop::read(&HashMap::new()), Desktop::default());
    }

    #[test]
    fn a_value_out_of_range_is_none() {
        for part in [-1.0, 1.1, f64::NAN] {
            let looks = Desktop::read(&settings((0, (0.5, part, 0.5), 1.0)));
            assert_eq!(looks.accent, None);
        }
        let sizes = [0.0, 1.5, f64::NAN, f64::INFINITY];
        let read = sizes.map(|text| Desktop::read(&settings((0, BLUE, text))).text);
        assert_eq!(read, [0.5, 1.5, 1.0, 1.0]);
    }
}
