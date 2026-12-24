//! Dates without a date library: Unix seconds to "YYYY-MM-DD HH:MM:SS" and friendly ages.
use std::sync::OnceLock;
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

/// Seconds the local clock is ahead of UTC, asked once (0 if the system won't say).
/// Looks the time zone up ahead of time, on its own thread, so the first date drawn doesn't
/// wait for it (on Windows that means starting PowerShell).
pub fn warm_up() {
    std::thread::spawn(local_offset);
}

pub fn local_offset() -> i64 {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    *OFFSET.get_or_init(|| ask_offset().unwrap_or(0))
}

#[cfg(unix)]
fn ask_offset() -> Option<i64> {
    let out = std::process::Command::new("date").arg("+%z").output().ok()?;
    parse_zone(&String::from_utf8(out.stdout).ok()?)
}

/// `+0600` (as `date +%z` prints it) → seconds.
#[cfg(unix)]
fn parse_zone(s: &str) -> Option<i64> {
    let s = s.trim();
    let sign = if s.starts_with('-') { -1 } else { 1 };
    let n: i64 = s.get(1..)?.parse().ok()?;
    Some(sign * (n / 100 * 3600 + n % 100 * 60))
}

#[cfg(windows)]
fn ask_offset() -> Option<i64> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", "[TimeZoneInfo]::Local.GetUtcOffset([DateTime]::Now).TotalSeconds"])
        .creation_flags(0x0800_0000) // no console window
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    String::from_utf8(out.stdout).ok()?.trim().parse().ok()
}

#[cfg(not(any(unix, windows)))]
fn ask_offset() -> Option<i64> {
    None
}

/// Days since 1970-01-01 to (year, month, day), from Howard Hinnant's civil calendar algorithm.
pub fn civil(days: i64) -> (i64, u32, u32) {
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

/// The other way: the days from 1970-01-01 to a date.
pub fn days(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * i64::from(if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// `2026-12-24 09:05:00` (the clock the seconds are in, usually UTC).
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
pub fn format_unix(secs: i64) -> String {
    let (y, m, d) = civil(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// `24 Dec 2026`, on the local calendar.
pub fn format_day(secs: i64) -> String {
    day_at(secs, local_offset())
}

fn day_at(secs: i64, offset: i64) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (y, m, d) = civil((secs + offset).div_euclid(86_400));
    format!("{d} {} {y}", MONTHS[(m - 1) as usize])
}

/// "today", "yesterday", "5 days ago", "3 months ago", "2 years ago".
pub fn ago(secs: i64, now: i64) -> String {
    ago_at(secs, now, local_offset())
}

fn ago_at(secs: i64, now: i64, offset: i64) -> String {
    // Count midnights passed, not 24-hour blocks: last night is "yesterday".
    let day = |t: i64| (t + offset).div_euclid(86_400);
    let days = (day(now) - day(secs)).max(0);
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
        assert_eq!(day_at(951_782_400, 0), "29 Feb 2000");
        assert_eq!(format_unix(-1), "1969-12-31 23:59:59");
    }

    #[test]
    fn ages() {
        let d = 86_400;
        assert_eq!(ago_at(100 * d, 100 * d + 5, 0), "today");
        assert_eq!(ago_at(0, d, 0), "yesterday");
        assert_eq!(ago_at(0, 10 * d, 0), "10 days ago");
        assert_eq!(ago_at(0, 90 * d, 0), "3 months ago");
        assert_eq!(ago_at(0, 800 * d, 0), "2 years ago");
        assert_eq!(ago_at(d - 60, d + 60, 0), "yesterday", "two minutes apart, across midnight");
    }

    #[test]
    fn local_calendar() {
        // 02:00 on 24 Dec 2026 in Dhaka (UTC+6) is still the 23rd in UTC.
        let (saved, dhaka) = (1_798_056_000, 6 * 3600);
        assert_eq!(day_at(saved, 0), "23 Dec 2026");
        assert_eq!(day_at(saved, dhaka), "24 Dec 2026");
        assert_eq!(ago_at(saved, saved + 10 * 3600, dhaka), "today");
    }

    #[cfg(unix)]
    #[test]
    fn zones() {
        assert_eq!(parse_zone("+0600\n"), Some(21_600));
        assert_eq!(parse_zone("-0330"), Some(-12_600));
        assert_eq!(parse_zone(""), None);
    }

    #[test]
    fn sizes() {
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1536), "1.5 KB");
        assert_eq!(size(250_000_000), "250 MB");
        assert_eq!(size(3_200_000_000), "3.2 GB");
    }
}
