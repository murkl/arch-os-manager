//! What the program offers to open, by name: for the interface, the command line and the connector.

use serde::Serialize;

use crate::i18n::{t, tf, tn};
use crate::ops;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    Upgrade,
    Reboot,
    News,
    Packages,
    Services,
    Log,
    Cleanup,
    Pacnew,
    Mirrors,
    Firmware,
    Repair,
    Settings,
    Language,
    Theme,
    Usage,
    Status,
    AurHelper,
    AurReview,
    DiffTool,
    Output,
    Flatpak,
    Notifications,
    Desktop,
    Connector,
    Features,
    About,
}

/// The start page, group by group.
pub const HOME: &[&[Target]] = &[
    &[Target::Upgrade, Target::Reboot, Target::News],
    &[Target::Packages, Target::Services, Target::Log],
    &[
        Target::Cleanup,
        Target::Mirrors,
        Target::Pacnew,
        Target::Firmware,
        Target::Repair,
    ],
    &[Target::Settings],
];

/// The settings page, group by group: appearance, the system, then about.
pub const SETTINGS: &[&[Target]] = &[
    &[
        Target::Language,
        Target::Theme,
        Target::Usage,
        Target::Status,
        Target::Output,
    ],
    &[
        Target::AurHelper,
        Target::AurReview,
        Target::DiffTool,
        Target::Flatpak,
        Target::Notifications,
        Target::Desktop,
        Target::Connector,
        Target::Features,
    ],
    &[Target::About],
];

/// Every target, in the order of the pages that offer it.
pub fn all() -> impl Iterator<Item = Target> {
    HOME.iter()
        .chain(SETTINGS)
        .flat_map(|group| group.iter().copied())
}

/// The pages the command line opens, as the help names them.
pub const PAGES: [Target; 12] = [
    Target::Upgrade,
    Target::News,
    Target::Packages,
    Target::Services,
    Target::Log,
    Target::Cleanup,
    Target::Pacnew,
    Target::Mirrors,
    Target::Firmware,
    Target::Repair,
    Target::Settings,
    Target::Features,
];

/// The command line under its heading, each row a command and what it does. An option of a
/// command stands in what it does, so the command fits the label column of the about page.
pub fn commands() -> (&'static str, Vec<(&'static str, String)>) {
    let s = |text: &str| text.to_string();
    let rows = vec![
        ("system-manager", s("[--window] [<page>]")),
        ("<page>", PAGES.map(Target::id).join(", ")),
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
        (
            "system-manager report",
            s(t("Writes a bug report from the log.")),
        ),
    ];
    (t("Commands"), rows)
}

/// How much a notice matters, for clients of the connector by its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Info,
    Warning,
    Error,
}

impl Target {
    /// The name on the command line and the row's id.
    pub fn id(self) -> &'static str {
        match self {
            Target::Upgrade => "upgrade",
            Target::Reboot => "reboot",
            Target::News => "news",
            Target::Packages => "packages",
            Target::Services => "services",
            Target::Log => "log",
            Target::Cleanup => "cleanup",
            Target::Pacnew => "pacnew",
            Target::Mirrors => "mirrors",
            Target::Firmware => "firmware",
            Target::Repair => "repair",
            Target::Settings => "settings",
            Target::Language => "language",
            Target::Theme => "theme",
            Target::Usage => "usage",
            Target::Status => "status",
            Target::AurHelper => "aur-helper",
            Target::AurReview => "aur-review",
            Target::DiffTool => "diff-tool",
            Target::Output => "output",
            Target::Flatpak => "flatpak",
            Target::Notifications => "notifications",
            Target::Desktop => "desktop",
            Target::Connector => "connector",
            Target::Features => "features",
            Target::About => "about",
        }
    }

    pub fn from_id(id: &str) -> Option<Target> {
        all().find(|t| t.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Target::Upgrade => t("Update"),
            Target::Reboot => t("Restart"),
            Target::News => t("News"),
            Target::Packages => t("Packages"),
            Target::Services => t("Services"),
            Target::Log => t("System log"),
            Target::Cleanup => t("Clean up"),
            Target::Pacnew => t("Config updates"),
            Target::Mirrors => t("Mirrors"),
            Target::Firmware => t("Firmware"),
            Target::Repair => t("Repair"),
            Target::Settings => t("Settings"),
            Target::Language => t("Language"),
            Target::Theme => t("Theme"),
            Target::Usage => t("System usage"),
            Target::Status => t("Main menu status"),
            Target::AurHelper => t("AUR helper"),
            Target::AurReview => t("AUR review"),
            Target::DiffTool => t("Diff tool"),
            Target::Output => t("Output"),
            Target::Flatpak => t("Flatpak updates"),
            Target::Notifications => t("Update notification"),
            Target::Desktop => t("App menu entry"),
            Target::Connector => t("Connector"),
            Target::Features => t("Optional packages"),
            Target::About => t("About"),
        }
    }

    /// What a number of things to see to there reads as, and how much it matters.
    pub fn notice(self, n: usize) -> (String, Level) {
        match self {
            Target::Reboot => (t("required").into(), Level::Warning),
            Target::News => (tf("{n} unread", &[("n", &n)]), Level::Warning),
            Target::Services => (tf("{n} failed", &[("n", &n)]), Level::Error),
            Target::Pacnew => (tf("{n} open", &[("n", &n)]), Level::Warning),
            _ => (tn("{n} update", "{n} updates", n, &[]), Level::Info),
        }
    }

    pub fn in_settings(self) -> bool {
        SETTINGS.iter().any(|group| group.contains(&self))
    }

    /// The operation whose optional packages decide whether this can open.
    pub fn op(self) -> Option<ops::Op> {
        match self {
            Target::Pacnew => Some(ops::pacnew::LIST.op),
            Target::Cleanup => Some(ops::cleanup::PLAN.op),
            Target::Firmware => Some(ops::firmware::LIST.op),
            Target::Notifications => Some(ops::desktop::NOTIFY.op),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_name_only_pages() {
        let own = ops::AREAS.iter().flat_map(|area| area.hints);
        for hint in own.chain(ops::HINTS) {
            if let Some(page) = hint.page {
                assert!(
                    Target::from_id(page).is_some(),
                    "hint {:?} names {page}, no page",
                    hint.patterns
                );
            }
        }
    }
}
