//! Clocks and the calendar: the time now, and dates from days and back.
//!
//! Everything that turns a time into a date, here or in the server, does
//! it through this module (the arithmetic was written out where it was
//! needed: six times).

use std::time::{SystemTime, UNIX_EPOCH};

fn since_epoch() -> std::time::Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// Seconds since the Unix epoch.
pub fn now_secs() -> u64 {
    since_epoch().as_secs()
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    since_epoch().as_millis() as u64
}

/// Microseconds since the Unix epoch.
pub fn now_us() -> u64 {
    since_epoch().as_micros() as u64
}

/// The names of the months as dates abbreviate them in English.
pub const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// The names of the months in English.
pub const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The names of the days of the week in English, from Sunday.
pub const DAY_NAMES: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// The days of the week as dates abbreviate them in English, from Sunday.
pub const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// The (year, month, day) of a day counted from 1970-01-01, in the
/// proleptic Gregorian calendar (Howard Hinnant's `civil_from_days`).
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    // (Bounded to some 2.7 billion years either way: a serial of 1e300
    // days overflowed the arithmetic, a panic or a wrong date.)
    let z = days.clamp(-1_000_000_000_000, 1_000_000_000_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// The day, counted from 1970-01-01, of a date (`m` from 1 to 12).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y.clamp(-2_000_000_000, 2_000_000_000);
    let m = i64::from(m);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A time of day and its date, UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Utc {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

/// The date and time of seconds since the Unix epoch (before it too).
pub fn utc(secs: i64) -> Utc {
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400) as u32;
    Utc { year, month, day, hour: rem / 3600, minute: rem / 60 % 60, second: rem % 60 }
}

impl Utc {
    /// `2026-11-19T11:09:05Z`.
    pub fn iso(&self) -> String {
        let Utc { year, month, day, hour, minute, second } = *self;
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
    }

    /// `20261119110905`.
    pub fn compact(&self) -> String {
        let Utc { year, month, day, hour, minute, second } = *self;
        format!("{year:04}{month:02}{day:02}{hour:02}{minute:02}{second:02}")
    }
}

/// `2026-11-07T16:24:03.826Z` from milliseconds since the Unix epoch.
pub fn iso_ms(ms: u64) -> String {
    let Utc { year, month, day, hour, minute, second } = utc((ms / 1000) as i64);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:03}Z", ms % 1000)
}

/// A length of time as the reference server writes one: `P0DT01H30M00S`.
pub fn iso_duration(secs: u64) -> String {
    format!("P{}DT{:02}H{:02}M{:02}S", secs / 86_400, secs / 3600 % 24, secs / 60 % 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_of_days_and_days_of_dates() {
        for (days, date) in [
            (0, (1970, 1, 1)),
            (-3653, (1960, 1, 1)),
            (-1, (1969, 12, 31)),
            (11_016, (2000, 2, 29)),
            (11_017, (2000, 3, 1)),
            (47_541, (2100, 3, 1)),
            (47_540, (2100, 2, 28)),
            (-719_468, (0, 3, 1)),
            (-719_469, (0, 2, 29)),
        ] {
            assert_eq!(civil_from_days(days), date, "day {days}");
            assert_eq!(days_from_civil(date.0, date.1, date.2), days, "{date:?}");
        }
        // Every day of eight centuries goes to a date and comes back, each
        // the day after the one before.
        let mut before = civil_from_days(-150_000 - 1);
        for days in -150_000..150_000 {
            let date = civil_from_days(days);
            assert_eq!(days_from_civil(date.0, date.1, date.2), days);
            assert!(date > before && (1..=12).contains(&date.1) && (1..=31).contains(&date.2));
            before = date;
        }
    }

    #[test]
    fn times_are_written_in_utc() {
        // (Two times everyone can check: the billionth second, and 1.7 billion.)
        let t = utc(1_000_000_000);
        assert_eq!((t.iso(), t.compact()), ("2001-09-09T01:46:40Z".to_string(), "20010909014640".to_string()));
        assert_eq!(utc(1_700_000_000).iso(), "2023-11-14T22:13:20Z");
        assert_eq!(utc(-1).iso(), "1969-12-31T23:59:59Z");
        assert_eq!(iso_ms(1_700_000_000_826), "2023-11-14T22:13:20.826Z");
        assert_eq!(iso_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_duration(5400), "P0DT01H30M00S");
        assert_eq!(iso_duration(90_061), "P1DT01H01M01S");
    }
}
