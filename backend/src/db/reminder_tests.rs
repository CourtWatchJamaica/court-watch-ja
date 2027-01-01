//! Hearing reminders are only created while they are still true.

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use sqlx::PgPool;

use super::queries;
use super::test_db::{local_pool, unique};

/// A Jamaica wall-clock time in November 2026.
fn local(d: u32, h: u32, m: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 11, d)
        .unwrap()
        .and_hms_opt(h, m, 0)
        .unwrap()
}

/// A user tracking one hearing on Nov 19.
async fn track_hearing(pool: &PgPool, time: Option<NaiveTime>) -> i32 {
    let email = format!("{}@example.invalid", unique("reminder-test"));
    let user = queries::create_user(pool, &email, "not-a-hash", None)
        .await
        .unwrap()
        .id;
    let sitting: i32 = sqlx::query_scalar(
        "INSERT INTO court_sittings (case_number, title, court_division, event_date, event_time)
         VALUES ($1, 'A v B', 'Civil', $2, $3) RETURNING id",
    )
    .bind(unique("SU2026CV"))
    .bind(local(19, 0, 0).date())
    .bind(time)
    .fetch_one(pool)
    .await
    .unwrap();
    queries::add_user_case(pool, user, sitting, "sitting")
        .await
        .unwrap();
    user
}

async fn reminders(pool: &PgPool, user: i32) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT type FROM notifications
         WHERE user_id = $1 AND type LIKE 'sitting_reminder%' ORDER BY id",
    )
    .bind(user)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore]
async fn db_today_reminder_is_not_created_after_the_hearing() {
    let pool = local_pool().await;
    let ten = NaiveTime::from_hms_opt(10, 0, 0);

    // The reported case: 10:00 am hearing, first pass of the day at 9:19 pm.
    let late = track_hearing(&pool, ten).await;
    let untimed = track_hearing(&pool, None).await;
    queries::check_notifications_at(&pool, false, local(19, 21, 19)).await;
    assert!(reminders(&pool, late).await.is_empty());
    assert!(reminders(&pool, untimed).await.is_empty());

    // The normal day: one "tomorrow", one "today", and no repeats.
    let user = track_hearing(&pool, ten).await;
    for now in [
        local(18, 6, 0),
        local(18, 10, 0),
        local(19, 6, 0),
        local(19, 9, 0),
        local(19, 10, 0),
    ] {
        queries::check_notifications_at(&pool, false, now).await;
    }
    assert_eq!(
        reminders(&pool, user).await,
        ["sitting_reminder_1d", "sitting_reminder_morning"]
    );
}
