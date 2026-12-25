//! Everything that can be opened, from the start page, the search, or the command line.

use super::list::Row;
use super::pages;
use super::{Ctx, Page, Tone};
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
    pub fn attention(self, n: usize) -> (String, Tone) {
        match self {
            Target::Reboot => (t("required").into(), Tone::Warn),
            Target::News => (tf("{n} unread", &[("n", &n)]), Tone::Warn),
            Target::Services => (tf("{n} failed", &[("n", &n)]), Tone::Error),
            Target::Pacnew => (tf("{n} open", &[("n", &n)]), Tone::Warn),
            _ => (tn("{n} update", "{n} updates", n, &[]), Tone::Accent),
        }
    }

    pub fn icon(self) -> &'static str {
        use super::icon;
        match self {
            Target::Upgrade => icon::UPDATE,
            Target::Reboot => icon::RESTART,
            Target::News => icon::NEWS,
            Target::Packages => icon::PACKAGE,
            Target::Services => icon::SERVICES,
            Target::Log => icon::LOG,
            Target::Cleanup => icon::CLEANUP,
            Target::Pacnew => icon::PACNEW,
            Target::Mirrors => icon::MIRRORS,
            Target::Firmware => icon::FIRMWARE,
            Target::Repair => icon::REPAIR,
            Target::Settings => icon::SETTINGS,
            Target::Language => icon::LANGUAGE,
            Target::Theme => icon::THEME,
            Target::Usage => icon::USAGE,
            Target::Status => icon::STATUS,
            Target::AurHelper => icon::ARCH,
            Target::AurReview => icon::CODE,
            Target::DiffTool => icon::PACNEW,
            Target::Output => icon::COMMAND,
            Target::Flatpak => icon::APP,
            Target::Notifications => icon::NOTIFICATION,
            Target::Desktop => icon::APP_MENU,
            Target::Connector => icon::CONNECTOR,
            Target::Features => icon::OPTIONAL,
            Target::About => icon::ABOUT,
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

    /// The optional package this needs that is not there, once the packages are known.
    pub fn missing(self, ctx: &Ctx) -> Option<&'static str> {
        let features = ctx.features()?;
        match self {
            Target::Flatpak => (!features.ok("flatpak")).then_some("flatpak"),
            Target::AurReview => crate::run::aur()
                .is_none()
                .then_some(ops::aur::HELPERS[0].name),
            _ => crate::run::missing(self.op()?, features),
        }
    }

    /// What the system has to offer for this setting to apply, none where it always does: the
    /// entry opens the window, which speaks Wayland only.
    fn fact(self) -> Option<&'static str> {
        match self {
            Target::Desktop => Some("wayland"),
            Target::Notifications => Some("desktop"),
            _ => None,
        }
    }

    /// Why this setting does not apply to this system, untranslated, none when it does.
    pub fn lacks(self, ctx: &Ctx) -> Option<&'static str> {
        ctx.features()?.lacks(self.fact()?)
    }

    /// The pages to push, the settings page first for its own rows.
    pub fn open(self, ctx: &mut Ctx) -> Vec<Box<dyn Page>> {
        if let Some(missing) = self.missing(ctx) {
            let page = pages::features::FeaturesPage::new(Some(missing.into()));
            return vec![Box::new(page)];
        }
        let page: Box<dyn Page> = match self {
            Target::Upgrade => Box::new(pages::upgrade::UpgradePage::new()),
            Target::Reboot => pages::run::start(
                pages::run::Job::new(ops::system::REBOOT, Vec::new()).named(self.label()),
                ctx,
            ),
            Target::News => Box::new(pages::news::NewsPage::new()),
            Target::Packages => Box::new(pages::packages::PackagesPage::new()),
            Target::Services => Box::new(pages::services::ServicesPage::new()),
            Target::Log => Box::new(pages::log::LogPage::new()),
            Target::Cleanup => Box::new(pages::cleanup::CleanupPage::new()),
            Target::Pacnew => Box::new(pages::pacnew::PacnewPage::new()),
            Target::Mirrors => Box::new(pages::mirrors::MirrorsPage::new()),
            Target::Firmware => Box::new(pages::firmware::FirmwarePage::new()),
            Target::Repair => Box::new(pages::repair::RepairPage::new()),
            Target::Settings => Box::new(pages::settings::SettingsPage::new(None)),
            Target::Features => Box::new(pages::features::FeaturesPage::new(None)),
            Target::About => Box::new(pages::settings::AboutPage::new()),
            Target::Language
            | Target::Theme
            | Target::AurHelper
            | Target::DiffTool
            | Target::Output
            | Target::Status
            | Target::Notifications
                if self.lacks(ctx).is_none() =>
            {
                return vec![
                    Box::new(pages::settings::SettingsPage::new(Some(self))),
                    pages::settings::choice(self, ctx),
                ];
            }
            _ => {
                return vec![Box::new(pages::settings::SettingsPage::new(Some(self)))];
            }
        };
        if self.in_settings() {
            vec![
                Box::new(pages::settings::SettingsPage::new(Some(self))),
                page,
            ]
        } else {
            vec![page]
        }
    }

    /// The row in the search over everything: the label, and where it lives.
    pub fn search_row(self) -> Row<Target> {
        let place = if self.in_settings() {
            Target::Settings.label()
        } else {
            ""
        };
        Row::new(self, self.label())
            .icon(self.icon(), Tone::Normal)
            .detail(place, Tone::Muted)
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
