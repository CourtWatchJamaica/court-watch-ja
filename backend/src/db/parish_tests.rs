//! Parish Court listings: what stays hidden, and that it stays hidden.

use chrono::NaiveDate;
use sqlx::PgPool;

use super::queries;
use super::test_db::{local_pool, unique};

const PDF: &str = "https://example.invalid/list.pdf";

fn day(d: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(2026, 11, d)
}

async fn scrape(pool: &PgPool, parish: &str, accused: &str, offence: &str, week: u32, pdf: &str) {
    queries::upsert_parish_case(
        pool,
        parish,
        Some(accused),
        Some(offence),
        Some("Mention"),
        day(week),
        pdf,
        "criminal",
    )
    .await
    .expect("upsert");
}

async fn stored(pool: &PgPool, parish: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM parish_court_cases WHERE parish = $1")
        .bind(parish)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn shown(pool: &PgPool, parish: &str) -> i64 {
    queries::list_parish_cases(pool, Some(parish), None, None, 1, 50)
        .await
        .unwrap()
        .1
}

async fn first_id(pool: &PgPool, parish: &str) -> i32 {
    sqlx::query_scalar("SELECT MIN(id) FROM parish_court_cases WHERE parish = $1")
        .bind(parish)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn new_user(pool: &PgPool) -> i32 {
    let email = format!("{}@example.invalid", unique("parish-test"));
    queries::create_user(pool, &email, "not-a-hash", None)
        .await
        .unwrap()
        .id
}

#[test]
fn switched_off_parish_scrapers_are_not_health_checked() {
    let parish = |on| {
        queries::active_scraper_sources(on)
            .filter(|(source, _, _)| source.starts_with("parish_"))
            .count()
    };
    assert!(parish(true) > 0);
    assert_eq!(parish(false), 0);
    // The other courts are still checked.
    assert!(queries::active_scraper_sources(false).count() > 0);
}

#[tokio::test]
#[ignore]
async fn db_hidden_listing_never_comes_back() {
    let pool = local_pool().await;
    let admin = new_user(&pool).await;
    let parish = unique("Testparish");

    scrape(&pool, &parish, "John Q. Sample", "Larceny", 2, PDF).await;
    scrape(&pool, &parish, "John Q. Sample", "Larceny", 9, PDF).await;
    scrape(&pool, &parish, "Jane Other", "Larceny", 2, PDF).await;
    assert_eq!((stored(&pool, &parish).await, shown(&pool, &parish).await), (3, 3));

    let id = first_id(&pool, &parish).await;
    assert!(queries::hide_parish_listing(&pool, id, Some("request"), admin).await.unwrap());
    assert!(queries::hide_parish_listing(&pool, id, None, admin).await.unwrap(), "hiding twice is fine");

    // Every week's copy is hidden, nobody else's, and the rows are kept.
    assert_eq!((stored(&pool, &parish).await, shown(&pool, &parish).await), (3, 1));
    assert!(queries::get_parish_case(&pool, id).await.unwrap().is_none());

    // The same week again, a later week, and a later week typed differently.
    scrape(&pool, &parish, "John Q. Sample", "Larceny", 2, PDF).await;
    scrape(&pool, &parish, "John Q. Sample", "Larceny", 16, PDF).await;
    scrape(&pool, &parish, "JOHN Q SAMPLE", "larceny.", 23, "https://example.invalid/b.pdf").await;
    assert_eq!((stored(&pool, &parish).await, shown(&pool, &parish).await), (3, 1));

    // Admins can still find it, and can undo.
    let (hidden, total) = queries::admin_search_parish_listings(&pool, Some(&parish), true, 1, 50)
        .await
        .unwrap();
    assert_eq!((hidden.len(), total), (2, 2));
    assert!(hidden.iter().all(|l| l.hidden_at.is_some()));
    assert!(queries::unhide_parish_listing(&pool, id).await.unwrap());
    assert!(!queries::unhide_parish_listing(&pool, id).await.unwrap());
    scrape(&pool, &parish, "John Q. Sample", "Larceny", 16, PDF).await;
    assert_eq!((stored(&pool, &parish).await, shown(&pool, &parish).await), (4, 4));

    assert!(!queries::hide_parish_listing(&pool, -1, None, admin).await.unwrap());
}

#[tokio::test]
#[ignore]
async fn db_parish_notifications_follow_the_setting_and_the_hide_list() {
    let pool = local_pool().await;
    let user = new_user(&pool).await;
    let parish = unique("Testparish");
    scrape(&pool, &parish, "John Q. Sample", "Larceny", 2, PDF).await;
    let id = first_id(&pool, &parish).await;
    sqlx::query(
        "INSERT INTO notifications (user_id, case_id, type, title, message)
         VALUES ($1, $2, 'parish_status_changed', 'John Q. Sample', 'Larceny')",
    )
    .bind(user)
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();

    let in_app = |on| {
        let pool = pool.clone();
        async move {
            let listed = queries::get_notifications(&pool, user, on).await.unwrap().len() as i64;
            let unread = queries::get_unread_notification_count(&pool, user, on).await.unwrap();
            assert_eq!(listed, unread);
            listed
        }
    };
    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(user)
        .fetch_one(&pool)
        .await
        .unwrap();
    let emailed = |on| {
        let (pool, email) = (pool.clone(), email.clone());
        async move {
            let rows = queries::claim_notifications_for_email(&pool, on).await.unwrap();
            rows.iter().filter(|r| r.email == email).count()
        }
    };

    assert_eq!(in_app(false).await, 0, "off: not in the app");
    assert_eq!(emailed(false).await, 0, "off: not emailed");
    assert_eq!(in_app(true).await, 1, "on: shown");

    queries::hide_parish_listing(&pool, id, None, user).await.unwrap();
    assert_eq!(in_app(true).await, 0, "on but hidden: not in the app");
    assert_eq!(emailed(true).await, 0, "on but hidden: not emailed");

    queries::unhide_parish_listing(&pool, id).await.unwrap();
    assert_eq!(emailed(true).await, 1, "on: emailed");
}

#[tokio::test]
#[ignore]
async fn db_parish_sittings_are_left_out_when_off() {
    let pool = local_pool().await;
    let number = unique("PC");
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO court_sittings (case_number, title, court_division, event_date)
         VALUES ($1, 'R v John Q. Sample', 'Parish Court', $2) RETURNING id",
    )
    .bind(&number)
    .bind(day(19))
    .fetch_one(&pool)
    .await
    .unwrap();

    for (on, expected) in [(false, 0), (true, 1)] {
        let (_, total) = queries::list_court_sittings(
            &pool, on, None, None, None, None, None, Some(&number), 1, 50,
        )
        .await
        .unwrap();
        assert_eq!(total, expected, "search, setting on = {on}");

        let one = queries::get_court_sitting_by_id(&pool, id, on).await.unwrap();
        assert_eq!(one.is_some(), on, "by id, setting on = {on}");

        let history = queries::get_sittings_for_case(&pool, &number, on).await.unwrap();
        assert_eq!(history.len() as i64, expected, "case history, setting on = {on}");

        let (_, lookup) = queries::case_lookup(&pool, &number, on).await.unwrap();
        assert_eq!(lookup.len() as i64, expected, "case lookup, setting on = {on}");
    }
}
