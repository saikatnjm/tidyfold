//! Dates without a date library: Unix seconds to "YYYY-MM-DD HH:MM:SS" and friendly ages.
use std::time::{SystemTime, UNIX_EPOCH};

pub fn unix(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

pub fn now() -> i64 {
    unix(SystemTime::now())
}

/// Days since 1970-01-01 to (year, month, day), from Howard Hinnant's civil calendar algorithm.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// `2026-12-24 09:05:00` (the clock the seconds are in, usually UTC).
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
pub fn format_unix(secs: i64) -> String {
    let (y, m, d) = civil(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// `24 Dec 2026`.
pub fn format_day(secs: i64) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (y, m, d) = civil(secs.div_euclid(86_400));
    format!("{d} {} {y}", MONTHS[(m - 1) as usize])
}

/// "today", "yesterday", "5 days ago", "3 months ago", "2 years ago".
pub fn ago(secs: i64, now: i64) -> String {
    let days = (now - secs).max(0) / 86_400;
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        2..=59 => format!("{days} days ago"),
        60..=729 => format!("{} months ago", days / 30),
        _ => format!("{} years ago", days / 365),
    }
}

/// 1536 → "1.5 KB" (powers of 1000, like Files, Finder and Explorer's newer views).
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / 1000.0;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if v >= 100.0 {
        format!("{v:.0} {}", UNITS[i])
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_dates() {
        assert_eq!(format_unix(0), "1970-01-01 00:00:00");
        assert_eq!(format_unix(1_798_070_700), "2026-12-24 00:05:00");
        assert_eq!(format_day(951_782_400), "29 Feb 2000");
        assert_eq!(format_unix(-1), "1969-12-31 23:59:59");
    }

    #[test]
    fn ages() {
        let d = 86_400;
        assert_eq!(ago(100 * d, 100 * d + 5), "today");
        assert_eq!(ago(0, d), "yesterday");
        assert_eq!(ago(0, 10 * d), "10 days ago");
        assert_eq!(ago(0, 90 * d), "3 months ago");
        assert_eq!(ago(0, 800 * d), "2 years ago");
    }

    #[test]
    fn sizes() {
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1536), "1.5 KB");
        assert_eq!(size(250_000_000), "250 MB");
        assert_eq!(size(3_200_000_000), "3.2 GB");
    }
}
