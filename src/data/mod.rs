//! The values the operations answer with, and what programs and the kernel print read into
//! them. Pure functions, tested against real output.

pub mod aur;
pub mod cleanup;
pub mod features;
pub mod firmware;
pub mod journal;
pub mod mirrors;
pub mod news;
pub mod packages;
pub mod services;
pub mod system;
pub mod updates;
pub mod usage;
pub mod versions;

/// The local time zone, read once at the start: jiff reads it anew from disk every few
/// minutes, and the thread of the interface reads no file after the start.
pub fn zone() -> &'static jiff::tz::TimeZone {
    static ZONE: std::sync::OnceLock<jiff::tz::TimeZone> = std::sync::OnceLock::new();
    ZONE.get_or_init(jiff::tz::TimeZone::system)
}

use crate::i18n::{t, tf};

/// `8.08 MiB` as bytes, as pacman prints sizes.
pub fn parse_size(s: &str) -> u64 {
    let mut parts = s.split_whitespace();
    let value: f64 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let unit = match parts.next().unwrap_or("B") {
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    (value * unit).round() as u64
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    // Rounded to a tenth, 1023.95 would read 1024.0 of the smaller unit.
    while value >= 1023.95 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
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

/// A local date as `2026-10-15`.
pub fn date(then: jiff::Timestamp) -> String {
    then.to_zoned_datetime(zone().clone())
        .strftime("%Y-%m-%d")
        .to_string()
}
