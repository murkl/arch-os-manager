//! What the scripts and the kernel print, read into values. Pure functions, tested against real
//! output.

pub mod aur;
pub mod cleanup;
pub mod features;
pub mod firmware;
pub mod journal;
pub mod mirrors;
pub mod news;
pub mod packages;
pub mod screening;
pub mod services;
pub mod system;
pub mod updates;
pub mod usage;
pub mod vercmp;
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Yesterday evening is yesterday in the morning, beside the date of yesterday.
    #[test]
    fn days_ago_count_midnights_not_hours() {
        let zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(1));
        let at = |time: &str| -> jiff::Timestamp { format!("{time}+01:00").parse().unwrap() };
        let now = at("2026-11-30T08:00:00");
        assert_eq!(days(at("2026-11-30T00:01:00"), now, &zone), 0);
        assert_eq!(days(at("2026-11-29T23:00:00"), now, &zone), 1);
        assert_eq!(days(at("2026-11-28T09:00:00"), now, &zone), 2);
        assert_eq!(
            days(at("2026-12-01T09:00:00"), now, &zone),
            0,
            "a clock set back"
        );
    }

    #[test]
    fn sizes_round_trip_in_pacman_units() {
        assert_eq!(parse_size("8.08 MiB"), 8_472_494);
        assert_eq!(parse_size("512.00 B"), 512);
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(8_472_494), "8.1 MiB");
        assert_eq!(format_size(3 * 1024 * 1024 * 1024), "3.0 GiB");
        assert_eq!(format_size(1024 * 1024 - 1), "1.0 MiB");
        assert_eq!(format_size(1023), "1023 B");
    }
}
