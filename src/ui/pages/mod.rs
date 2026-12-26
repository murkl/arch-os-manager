pub mod cleanup;
pub mod features;
pub mod firmware;
pub mod home;
pub mod log;
pub mod mirrors;
pub mod news;
pub mod packages;
pub mod pacnew;
pub mod repair;
pub mod review;
pub mod run;
pub mod services;
pub mod settings;
pub mod splash;
pub mod upgrade;

use super::Does;
use crate::data::zone;
use crate::i18n::{t, tf};

/// The footer of a plain list.
pub fn list_hints(filter: bool) -> Vec<(&'static str, Does)> {
    if filter {
        return vec![
            ("↑↓", Does::Choose),
            ("⏎", Does::Open),
            ("esc", Does::CloseFilter),
        ];
    }
    vec![
        ("↑↓", Does::Choose),
        ("⏎", Does::Open),
        ("f", Does::Filter),
        ("esc", Does::Back),
    ]
}

/// The keys of a list whose filter is always there.
pub fn search_hints(clearing: bool) -> Vec<(&'static str, Does)> {
    let esc = if clearing {
        Does::ClearSearch
    } else {
        Does::Back
    };
    vec![("↑↓", Does::Choose), ("⏎", Does::Open), ("esc", esc)]
}

/// How long ago, in days of the calendar.
pub fn ago(then: jiff::Timestamp) -> String {
    match days(then, jiff::Timestamp::now(), zone()) {
        0 => t("today").to_string(),
        1 => t("yesterday").to_string(),
        n => tf("{n} days ago", &[("n", &n)]),
    }
}

/// The midnights of `zone` between two moments.
fn days(then: jiff::Timestamp, now: jiff::Timestamp, zone: &jiff::tz::TimeZone) -> i32 {
    let date = |at: jiff::Timestamp| at.to_zoned_datetime(zone.clone()).date();
    (date(now) - date(then)).get_days().max(0)
}
