//! Scheduled-event helpers: list sections, local-time formatting and the
//! `<input type="datetime-local">` round trip.

use chrono::{Datelike, Duration, NaiveDateTime, TimeZone, Timelike, Utc};
use miackalvin_proto::models::{EventStatus, ScheduledEvent, Timestamp};

/// Events worth listing: active first, then upcoming by start time.
/// Completed and cancelled events are dropped.
pub fn visible_events(events: &[ScheduledEvent]) -> Vec<ScheduledEvent> {
    let mut v: Vec<ScheduledEvent> = events
        .iter()
        .filter(|e| matches!(e.status, EventStatus::Active | EventStatus::Scheduled))
        .cloned()
        .collect();
    v.sort_by(|a, b| {
        let rank = |e: &ScheduledEvent| u8::from(e.status != EventStatus::Active);
        rank(a)
            .cmp(&rank(b))
            .then(a.start_at.cmp(&b.start_at))
            .then(a.id.cmp(&b.id))
    });
    v
}

/// The first active event (for the sidebar banner).
pub fn live_event(events: &[ScheduledEvent]) -> Option<&ScheduledEvent> {
    events
        .iter()
        .filter(|e| e.status == EventStatus::Active)
        .min_by_key(|e| e.start_at)
}

/// Upcoming (scheduled, not yet started) event count.
pub fn upcoming_count(events: &[ScheduledEvent]) -> usize {
    events
        .iter()
        .filter(|e| e.status == EventStatus::Scheduled)
        .count()
}

/// Parse an `<input type="datetime-local">` value (`2026-03-02T14:30`, with
/// optional seconds) in `tz`.
pub fn parse_local_input<T: TimeZone>(s: &str, tz: &T) -> Option<Timestamp> {
    let s = s.trim();
    let naive = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S"))
        .ok()?;
    tz.from_local_datetime(&naive)
        .earliest()
        .map(|t| t.with_timezone(&Utc))
}

/// Format for `<input type="datetime-local">`.
pub fn to_local_input<T: TimeZone>(t: Timestamp, tz: &T) -> String {
    let l = t.with_timezone(tz).naive_local();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}",
        l.year(),
        l.month(),
        l.day(),
        l.hour(),
        l.minute()
    )
}

/// Default start for a new event: the next full hour at least 30 minutes away.
pub fn default_start(now: Timestamp) -> Timestamp {
    let t = now + Duration::minutes(30);
    let rounded = t
        .with_minute(0)
        .and_then(|t| t.with_second(0))
        .and_then(|t| t.with_nanosecond(0))
        .unwrap_or(t);
    if rounded < t {
        rounded + Duration::hours(1)
    } else {
        rounded
    }
}

/// "Starts in 3 hours", "Started 10 minutes ago", "Tomorrow" style hint.
pub fn countdown(start: Timestamp, now: Timestamp) -> String {
    let d = start - now;
    let past = d < Duration::zero();
    let a = if past { -d } else { d };
    let span = if a < Duration::minutes(1) {
        return if past {
            "Started just now".into()
        } else {
            "Starting now".into()
        };
    } else if a < Duration::hours(1) {
        unit(a.num_minutes(), "minute")
    } else if a < Duration::days(1) {
        unit(a.num_hours(), "hour")
    } else {
        unit(a.num_days(), "day")
    };
    if past {
        format!("Started {span} ago")
    } else {
        format!("Starts in {span}")
    }
}

fn unit(n: i64, u: &str) -> String {
    if n == 1 {
        format!("1 {u}")
    } else {
        format!("{n} {u}s")
    }
}

/// Validate editor input; returns an error message.
pub fn validate_times(
    start: Option<Timestamp>,
    end: Option<Timestamp>,
    now: Timestamp,
    creating: bool,
) -> Result<(), &'static str> {
    let Some(s) = start else {
        return Err("Pick a start time.");
    };
    if creating && s < now - Duration::minutes(1) {
        return Err("The start time is in the past.");
    }
    if let Some(e) = end
        && e <= s
    {
        return Err("The end time must be after the start.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;
    use miackalvin_proto::models::EventLocation;
    use miackalvin_proto::{EventId, GuildId, UserId};

    fn ev(status: EventStatus, start_h: i64) -> ScheduledEvent {
        ScheduledEvent {
            id: EventId::new(),
            guild_id: GuildId::NIL,
            creator_id: UserId::NIL,
            name: format!("{status:?}{start_h}"),
            description: String::new(),
            location: EventLocation::External {
                location: "park".into(),
            },
            start_at: Utc.with_ymd_and_hms(2026, 5, 1, 0, 0, 0).unwrap() + Duration::hours(start_h),
            end_at: None,
            status,
            cover: None,
            interested_count: 0,
            me_interested: false,
        }
    }

    #[test]
    fn lists_active_then_upcoming() {
        let all = vec![
            ev(EventStatus::Scheduled, 10),
            ev(EventStatus::Completed, 1),
            ev(EventStatus::Active, 5),
            ev(EventStatus::Scheduled, 2),
            ev(EventStatus::Cancelled, 3),
        ];
        let v: Vec<String> = visible_events(&all).into_iter().map(|e| e.name).collect();
        assert_eq!(v, ["Active5", "Scheduled2", "Scheduled10"]);
        assert_eq!(live_event(&all).map(|e| e.name.as_str()), Some("Active5"));
        assert_eq!(upcoming_count(&all), 2);
        assert!(live_event(&all[..2]).is_none());
    }

    #[test]
    fn datetime_local_round_trip() {
        let tz = FixedOffset::east_opt(-4 * 3600).unwrap();
        let t = parse_local_input("2026-03-02T14:30", &tz).unwrap();
        assert_eq!(t.to_rfc3339(), "2026-03-02T18:30:00+00:00");
        assert_eq!(to_local_input(t, &tz), "2026-03-02T14:30");
        assert!(parse_local_input("2026-03-02T14:30:15", &tz).is_some());
        assert!(parse_local_input("2026-03-02", &tz).is_none());
        assert!(parse_local_input("", &tz).is_none());
    }

    #[test]
    fn defaults_and_countdowns() {
        let now = Utc.with_ymd_and_hms(2026, 5, 1, 10, 10, 0).unwrap();
        assert_eq!(default_start(now).to_rfc3339(), "2026-05-01T11:00:00+00:00");
        let now2 = Utc.with_ymd_and_hms(2026, 5, 1, 10, 40, 0).unwrap();
        assert_eq!(
            default_start(now2).to_rfc3339(),
            "2026-05-01T12:00:00+00:00"
        );
        assert_eq!(
            countdown(now + Duration::hours(3), now),
            "Starts in 3 hours"
        );
        assert_eq!(
            countdown(now + Duration::minutes(1), now),
            "Starts in 1 minute"
        );
        assert_eq!(
            countdown(now - Duration::minutes(10), now),
            "Started 10 minutes ago"
        );
        assert_eq!(countdown(now + Duration::days(2), now), "Starts in 2 days");
        assert_eq!(countdown(now, now), "Starting now");
    }

    #[test]
    fn validates_times() {
        let now = Utc::now();
        let h = Duration::hours(1);
        assert!(validate_times(Some(now + h), None, now, true).is_ok());
        assert!(validate_times(None, None, now, true).is_err());
        assert!(validate_times(Some(now - h), None, now, true).is_err());
        assert!(validate_times(Some(now - h), None, now, false).is_ok());
        assert!(validate_times(Some(now + h), Some(now), now, true).is_err());
    }
}
