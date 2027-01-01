//! Jamaica local time, for every "today" decision.
//!
//! Jamaica is UTC-5 all year (no daylight saving), so a fixed offset matches
//! the 'America/Jamaica' zone used in SQL.  The server itself runs in UTC,
//! where the date is already tomorrow from 7 pm Jamaica time.

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, NaiveTime, Utc};

pub fn at(instant: DateTime<Utc>) -> NaiveDateTime {
    instant.naive_utc() - Duration::hours(5)
}

pub fn now() -> NaiveDateTime {
    at(Utc::now())
}

pub fn today() -> NaiveDate {
    now().date()
}

/// Assumed start for a hearing listed without a time.  Most lists start at
/// 10 am, so a "today" alert after that could already be late.
fn default_hearing_time() -> NaiveTime {
    NaiveTime::from_hms_opt(10, 0, 0).expect("10:00 is a valid time")
}

/// Whether a hearing reminder is still true at `now` (Jamaica time).
///
/// Checked when the reminder is created and again just before it is emailed,
/// because the server may have been asleep or the hearing moved in between.
/// Notification types that are not time-bound always pass.
pub fn reminder_is_current(
    notification_type: &str,
    event_date: Option<NaiveDate>,
    event_time: Option<NaiveTime>,
    now: NaiveDateTime,
) -> bool {
    match notification_type {
        "sitting_reminder_morning" => {
            event_date == Some(now.date())
                && now.time() < event_time.unwrap_or_else(default_hearing_time)
        }
        "sitting_reminder_1d" => event_date == Some(now.date() + Duration::days(1)),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn date(d: u32) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(2026, 11, d)
    }
    fn time(h: u32, m: u32) -> Option<NaiveTime> {
        NaiveTime::from_hms_opt(h, m, 0)
    }
    /// A Jamaica wall-clock time in November 2026.
    fn local(d: u32, h: u32, m: u32) -> NaiveDateTime {
        date(d).unwrap().and_time(time(h, m).unwrap())
    }
    fn today_alert(d: u32, t: Option<NaiveTime>, now: NaiveDateTime) -> bool {
        reminder_is_current("sitting_reminder_morning", date(d), t, now)
    }

    #[test]
    fn evening_in_jamaica_is_still_the_same_day() {
        // 02:19 UTC on the 20th is 9:19 pm on the 19th in Jamaica.
        let instant = Utc.with_ymd_and_hms(2026, 11, 20, 2, 19, 0).unwrap();
        assert_eq!(at(instant), local(19, 21, 19));
        // Midnight in Jamaica is 05:00 UTC.
        let midnight = Utc.with_ymd_and_hms(2026, 11, 20, 5, 0, 0).unwrap();
        assert_eq!(at(midnight).date(), date(20).unwrap());
    }

    #[test]
    fn no_today_alert_at_9_19_pm_for_a_10_am_hearing() {
        assert!(!today_alert(19, time(10, 0), local(19, 21, 19)));
    }

    #[test]
    fn today_alert_stops_at_the_hearing_time() {
        assert!(today_alert(19, time(10, 0), local(19, 6, 0)));
        assert!(today_alert(19, time(10, 0), local(19, 9, 59)));
        assert!(!today_alert(19, time(10, 0), local(19, 10, 0)));
        // An afternoon hearing can still be announced after 10 am.
        assert!(today_alert(19, time(14, 0), local(19, 10, 5)));
    }

    #[test]
    fn today_alert_needs_the_right_day() {
        assert!(!today_alert(19, time(10, 0), local(20, 6, 0)));
        assert!(!today_alert(20, time(10, 0), local(19, 6, 0)));
        assert!(!reminder_is_current(
            "sitting_reminder_morning",
            None,
            None,
            local(19, 6, 0)
        ));
    }

    #[test]
    fn hearing_without_a_time_is_treated_as_10_am() {
        assert!(today_alert(19, None, local(19, 6, 0)));
        assert!(!today_alert(19, None, local(19, 10, 0)));
    }

    #[test]
    fn tomorrow_alert_is_dropped_once_it_is_the_day() {
        let tomorrow = |now| reminder_is_current("sitting_reminder_1d", date(20), time(10, 0), now);
        assert!(tomorrow(local(19, 6, 0)));
        assert!(tomorrow(local(19, 23, 59)));
        assert!(!tomorrow(local(20, 0, 0)));
    }

    #[test]
    fn other_notifications_are_not_time_bound() {
        assert!(reminder_is_current(
            "case_listed",
            date(1),
            time(10, 0),
            local(19, 21, 0)
        ));
        assert!(reminder_is_current(
            "new_judgment",
            None,
            None,
            local(19, 21, 0)
        ));
    }
}
