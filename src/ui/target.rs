//! What a target shows and opens in the interface.

use super::pages;
use super::widgets::list::Row;
use super::{Ctx, Host, Page, Tone};
use crate::i18n::t;
use crate::ops;
use crate::target::{Level, Target};

impl From<Level> for Tone {
    fn from(level: Level) -> Tone {
        match level {
            Level::Info => Tone::Accent,
            Level::Warning => Tone::Warn,
            Level::Error => Tone::Error,
        }
    }
}

impl Target {
    /// Its notice in the tone of the interface.
    pub fn attention(self, n: usize) -> (String, Tone) {
        let (text, level) = self.notice(n);
        (text, level.into())
    }

    pub fn icon(self) -> &'static str {
        use super::icon;
        match self {
            Target::Upgrade => icon::UPDATE,
            Target::Kernel => icon::REPAIR,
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
            Target::TextSize => icon::TEXT_SIZE,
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

    /// Why this setting does not apply here, none when it does.
    pub fn lacks(self, ctx: &Ctx) -> Option<&'static str> {
        match self {
            // A terminal has a font of its own, which no program sizes.
            Target::TextSize => (ctx.host != Host::Window).then(|| t("window only")),
            // The console has 16 colours of its own, which no theme changes.
            Target::Theme => (ctx.host == Host::Console).then(|| t("not on the console")),
            _ => ctx.features()?.lacks(self.fact()?).map(t),
        }
    }

    /// The pages to push, the settings page first for its own rows.
    pub fn open(self, ctx: &mut Ctx) -> Vec<Box<dyn Page>> {
        if let Some(missing) = self.missing(ctx) {
            let page = pages::features::FeaturesPage::new(Some(missing.into()));
            return vec![Box::new(page)];
        }
        let page: Box<dyn Page> = match self {
            Target::Upgrade => pages::upgrade::open(ctx),
            Target::Kernel => pages::run::start(
                pages::run::Job::new(ops::repair::KERNEL, Vec::new()).named(self.label()),
                ctx,
            ),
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
            | Target::TextSize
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
