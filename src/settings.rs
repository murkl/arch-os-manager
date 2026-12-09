//! `~/.arch-os/settings.yaml`: only what someone chose. An absent key is the default.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

use crate::data::{
    cleanup::Part,
    screening::{Category, Policy, Scanner},
};

#[derive(Debug, Default, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// The usage under the header of the start page, on unless switched off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<bool>,
    /// What the rows of the start page say on their right, one of `STATUS`, all unless chosen.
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
    /// Allow enabled screening services to look up pending AUR updates.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub aur_screening: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub aur_screening_sources: BTreeMap<Scanner, bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub aur_screening_policies: BTreeMap<Category, Policy>,
    /// What merges a configuration update, one of `DIFF_TOOLS`, the first installed unless
    /// chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_tool: Option<String>,
    /// How a run shows, one of `OUTPUT`, compact unless chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// The entry in the app menu, which opens the window, on unless switched off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_menu: Option<bool>,
    /// How often new updates are announced, one of `NOTIFY`, hourly unless chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<String>,
    /// Flatpak's updates, on unless switched off.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "flatpak"
    )]
    pub flatpak: Option<bool>,
    /// The parts of the clean-up taken otherwise than `Part::default` says, by id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cleanup: BTreeMap<String, bool>,
    /// Journal messages like one of these, numbers aside, are left out of the log page.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_log: Vec<String>,
}

pub const AUR_HELPERS: [&str; 2] = ["paru", "yay"];
/// The optional packages of the group `diff`, the one taken first when none is chosen first.
pub const DIFF_TOOLS: [&str; 3] = ["meld", "kdiff3", "vim"];
/// How often updates are announced, `off` for never. The first is the default.
pub const NOTIFY: [&str; 4] = ["hourly", "daily", "weekly", "off"];
/// How a run shows: compact, or verbose in the terminal with every prompt typed. The first is the
/// default.
pub const OUTPUT: [&str; 2] = ["compact", "verbose"];
/// What the rows of the start page say: everything, only updates, warnings and errors, or
/// nothing. The first is the default.
pub const STATUS: [&str; 3] = ["all", "important", "none"];

/// A switch stored only as an exception: absent is on.
pub fn switch(on: bool) -> Option<bool> {
    (!on).then_some(false)
}

/// Turns a switch that defaults to on the other way.
pub fn flip(value: &mut Option<bool>) {
    *value = switch(!value.unwrap_or(true));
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
        Written::Switch(true) => Ok(None),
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
        let languages = crate::i18n::Lang::ALL.map(crate::i18n::Lang::code);
        let helpers = [&AUR_HELPERS[..], &["none"]].concat();
        for (key, value, allowed) in [
            ("language", &s.language, &languages[..]),
            ("aur-helper", &s.aur_helper, &helpers[..]),
            ("diff-tool", &s.diff_tool, &DIFF_TOOLS[..]),
            ("notify", &s.notify, &NOTIFY[..]),
            ("output", &s.output, &OUTPUT[..]),
            ("status", &s.status, &STATUS[..]),
        ] {
            if let Some(value) = value
                && !allowed.contains(&value.as_str())
            {
                let allowed = allowed.join(", ");
                return Err(format!("{key}: {value} is not one of {allowed}"));
            }
        }
        for (category, policy) in &s.aur_screening_policies {
            if matches!(category, Category::Clean | Category::Malicious) {
                if *policy != Self::default_screening_policy(*category) {
                    return Err(format!(
                        "aur-screening-policies: {} has a fixed policy",
                        category.id()
                    ));
                }
            } else if *policy == Policy::Allow {
                return Err(format!(
                    "aur-screening-policies: {} requires inspect, defer or block",
                    category.id()
                ));
            }
        }
        s.aur_screening_sources.retain(|_, enabled| !*enabled);
        s.aur_screening_policies
            .retain(|category, policy| *policy != Self::default_screening_policy(*category));
        Ok(s)
    }

    /// Source choices persist when screening is switched off. Unspecified sources are enabled.
    pub fn scanner_enabled(&self, scanner: Scanner) -> bool {
        self.aur_screening_sources
            .get(&scanner)
            .copied()
            .unwrap_or(true)
    }

    pub fn set_scanner_enabled(&mut self, scanner: Scanner, enabled: bool) {
        if enabled {
            self.aur_screening_sources.remove(&scanner);
        } else {
            self.aur_screening_sources.insert(scanner, false);
        }
    }

    pub fn screening_policy(&self, category: Category) -> Policy {
        match category {
            Category::Clean => Policy::Allow,
            Category::Malicious => Policy::Block,
            _ => self
                .aur_screening_policies
                .get(&category)
                .copied()
                .filter(|&p| p != Policy::Allow)
                .unwrap_or_else(|| Self::default_screening_policy(category)),
        }
    }

    fn default_screening_policy(category: Category) -> Policy {
        match category {
            Category::Clean => Policy::Allow,
            Category::Minor => Policy::Inspect,
            Category::Missing => Policy::Defer,
            Category::Suspicious | Category::Malicious => Policy::Block,
        }
    }

    pub fn set_screening_policy(&mut self, category: Category, policy: Policy) {
        if matches!(category, Category::Clean | Category::Malicious) || policy == Policy::Allow {
            return;
        }
        if Self::default_screening_policy(category) == policy {
            self.aur_screening_policies.remove(&category);
        } else {
            self.aur_screening_policies.insert(category, policy);
        }
    }

    /// The time between two announcements, which the timer keeps and a notification waits for an
    /// answer: as `notify` says, an hour where the timer is off.
    pub fn every(&self) -> std::time::Duration {
        let hours = match self.notify() {
            "daily" => 24,
            "weekly" => 7 * 24,
            _ => 1,
        };
        std::time::Duration::from_secs(hours * 3600)
    }

    pub fn notify(&self) -> &'static str {
        one_of(&NOTIFY, &self.notify)
    }

    /// How a run shows, as one of `OUTPUT`.
    pub fn output(&self) -> &'static str {
        one_of(&OUTPUT, &self.output)
    }

    /// What the rows of the start page say, as one of `STATUS`.
    pub fn status(&self) -> &'static str {
        one_of(&STATUS, &self.status)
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
        match std::fs::read_to_string(crate::paths::settings()) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Settings::default(), None),
            Err(e) => (Settings::default(), Some(e.to_string())),
            Ok(src) => match Settings::parse(&src) {
                Ok(s) => (s, None),
                Err(e) => (Settings::default(), Some(e)),
            },
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let yaml = serde_saphyr::to_string(self).map_err(std::io::Error::other)?;
        let yaml = if yaml.trim() == "{}" {
            String::new()
        } else {
            yaml
        };
        crate::paths::write_atomic(&crate::paths::settings(), yaml.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_is_default() {
        assert_eq!(Settings::parse("").unwrap(), Settings::default());
    }

    #[test]
    fn round_trips() {
        let s = Settings {
            language: Some("de".into()),
            theme: Some("nord".into()),
            usage: Some(false),
            status: Some("important".into()),
            aur_helper: Some("yay".into()),
            aur_review: Some(false),
            aur_screening: true,
            aur_screening_sources: BTreeMap::from([(Scanner::Wtako, false)]),
            aur_screening_policies: BTreeMap::from([(Category::Missing, Policy::Inspect)]),
            diff_tool: Some("vim".into()),
            output: Some("verbose".into()),
            app_menu: Some(false),
            notify: Some("daily".into()),
            flatpak: Some(false),
            cleanup: BTreeMap::from([("docker".into(), true), ("flatpak".into(), false)]),
            hidden_log: vec!["ACPI Error: with space".into()],
        };
        let yaml = serde_saphyr::to_string(&s).unwrap();
        assert_eq!(Settings::parse(&yaml).unwrap(), s);
    }

    #[test]
    fn screening_defaults_apply_to_existing_boolean_settings() {
        let mut settings = Settings::parse("aur-screening: true").unwrap();
        assert!(settings.aur_screening);
        assert!(
            Scanner::ALL
                .into_iter()
                .all(|scanner| settings.scanner_enabled(scanner))
        );
        assert_eq!(settings.screening_policy(Category::Missing), Policy::Defer);
        assert_eq!(settings.screening_policy(Category::Minor), Policy::Inspect);
        assert_eq!(
            settings.screening_policy(Category::Suspicious),
            Policy::Block
        );
        for scanner in Scanner::ALL {
            settings.set_scanner_enabled(scanner, false);
        }
        assert!(settings.aur_screening);
        assert!(
            Scanner::ALL
                .into_iter()
                .all(|scanner| !settings.scanner_enabled(scanner))
        );
        settings.set_screening_policy(Category::Minor, Policy::Defer);
        assert_eq!(settings.screening_policy(Category::Minor), Policy::Defer);
        for scanner in Scanner::ALL {
            settings.set_scanner_enabled(scanner, true);
        }
        settings.set_screening_policy(Category::Minor, Policy::Inspect);
        assert!(settings.aur_screening_sources.is_empty());
        assert!(settings.aur_screening_policies.is_empty());
    }

    #[test]
    fn clean_and_compromised_policies_cannot_be_overridden() {
        for category in [Category::Clean, Category::Malicious] {
            assert!(
                Settings::parse(&format!(
                    "aur-screening-policies: {{{}: inspect}}",
                    category.id()
                ))
                .is_err()
            );
        }
        assert!(
            Settings::parse(&format!(
                "aur-screening-policies: {{{}: allow}}",
                Category::Minor.id()
            ))
            .is_err()
        );
        let unchanged = format!(
            "aur-screening-policies: {{{}: block, {}: allow}}",
            Category::Malicious.id(),
            Category::Clean.id()
        );
        assert_eq!(Settings::parse(&unchanged).unwrap(), Settings::default());
        let mut settings = Settings::default();
        settings.set_screening_policy(Category::Clean, Policy::Block);
        settings.set_screening_policy(Category::Malicious, Policy::Inspect);
        assert_eq!(settings.screening_policy(Category::Clean), Policy::Allow);
        assert_eq!(
            settings.screening_policy(Category::Malicious),
            Policy::Block
        );
    }

    #[test]
    fn rejects_unknown_keys_and_values() {
        assert!(Settings::parse("colour: red").is_err());
        assert!(Settings::parse("language: fr").is_err());
        assert!(Settings::parse("aur-helper: pikaur").is_err());
        assert!(Settings::parse("diff-tool: emacs").is_err());
        assert!(Settings::parse("notify: often").is_err());
        assert!(Settings::parse("output: quiet").is_err());
        assert!(Settings::parse("flatpak: updates").is_err());
        assert!(Settings::parse("status: some").is_err());
        assert!(Settings::parse("cleanup: {trash: true}").is_err());
        assert!(Settings::parse("cleanup: {docker: maybe}").is_err());
        assert_eq!(
            Settings::parse("notify: weekly").unwrap().notify(),
            "weekly"
        );
        assert_eq!(Settings::default().notify(), "hourly");
        assert!(Settings::parse("output: verbose").unwrap().terminal());
        assert!(!Settings::default().terminal());
    }

    #[test]
    fn status_as_2_5_wrote_it_keeps_its_meaning() {
        let read = |src: &str| Settings::parse(src).unwrap().status();
        assert_eq!(read("status: true"), "all");
        assert_eq!(read("status: false"), "none");
        assert_eq!(read("status: important"), "important");
        assert_eq!(read(""), "all");
        let saved = serde_saphyr::to_string(&Settings::parse("status: false").unwrap()).unwrap();
        assert_eq!(Settings::parse(&saved).unwrap().status(), "none");
    }

    #[test]
    fn flatpak_as_2_1_wrote_it_keeps_its_meaning() {
        let read = |src: &str| {
            let s = Settings::parse(src).unwrap();
            (s.flatpak, s.cleans(Part::Flatpak))
        };
        assert_eq!(read(""), (None, true));
        assert_eq!(read("flatpak: all"), (None, true));
        assert_eq!(read("flatpak: cleanup"), (Some(false), true));
        assert_eq!(read("flatpak: off"), (Some(false), false));
        assert_eq!(read("flatpak: false"), (Some(false), true));
        assert_eq!(read("flatpak: true"), (None, true));
        assert_eq!(
            read("flatpak: off\ncleanup: {flatpak: true}"),
            (Some(false), true)
        );
        let saved = serde_saphyr::to_string(&Settings::parse("flatpak: off").unwrap()).unwrap();
        assert_eq!(Settings::parse(&saved).unwrap().flatpak, Some(false));
        assert!(!saved.contains("off"), "{saved}");
    }

    #[test]
    fn a_part_is_stored_only_where_it_is_not_the_default() {
        let mut s = Settings::default();
        assert!(s.cleans(Part::Orphans) && !s.cleans(Part::Docker));
        s.set_cleans(Part::Docker, true);
        s.set_cleans(Part::Orphans, false);
        assert_eq!(
            s.cleanup,
            BTreeMap::from([("docker".into(), true), ("orphans".into(), false)])
        );
        s.set_cleans(Part::Docker, false);
        s.set_cleans(Part::Orphans, true);
        assert!(s.cleanup.is_empty());
    }
}
