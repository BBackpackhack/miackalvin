//! Human-friendly dates for dividers, message timestamps and lists.

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, Timelike};
use miackalvin_proto::models::Timestamp;

const MONTHS: [&str; 12] = [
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

const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// Convert to the viewer's local time.
pub fn local(ts: Timestamp) -> NaiveDateTime {
    ts.with_timezone(&chrono::Local).naive_local()
}

/// "Today" / "Yesterday" / "Monday, March 2, 2026".
pub fn day_label(day: NaiveDate, today: NaiveDate) -> String {
    if day == today {
        return "Today".into();
    }
    if Some(day) == today.pred_opt() {
        return "Yesterday".into();
    }
    format!(
        "{}, {} {}, {}",
        WEEKDAYS[day.weekday().num_days_from_monday() as usize],
        MONTHS[day.month0() as usize],
        day.day(),
        day.year()
    )
}

/// "14:05".
pub fn clock(t: NaiveDateTime) -> String {
    format!("{:02}:{:02}", t.hour(), t.minute())
}

/// Header timestamp: "Today at 14:05", "Yesterday at 09:12", "03/02/2026 14:05".
pub fn message_time(t: NaiveDateTime, today: NaiveDate) -> String {
    let d = t.date();
    if d == today {
        format!("Today at {}", clock(t))
    } else if Some(d) == today.pred_opt() {
        format!("Yesterday at {}", clock(t))
    } else {
        format!("{:02}/{:02}/{} {}", d.month(), d.day(), d.year(), clock(t))
    }
}

/// Tooltip: "Monday, March 2, 2026 at 14:05".
pub fn full(t: NaiveDateTime) -> String {
    let d = t.date();
    format!(
        "{}, {} {}, {} at {}",
        WEEKDAYS[d.weekday().num_days_from_monday() as usize],
        MONTHS[d.month0() as usize],
        d.day(),
        d.year(),
        clock(t)
    )
}

/// "just now", "5 minutes ago", "3 hours ago", "2 days ago", or a date.
pub fn relative(t: NaiveDateTime, now: NaiveDateTime) -> String {
    let d = now - t;
    if d < Duration::minutes(1) {
        "just now".into()
    } else if d < Duration::hours(1) {
        plural(d.num_minutes(), "minute")
    } else if d < Duration::days(1) {
        plural(d.num_hours(), "hour")
    } else if d < Duration::days(30) {
        plural(d.num_days(), "day")
    } else {
        let day = t.date();
        format!(
            "{} {}, {}",
            MONTHS[day.month0() as usize],
            day.day(),
            day.year()
        )
    }
}

fn plural(n: i64, unit: &str) -> String {
    if n == 1 {
        format!("1 {unit} ago")
    } else {
        format!("{n} {unit}s ago")
    }
}

/// "Member since Mar 2, 2026".
pub fn short_date(t: NaiveDateTime) -> String {
    let d = t.date();
    format!(
        "{} {}, {}",
        &MONTHS[d.month0() as usize][..3],
        d.day(),
        d.year()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn day_labels() {
        let today = day(2026, 3, 4);
        assert_eq!(day_label(today, today), "Today");
        assert_eq!(day_label(day(2026, 3, 3), today), "Yesterday");
        assert_eq!(day_label(day(2026, 3, 2), today), "Monday, March 2, 2026");
        assert_eq!(
            day_label(day(2025, 12, 31), today),
            "Wednesday, December 31, 2025"
        );
    }

    #[test]
    fn message_times() {
        let today = day(2026, 3, 4);
        let t = today.and_hms_opt(9, 5, 0).unwrap();
        assert_eq!(message_time(t, today), "Today at 09:05");
        let y = day(2026, 3, 3).and_hms_opt(23, 59, 0).unwrap();
        assert_eq!(message_time(y, today), "Yesterday at 23:59");
        let old = day(2026, 1, 2).and_hms_opt(8, 0, 0).unwrap();
        assert_eq!(message_time(old, today), "01/02/2026 08:00");
        assert_eq!(full(old), "Friday, January 2, 2026 at 08:00");
    }

    #[test]
    fn relative_times() {
        let now = day(2026, 3, 4).and_hms_opt(12, 0, 0).unwrap();
        assert_eq!(relative(now - Duration::seconds(20), now), "just now");
        assert_eq!(relative(now - Duration::minutes(1), now), "1 minute ago");
        assert_eq!(relative(now - Duration::minutes(5), now), "5 minutes ago");
        assert_eq!(relative(now - Duration::hours(3), now), "3 hours ago");
        assert_eq!(relative(now - Duration::days(2), now), "2 days ago");
        assert_eq!(relative(now - Duration::days(90), now), "December 4, 2025");
        assert_eq!(short_date(now), "Mar 4, 2026");
    }
}
