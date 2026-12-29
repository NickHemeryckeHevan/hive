//! The little that the panel needs to know about time.

use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since 1970.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `2026-12-29 10:12 UTC`
pub(crate) fn show(at: u64) -> String {
    let (mut day, second) = (at / 86_400, at % 86_400);
    let mut year = 1970;
    while day >= days_in_year(year) {
        day -= days_in_year(year);
        year += 1;
    }
    let mut month = 1;
    while day >= days_in(year, month) {
        day -= days_in(year, month);
        month += 1;
    }
    let (hour, minute) = (second / 3600, second % 3600 / 60);
    format!("{year}-{month:02}-{:02} {hour:02}:{minute:02} UTC", day + 1)
}

/// `2026-12-29T10:12:30Z`
#[cfg(feature = "uploads")]
pub(crate) fn stamp(at: u64) -> String {
    let shown = show(at);
    format!("{}T{}:{:02}Z", &shown[..10], &shown[11..16], at % 60)
}

/// Whether this is a day that exists, as `2026-12-29`.
pub(crate) fn is_date(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let [y, m, d] = parts[..] else { return false };
    let fits = |part: &str, long| part.len() == long && part.bytes().all(|b| b.is_ascii_digit());
    if !(fits(y, 4) && fits(m, 2) && fits(d, 2)) {
        return false;
    }
    let number = |part: &str| part.parse::<u64>().unwrap_or_default();
    let (year, month, day) = (number(y), number(m), number(d));
    (1..=12).contains(&month) && (1..=days_in(year, month)).contains(&day)
}

/// `every 5 minutes`
pub(crate) fn every(seconds: u64) -> String {
    let (count, unit) = match seconds {
        s if s % 86_400 == 0 => (s / 86_400, "day"),
        s if s % 3600 == 0 => (s / 3600, "hour"),
        s if s % 60 == 0 => (s / 60, "minute"),
        s => (s, "second"),
    };
    match count {
        1 => format!("every {unit}"),
        _ => format!("every {count} {unit}s"),
    }
}

fn is_leap(year: u64) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn days_in_year(year: u64) -> u64 {
    365 + u64::from(is_leap(year))
}

fn days_in(year: u64, month: u64) -> u64 {
    match month {
        2 => 28 + u64::from(is_leap(year)),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_dates() {
        assert_eq!(show(0), "1970-01-01 00:00 UTC");
        assert_eq!(show(951_782_400), "2000-02-29 00:00 UTC");
        assert_eq!(show(1_798_539_132), "2026-12-29 10:12 UTC");
        assert!(is_date("2028-02-29") && is_date("2026-12-31"));
        for no in [
            "2026-02-29",
            "2026-13-01",
            "2026-1-01",
            "2026-01-00",
            "",
            "+026-01-01",
        ] {
            assert!(!is_date(no), "{no}");
        }
        assert_eq!(every(300), "every 5 minutes");
        assert_eq!(every(86_400), "every day");
        assert_eq!(every(90), "every 90 seconds");
    }
}
