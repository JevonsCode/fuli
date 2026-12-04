//! Times as people say them: "刚刚", "3 小时前", "昨天", or the date when it is long ago.

use chrono::{DateTime, Local, Utc};
use fuli_ui_kit::Locale;

/// How long ago `stamp` (RFC 3339, as the service writes it) was, seen from `now`.
/// An unreadable stamp gives an empty string, never the raw text.
pub fn ago(stamp: &str, now: DateTime<Utc>, l: Locale) -> String {
    let Ok(then) = DateTime::parse_from_rfc3339(stamp.trim()) else {
        return String::new();
    };
    let then = then.with_timezone(&Utc);
    let minutes = (now - then).num_minutes();
    match minutes {
        // A clock a little ahead of ours still reads as now.
        i64::MIN..=0 => l.s("time.just_now").to_string(),
        1..=59 => l.f("time.minutes_ago", &[("n", &minutes)]),
        60..=1439 => l.f("time.hours_ago", &[("n", &(minutes / 60))]),
        1440..=2879 => l.s("time.yesterday").to_string(),
        2880..=43199 => l.f("time.days_ago", &[("n", &(minutes / 1440))]),
        _ => then.with_timezone(&Local).format("%Y-%m-%d").to_string(),
    }
}

/// The clock time of `stamp` in the person's time zone ("14:05"), for log rows.
pub fn clock(stamp: &str) -> String {
    DateTime::parse_from_rfc3339(stamp.trim())
        .map(|t| t.with_timezone(&Local).format("%H:%M").to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap()
    }

    #[test]
    fn recent_times_read_as_minutes_hours_and_days_in_both_languages() {
        let zh = Locale::ZhCn;
        let en = Locale::EnUs;
        assert_eq!(ago("2026-12-05T11:59:40Z", now(), zh), "刚刚");
        assert_eq!(ago("2026-12-05T12:00:30Z", now(), en), "just now");
        assert_eq!(ago("2026-12-05T11:55:00Z", now(), zh), "5 分钟前");
        assert_eq!(ago("2026-12-05T11:55:00Z", now(), en), "5 min ago");
        assert_eq!(ago("2026-12-05T09:00:00Z", now(), zh), "3 小时前");
        assert_eq!(ago("2026-12-05T09:00:00Z", now(), en), "3 h ago");
        assert_eq!(ago("2026-12-04T10:00:00Z", now(), zh), "昨天");
        assert_eq!(ago("2026-12-01T12:00:00Z", now(), en), "4 days ago");
        // Offsets other than UTC are read correctly.
        assert_eq!(ago("2026-12-05T19:30:00+08:00", now(), en), "30 min ago");
    }

    #[test]
    fn long_ago_shows_the_date_and_rubbish_shows_nothing() {
        let old = ago("2025-01-02T03:04:05Z", now(), Locale::ZhCn);
        assert!(old.starts_with("2025-01-0"), "{old}");
        assert_eq!(ago("yesterday-ish", now(), Locale::EnUs), "");
        assert_eq!(ago("", now(), Locale::EnUs), "");
        assert_eq!(clock("not a time"), "");
        assert_eq!(clock("2026-12-05T12:00:00Z").len(), 5);
    }
}
