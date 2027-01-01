//! Connection for the tests that need a real database.
//!
//! They are `#[ignore]`d and named `db_*`.  Run them against a throwaway local
//! database (migrations are applied to it):
//!   TEST_DATABASE_URL=postgres://…@127.0.0.1/… cargo test db_ -- --ignored
//! DATABASE_URL is deliberately not used: backend/.env may point it at the
//! live database.

use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};

pub async fn local_pool() -> PgPool {
    let url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL not set");
    let options: PgConnectOptions = url.parse().expect("TEST_DATABASE_URL is not a valid URL");
    assert!(
        matches!(options.get_host(), "localhost" | "127.0.0.1" | "::1" | "[::1]"),
        "database tests only run against a local database"
    );
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .expect("connect to the test database");
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("run migrations");
    pool
}

/// A value no other test run has used.
pub fn unique(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4())
}
