//! `~/.arch-os/settings.yaml`: only what someone chose. An absent key is the default.

use std::collections::BTreeMap;
use std::path::Path;

use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize};

use crate::data::cleanup::Part;
use crate::i18n::Lang;
use crate::ops::aur::helper_names;
use crate::ops::desktop::{INTERVALS, Interval};
use crate::ops::pacnew::diff_tool_names;

#[derive(Debug, Default, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Whether the theme shows light or dark, one of `MODES`, as the desktop asks unless chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// How large the text of the window is, one of `TEXT_SIZES`, as the desktop asks unless chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_size: Option<String>,
    /// The usage under the header of the start page, on unless switched off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<bool>,
    /// What the rows of the start page say on their right, one of `STATUS`, important unless
    /// chosen.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "status"
    )]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aur_helper: Option<String>,
    /// The PKGBUILDs shown before an AUR build, on unless switched off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aur_review: Option<bool>,
    /// What merges a configuration update, one of `pacnew::DIFF_TOOLS`, the first installed unless
    /// chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_tool: Option<String>,
    /// How a run shows, one of `OUTPUT`, compact unless chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// What 2.6 and earlier wrote, read as nothing.
    #[serde(default, skip_serializing)]
    pub app_menu: IgnoredAny,
    /// How often new updates are announced, one of `INTERVALS`, hourly unless chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<String>,
    /// Flatpak's updates, on unless switched off.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "flatpak"
    )]
    pub flatpak: Option<bool>,
    /// The connector for other programs, off unless switched on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connector: Option<bool>,
    /// The parts of the clean-up taken otherwise than `Part::default` says, by id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cleanup: BTreeMap<String, bool>,
    /// Journal messages like one of these, numbers aside, are left out of the log page.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_log: Vec<String>,
}

/// Which colours of the theme show: those the desktop asks for, light or dark. The first is the
/// default.
pub const MODES: [&str; 3] = ["auto", "light", "dark"];
/// How a run shows: compact, or verbose in the terminal with every prompt typed. The first is the
/// default.
pub const OUTPUT: [&str; 2] = ["compact", "verbose"];
/// What the rows of the start page say: only updates, warnings and errors, everything, or
/// nothing. The first is the default.
pub const STATUS: [&str; 3] = ["important", "all", "none"];

/// The sizes of text in the window, each with how many times as large it is, none for as the
/// desktop asks. The first is the default, the last what Large Text of GNOME comes to.
pub const TEXT_SIZES: [(&str, Option<f64>); 4] = [
    ("auto", None),
    ("small", Some(0.85)),
    ("medium", Some(1.0)),
    ("large", Some(1.25)),
];

/// How many times as large the text of a size is, none for as the desktop asks.
pub fn text_factor(size: &str) -> Option<f64> {
    let (_, factor) = TEXT_SIZES.iter().find(|(name, _)| *name == size)?;
    *factor
}

/// A switch stored only as an exception: absent is on.
pub fn switch(on: bool) -> Option<bool> {
    (!on).then_some(false)
}

/// A switch that defaults to on, turned the other way.
pub fn flipped(value: Option<bool>) -> Option<bool> {
    switch(!value.unwrap_or(true))
}

/// A key written as a switch or as a word.
#[derive(Deserialize)]
#[serde(untagged)]
enum Written {
    Switch(bool),
    Named(String),
}

/// `flatpak` as a switch, or as 2.1 and earlier wrote it: `all` for on, `cleanup` and `off` for
/// off. Their `off` left Flatpak out of the clean-up too.
fn flatpak<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    match Written::deserialize(d)? {
        Written::Switch(on) => Ok(switch(on)),
        Written::Named(n) => match n.as_str() {
            "all" => Ok(None),
            "cleanup" | "off" => Ok(Some(false)),
            _ => Err(serde::de::Error::custom(format!(
                "flatpak: {n} is not true or false"
            ))),
        },
    }
}

/// `status` as one of `STATUS`, or as 2.5 and earlier wrote it: `true` for all, `false` for none.
fn status<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    match Written::deserialize(d)? {
        Written::Switch(true) => Ok(Some("all".into())),
        Written::Switch(false) => Ok(Some("none".into())),
        Written::Named(n) => Ok(Some(n)),
    }
}

/// The value of `all` that `chosen` names, else the first, its default.
fn one_of(all: &[&'static str], chosen: &Option<String>) -> &'static str {
    all.iter()
        .copied()
        .find(|v| Some(*v) == chosen.as_deref())
        .unwrap_or(all[0])
}

impl Settings {
    pub fn parse(src: &str) -> Result<Settings, String> {
        if src.trim().is_empty() {
            return Ok(Settings::default());
        }
        let mut s: Settings = serde_saphyr::from_str(src).map_err(|e| e.to_string())?;
        // As text: untyped, YAML reads off as false.
        #[derive(Deserialize)]
        struct Before {
            #[serde(default)]
            flatpak: Option<String>,
        }
        if let Ok(Before {
            flatpak: Some(before),
        }) = serde_saphyr::from_str(src)
            && before == "off"
        {
            s.cleanup.entry(Part::Flatpak.id().into()).or_insert(false);
        }
        if let Some(part) = s.cleanup.keys().find(|p| Part::from_id(p).is_none()) {
            let ids: Vec<&str> = Part::ALL.into_iter().map(Part::id).collect();
            return Err(format!("cleanup: {part} is not one of {}", ids.join(", ")));
        }
        let helpers = [&helper_names()[..], &["none"]].concat();
        for (key, value, allowed) in [
            ("aur-helper", &s.aur_helper, &helpers[..]),
            ("diff-tool", &s.diff_tool, &diff_tool_names()[..]),
            (
                "notify",
                &s.notify,
                &INTERVALS.map(|interval| interval.name)[..],
            ),
            ("mode", &s.mode, &MODES[..]),
            ("output", &s.output, &OUTPUT[..]),
            ("status", &s.status, &STATUS[..]),
            (
                "text-size",
                &s.text_size,
                &TEXT_SIZES.map(|(name, _)| name)[..],
            ),
        ] {
            if let Some(value) = value
                && !allowed.contains(&value.as_str())
            {
                let allowed = allowed.join(", ");
                return Err(format!("{key}: {value} is not one of {allowed}"));
            }
        }
        Ok(s)
    }

    /// The language chosen, else that of the session.
    pub fn language(&self) -> Lang {
        let chosen = self.language.as_deref().and_then(Lang::from_code);
        chosen.unwrap_or_else(Lang::detect)
    }

    /// The time between two announcements, which the timer keeps and a notification waits for an
    /// answer: as `notify` says, an hour where the timer is off.
    pub fn every(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.interval().hours * 3600)
    }

    /// How often updates are announced.
    pub fn interval(&self) -> &'static Interval {
        let chosen = |interval: &&Interval| Some(interval.name) == self.notify.as_deref();
        INTERVALS.iter().find(chosen).unwrap_or(&INTERVALS[0])
    }

    /// Which colours of the theme show, as one of `MODES`.
    pub fn mode(&self) -> &'static str {
        one_of(&MODES, &self.mode)
    }

    /// How a run shows, as one of `OUTPUT`.
    pub fn output(&self) -> &'static str {
        one_of(&OUTPUT, &self.output)
    }

    /// What the rows of the start page say, as one of `STATUS`.
    pub fn status(&self) -> &'static str {
        one_of(&STATUS, &self.status)
    }

    /// How large the text of the window is, as one of `TEXT_SIZES`.
    pub fn text_size(&self) -> &'static str {
        one_of(&TEXT_SIZES.map(|(name, _)| name), &self.text_size)
    }

    /// Whether runs use verbose output.
    pub fn terminal(&self) -> bool {
        self.output() == "verbose"
    }

    /// Whether the clean-up takes a part, as chosen or by default.
    pub fn cleans(&self, part: Part) -> bool {
        self.cleanup
            .get(part.id())
            .copied()
            .unwrap_or(part.default())
    }

    /// Takes a part into the clean-up or out of it, stored only where that is not the default.
    pub fn set_cleans(&mut self, part: Part, on: bool) {
        if on == part.default() {
            self.cleanup.remove(part.id());
        } else {
            self.cleanup.insert(part.id().into(), on);
        }
    }

    /// The settings, or the defaults plus why the file was not usable.
    pub fn load() -> (Settings, Option<String>) {
        match Settings::load_from(&crate::paths::settings()) {
            Ok(s) => (s, None),
            Err(e) => (Settings::default(), Some(e)),
        }
    }

    fn load_from(path: &Path) -> Result<Settings, String> {
        match std::fs::read_to_string(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e.to_string()),
            Ok(src) => Settings::parse(&src),
        }
    }

    /// Changes the file as it is now, so what two windows each chose stays. One that does not
    /// parse is left as it is, with all it holds besides the error.
    pub fn update(change: impl FnOnce(&mut Settings)) -> Result<(), String> {
        Settings::update_at(&crate::paths::settings(), change)
    }

    fn update_at(path: &Path, change: impl FnOnce(&mut Settings)) -> Result<(), String> {
        let _held = crate::files::hold(path);
        let mut settings = Settings::load_from(path)?;
        change(&mut settings);
        let yaml = serde_saphyr::to_string(&settings).map_err(|e| e.to_string())?;
        let yaml = if yaml.trim() == "{}" {
            String::new()
        } else {
            yaml
        };
        crate::files::write_atomic(path, yaml.as_bytes()).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let s = Settings {
            language: Some("de".into()),
            mode: Some("light".into()),
            theme: Some("nord".into()),
            text_size: Some("small".into()),
            usage: Some(false),
            status: Some("important".into()),
            aur_helper: Some("yay".into()),
            aur_review: Some(false),
            diff_tool: Some("vim".into()),
            output: Some("verbose".into()),
            app_menu: IgnoredAny,
            notify: Some("daily".into()),
            flatpak: Some(false),
            connector: Some(true),
            cleanup: BTreeMap::from([("docker".into(), true), ("flatpak".into(), false)]),
            hidden_log: vec!["ACPI Error: with space".into()],
        };
        let yaml = serde_saphyr::to_string(&s).unwrap();
        assert_eq!(Settings::parse(&yaml).unwrap(), s);
    }

    #[test]
    fn a_change_keeps_what_another_window_chose() {
        let dir = crate::files::testing::TestPath::new("settings");
        let path = dir.join("settings.yaml");
        Settings::update_at(&path, |s| s.theme = Some("nord".into())).unwrap();
        Settings::update_at(&path, |s| s.set_cleans(Part::Docker, true)).unwrap();
        Settings::update_at(&path, |s| s.language = Some("de".into())).unwrap();
        let s = Settings::load_from(&path).unwrap();
        assert_eq!(s.theme.as_deref(), Some("nord"));
        assert_eq!(s.language.as_deref(), Some("de"));
        assert!(s.cleans(Part::Docker));
    }

    #[test]
    fn a_file_that_does_not_parse_is_never_written() {
        let dir = crate::files::testing::TestPath::new("settings-bad");
        let path = dir.join("settings.yaml");
        std::fs::create_dir_all(&*dir).unwrap();
        for text in [&b"theme: nord\ncolour: red\n"[..], b"theme: \xff\n"] {
            std::fs::write(&path, text).unwrap();
            assert!(Settings::update_at(&path, |s| s.usage = Some(false)).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), text);
        }
    }

    /// What a file of an earlier version reads as, and the file the next change leaves, which
    /// reads the same.
    fn taken_over(name: &str, old: &str) -> (Settings, String) {
        let dir = crate::files::testing::TestPath::new(name);
        let path = dir.join("settings.yaml");
        std::fs::create_dir_all(&*dir).unwrap();
        std::fs::write(&path, old).unwrap();
        let read = Settings::load_from(&path).unwrap();
        Settings::update_at(&path, |_| ()).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(Settings::parse(&written).unwrap(), read, "{old}");
        (read, written)
    }

    #[test]
    fn the_status_switch_of_2_5_reads_as_all_or_none() {
        let (on, written) = taken_over("settings-status", "theme: nord\nstatus: true\n");
        assert_eq!(on.status(), "all");
        assert_eq!(written, "theme: nord\nstatus: all\n");
        let (off, written) = taken_over("settings-status", "theme: nord\nstatus: false\n");
        assert_eq!(off.status(), "none");
        assert_eq!(written, "theme: nord\nstatus: none\n");
    }

    #[test]
    fn the_flatpak_word_of_2_1_reads_as_the_switch_and_the_clean_up_it_meant() {
        for (old, updates, cleaned, written) in [
            ("flatpak: all\n", true, true, ""),
            ("flatpak: cleanup\n", false, true, "flatpak: false\n"),
            (
                "flatpak: off\n",
                false,
                false,
                "flatpak: false\ncleanup:\n  flatpak: false\n",
            ),
        ] {
            let (read, file) = taken_over("settings-flatpak", old);
            let taken = (read.flatpak.unwrap_or(true), read.cleans(Part::Flatpak));
            assert_eq!(taken, (updates, cleaned), "{old}");
            assert_eq!(file, written, "{old}");
        }
    }

    #[test]
    fn the_app_menu_switch_of_2_6_is_read_and_dropped() {
        let (read, written) = taken_over("settings-app-menu", "theme: nord\napp-menu: false\n");
        assert_eq!(read, Settings::parse("theme: nord").unwrap());
        assert_eq!(written, "theme: nord\n");
    }

    #[test]
    fn a_language_that_is_gone_costs_no_other_setting() {
        let gone = "language: xx\ntheme: nord\n";
        let (read, written) = taken_over("settings-language", gone);
        assert_eq!(read.theme.as_deref(), Some("nord"));
        assert_eq!(read.language(), Lang::detect());
        assert_eq!(written, gone, "for when it is back");
    }

    #[test]
    fn rejects_unknown_keys_and_values() {
        assert!(Settings::parse("colour: red").is_err());
        assert!(Settings::parse("aur-helper: pikaur").is_err());
        assert!(Settings::parse("diff-tool: emacs").is_err());
        assert!(Settings::parse("notify: often").is_err());
        assert!(Settings::parse("mode: dusk").is_err());
        assert!(Settings::parse("output: quiet").is_err());
        assert!(Settings::parse("flatpak: updates").is_err());
        assert!(Settings::parse("status: some").is_err());
        assert!(Settings::parse("text-size: huge").is_err());
        assert!(Settings::parse("cleanup: {trash: true}").is_err());
        assert!(Settings::parse("cleanup: {docker: maybe}").is_err());
        assert_eq!(
            Settings::parse("notify: weekly").unwrap().interval().name,
            "weekly"
        );
        assert_eq!(Settings::default().interval().name, "hourly");
        let large = Settings::parse("text-size: large").unwrap();
        assert_eq!(text_factor(large.text_size()), Some(1.25));
        assert_eq!(text_factor(Settings::default().text_size()), None);
        assert!(Settings::parse("output: verbose").unwrap().terminal());
        assert!(!Settings::default().terminal());
    }
}
