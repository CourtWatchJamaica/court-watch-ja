use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use sqlx::PgPool;

use super::models::*;

// Explicit column lists — omit `search_vector` (tsvector, not decodable by sqlx).
const J: &str =
    "id, case_number, title, judge_name, court, date, pdf_url, local_pdf_path, summary_text, created_at, updated_at, source_url, tags";
const S: &str =
    "id, case_number, title, judge_name, court_division, event_type, event_date, event_time, lawyers, pdf_source_url, created_at";

// ── System config ──────────────────────────────────────────────────────────

pub async fn get_system_config(pool: &PgPool, key: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT value FROM system_config WHERE key = $1")
        .bind(key)
        .fetch_optional(pool)
        .await
}

pub async fn set_system_config(pool: &PgPool, key: &str, value: &str) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO system_config (key, value, updated_at)
         VALUES ($1, $2, NOW())
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
    )
    .bind(key)
    .bind(value)
    .execute(pool)
    .await?;
    Ok(())
}

// ── Users ──────────────────────────────────────────────────────────────────

pub async fn create_user(pool: &PgPool, email: &str, password_hash: &str, display_name: Option<&str>) -> sqlx::Result<User> {
    sqlx::query_as::<_, User>(
        "INSERT INTO users (email, password_hash, display_name) VALUES ($1, $2, $3)
         RETURNING id, email, password_hash, role, display_name, created_at, email_verified",
    )
    .bind(email)
    .bind(password_hash)
    .bind(display_name)
    .fetch_one(pool)
    .await
}

pub async fn find_user_by_email(pool: &PgPool, email: &str) -> sqlx::Result<Option<User>> {
    sqlx::query_as::<_, User>(
        "SELECT id, email, password_hash, role, display_name, created_at, email_verified FROM users WHERE email = $1",
    )
    .bind(email)
    .fetch_optional(pool)
    .await
}

pub async fn get_user_by_id(pool: &PgPool, id: i32) -> sqlx::Result<Option<User>> {
    sqlx::query_as::<_, User>(
        "SELECT id, email, password_hash, role, display_name, created_at, email_verified FROM users WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

// ── Admin: User management ─────────────────────────────────────────────────

pub async fn admin_list_users(pool: &PgPool) -> sqlx::Result<Vec<User>> {
    sqlx::query_as::<_, User>(
        "SELECT id, email, password_hash, role, display_name, created_at, email_verified FROM users ORDER BY created_at DESC",
    )
    .fetch_all(pool)
    .await
}

pub async fn admin_set_user_role(
    pool: &PgPool,
    user_id: i32,
    role: &str,
) -> sqlx::Result<Option<User>> {
    sqlx::query_as::<_, User>(
        "UPDATE users SET role = $1 WHERE id = $2
         RETURNING id, email, password_hash, role, display_name, created_at, email_verified",
    )
    .bind(role)
    .bind(user_id)
    .fetch_optional(pool)
    .await
}

pub async fn admin_delete_user(pool: &PgPool, user_id: i32) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;

    // Remove related rows in dependency order before deleting the user.
    // user_case_settings cascades from user_cases, so no explicit delete needed.
    sqlx::query("DELETE FROM notifications WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM user_cases WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM verification_tokens WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;

    let result = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(result.rows_affected() > 0)
}

pub async fn update_user_profile(
    pool: &PgPool,
    user_id: i32,
    display_name: Option<&str>,       // SET directly — None clears the field
    new_email: Option<&str>,
    new_password_hash: Option<&str>,
) -> sqlx::Result<Option<User>> {
    // Changing the email un-verifies the account (the new address must prove
    // ownership before it can be used to sign in) and any credential change
    // bumps token_version to revoke all outstanding sessions.
    sqlx::query_as::<_, User>(
        "UPDATE users
         SET display_name   = $2,
             email          = COALESCE($3, email),
             password_hash  = COALESCE($4, password_hash),
             email_verified = CASE
                 WHEN $3 IS NOT NULL AND $3 IS DISTINCT FROM email THEN FALSE
                 ELSE email_verified
             END,
             token_version  = token_version + CASE
                 WHEN ($3 IS NOT NULL AND $3 IS DISTINCT FROM email) OR $4 IS NOT NULL THEN 1
                 ELSE 0
             END
         WHERE id = $1
         RETURNING id, email, password_hash, role, display_name, created_at, email_verified",
    )
    .bind(user_id)
    .bind(display_name)
    .bind(new_email)
    .bind(new_password_hash)
    .fetch_optional(pool)
    .await
}

pub async fn bootstrap_admin(pool: &PgPool, email: &str) -> sqlx::Result<()> {
    sqlx::query(
        // Only a verified owner of ADMIN_EMAIL is promoted — otherwise anyone
        // who points an unverified account at that address would become
        // super_admin on the next restart.
        "UPDATE users SET role = 'super_admin'
          WHERE email = $1 AND role != 'super_admin' AND email_verified = TRUE",
    )
    .bind(email)
    .execute(pool)
    .await?;
    Ok(())
}

// ── Admin: Config ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct SystemConfigRow {
    pub key: String,
    pub value: String,
    pub updated_at: chrono::NaiveDateTime,
}

pub async fn admin_list_config(pool: &PgPool) -> sqlx::Result<Vec<SystemConfigRow>> {
    sqlx::query_as::<_, SystemConfigRow>(
        "SELECT key, value, updated_at FROM system_config ORDER BY key",
    )
    .fetch_all(pool)
    .await
}

// ── Admin: Judgments ───────────────────────────────────────────────────────

pub async fn admin_list_judgments(
    pool: &PgPool,
    page: i64,
    limit: i64,
    search: Option<&str>,
    court: Option<&str>,
    date_from: Option<chrono::NaiveDate>,
    date_to: Option<chrono::NaiveDate>,
    oldest_first: bool,
) -> sqlx::Result<(Vec<Judgment>, i64)> {
    let offset = (page - 1).max(0) * limit;
    let pattern = search
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{s}%"));

    // Sort direction is a bool, never user text, so the format! is safe.
    let direction = if oldest_first { "ASC" } else { "DESC" };
    let filter = "($3::TEXT IS NULL
             OR case_number ILIKE $3
             OR title      ILIKE $3
             OR judge_name ILIKE $3)
          AND ($4::TEXT IS NULL OR court = $4)
          AND ($5::DATE IS NULL OR date >= $5)
          AND ($6::DATE IS NULL OR date <= $6)";

    let sql = format!(
        "SELECT {J} FROM judgments
         WHERE {filter}
         ORDER BY date {direction} NULLS LAST, created_at {direction}
         LIMIT $1 OFFSET $2"
    );
    let rows = sqlx::query_as::<_, Judgment>(&sql)
        .bind(limit)
        .bind(offset)
        .bind(&pattern)
        .bind(court)
        .bind(date_from)
        .bind(date_to)
        .fetch_all(pool)
        .await?;

    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM judgments
         WHERE ($1::TEXT IS NULL
                OR case_number ILIKE $1
                OR title      ILIKE $1
                OR judge_name ILIKE $1)
           AND ($2::TEXT IS NULL OR court = $2)
           AND ($3::DATE IS NULL OR date >= $3)
           AND ($4::DATE IS NULL OR date <= $4)",
    )
    .bind(&pattern)
    .bind(court)
    .bind(date_from)
    .bind(date_to)
    .fetch_one(pool)
    .await?;

    Ok((rows, total))
}

pub async fn admin_update_judgment(
    pool: &PgPool,
    id: i32,
    title: Option<&str>,
    judge_name: Option<&str>,
    court: Option<&str>,
    date: Option<chrono::NaiveDate>,
    summary_text: Option<&str>,
) -> sqlx::Result<Option<Judgment>> {
    let sql = format!(
        "UPDATE judgments
         SET title        = COALESCE($2, title),
             judge_name   = COALESCE($3, judge_name),
             court        = COALESCE($4, court),
             date         = COALESCE($5, date),
             summary_text = COALESCE($6, summary_text),
             updated_at   = NOW()
         WHERE id = $1
         RETURNING {J}"
    );
    sqlx::query_as::<_, Judgment>(&sql)
        .bind(id)
        .bind(title)
        .bind(judge_name)
        .bind(court)
        .bind(date)
        .bind(summary_text)
        .fetch_optional(pool)
        .await
}

pub async fn admin_delete_judgment(pool: &PgPool, id: i32) -> sqlx::Result<bool> {
    let result = sqlx::query("DELETE FROM judgments WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

// ── Admin: Sittings ────────────────────────────────────────────────────────

pub async fn admin_list_sittings(
    pool: &PgPool,
    page: i64,
    limit: i64,
    search: Option<&str>,
    division: Option<&str>,
    date_from: Option<chrono::NaiveDate>,
    date_to: Option<chrono::NaiveDate>,
    oldest_first: bool,
) -> sqlx::Result<(Vec<CourtSitting>, i64)> {
    let offset = (page - 1).max(0) * limit;
    let pattern = search
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{s}%"));

    // Sort direction is a bool, never user text, so the format! is safe.
    let direction = if oldest_first { "ASC" } else { "DESC" };
    let sql = format!(
        "SELECT {S} FROM court_sittings
         WHERE ($3::TEXT IS NULL
                OR case_number ILIKE $3
                OR title      ILIKE $3
                OR judge_name ILIKE $3
                OR lawyers    ILIKE $3)
           AND ($4::TEXT IS NULL OR court_division = $4)
           AND ($5::DATE IS NULL OR event_date >= $5)
           AND ($6::DATE IS NULL OR event_date <= $6)
         ORDER BY event_date {direction} NULLS LAST, created_at {direction}
         LIMIT $1 OFFSET $2"
    );
    let rows = sqlx::query_as::<_, CourtSitting>(&sql)
        .bind(limit)
        .bind(offset)
        .bind(&pattern)
        .bind(division)
        .bind(date_from)
        .bind(date_to)
        .fetch_all(pool)
        .await?;

    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM court_sittings
         WHERE ($1::TEXT IS NULL
                OR case_number ILIKE $1
                OR title      ILIKE $1
                OR judge_name ILIKE $1
                OR lawyers    ILIKE $1)
           AND ($2::TEXT IS NULL OR court_division = $2)
           AND ($3::DATE IS NULL OR event_date >= $3)
           AND ($4::DATE IS NULL OR event_date <= $4)",
    )
    .bind(&pattern)
    .bind(division)
    .bind(date_from)
    .bind(date_to)
    .fetch_one(pool)
    .await?;

    Ok((rows, total))
}

pub async fn admin_update_sitting(
    pool: &PgPool,
    id: i32,
    title: Option<&str>,
    judge_name: Option<&str>,
    event_date: Option<chrono::NaiveDate>,
    event_time: Option<chrono::NaiveTime>,
) -> sqlx::Result<Option<CourtSitting>> {
    let sql = format!(
        "UPDATE court_sittings
         SET title      = COALESCE($2, title),
             judge_name = COALESCE($3, judge_name),
             event_date = COALESCE($4, event_date),
             event_time = COALESCE($5, event_time)
         WHERE id = $1
         RETURNING {S}"
    );
    sqlx::query_as::<_, CourtSitting>(&sql)
        .bind(id)
        .bind(title)
        .bind(judge_name)
        .bind(event_date)
        .bind(event_time)
        .fetch_optional(pool)
        .await
}

pub async fn admin_delete_sitting(pool: &PgPool, id: i32) -> sqlx::Result<bool> {
    let result = sqlx::query("DELETE FROM court_sittings WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

// ── Admin: Activity log ────────────────────────────────────────────────────

pub use super::models::ActivityLogRow;

pub async fn admin_recent_activity(pool: &PgPool, limit: i64) -> sqlx::Result<Vec<ActivityLogRow>> {
    sqlx::query_as::<_, ActivityLogRow>(
        "SELECT n.id, u.email, n.case_id, n.type AS notification_type, n.sent_at
         FROM notifications n
         JOIN users u ON u.id = n.user_id
         ORDER BY n.sent_at DESC
         LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

// ── Admin: Create Judgment ─────────────────────────────────────────────────

pub async fn admin_create_judgment(
    pool: &PgPool,
    case_number: &str,
    title: Option<&str>,
    judge_name: Option<&str>,
    court: Option<&str>,
    date: Option<chrono::NaiveDate>,
    pdf_url: Option<&str>,
    summary_text: Option<&str>,
) -> sqlx::Result<Judgment> {
    let sql = format!(
        "INSERT INTO judgments (case_number, title, judge_name, court, date, pdf_url, summary_text)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         RETURNING {J}"
    );
    sqlx::query_as::<_, Judgment>(&sql)
        .bind(case_number)
        .bind(title)
        .bind(judge_name)
        .bind(court)
        .bind(date)
        .bind(pdf_url)
        .bind(summary_text)
        .fetch_one(pool)
        .await
}

// ── Admin: Create Sitting ──────────────────────────────────────────────────

pub async fn admin_create_sitting(
    pool: &PgPool,
    case_number: Option<&str>,
    title: Option<&str>,
    judge_name: Option<&str>,
    court_division: Option<&str>,
    event_type: Option<&str>,
    event_date: Option<chrono::NaiveDate>,
    event_time: Option<chrono::NaiveTime>,
    lawyers: Option<&str>,
    pdf_source_url: Option<&str>,
) -> sqlx::Result<CourtSitting> {
    let sql = format!(
        "INSERT INTO court_sittings
           (case_number, title, judge_name, court_division, event_type, event_date, event_time, lawyers, pdf_source_url)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         RETURNING {S}"
    );
    sqlx::query_as::<_, CourtSitting>(&sql)
        .bind(case_number)
        .bind(title)
        .bind(judge_name)
        .bind(court_division)
        .bind(event_type)
        .bind(event_date)
        .bind(event_time)
        .bind(lawyers)
        .bind(pdf_source_url)
        .fetch_one(pool)
        .await
}

// ── Admin: Announce ────────────────────────────────────────────────────────

pub async fn admin_announce(
    pool: &PgPool,
    title: &str,
    message: &str,
) -> sqlx::Result<i64> {
    let result = sqlx::query(
        "INSERT INTO notifications (user_id, case_id, type, title, message, sent_at)
         SELECT id, NULL, 'announcement', $1, $2, NOW() FROM users",
    )
    .bind(title)
    .bind(message)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() as i64)
}

// ── Judgments ──────────────────────────────────────────────────────────────

pub async fn list_judgments(
    pool: &PgPool,
    query: Option<&str>,
    page: i64,
    limit: i64,
    court: Option<&str>,
    judge: Option<&str>,
    tag: Option<&str>,           // comma-separated tags; OR logic
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
    case_number: Option<&str>,
) -> sqlx::Result<(Vec<Judgment>, i64)> {
    use sqlx::QueryBuilder;

    let offset = (page - 1).max(0) * limit;
    let tags: Vec<String> = tag
        .map(|t| t.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    let has_fts = query.map_or(false, |q| !q.trim().is_empty());
    // Court constraint is bypassed when a judge or tag filter is active.
    // When active but no specific court is chosen, all courts are returned
    // and the ORDER BY applies court priority instead.
    let use_court = judge.is_none() && tags.is_empty();

    // ── COUNT ──────────────────────────────────────────────────────────────
    let mut cq: QueryBuilder<sqlx::Postgres> =
        QueryBuilder::new("SELECT COUNT(*) FROM judgments WHERE 1=1");
    if has_fts {
        cq.push(" AND search_vector @@ websearch_to_tsquery('english', ");
        cq.push_bind(query.unwrap().trim());
        cq.push(")");
    }
    if use_court {
        if let Some(c) = court {
            cq.push(" AND court = ");
            cq.push_bind(c);
        }
    }
    if let Some(j) = judge {
        cq.push(" AND judge_name IS NOT NULL AND ");
        cq.push_bind(j);
        cq.push(" = ANY(ARRAY(SELECT TRIM(p) FROM unnest(string_to_array(judge_name, ',')) p))");
    }
    if !tags.is_empty() {
        cq.push(" AND tags && ");
        cq.push_bind(tags.clone());
    }
    if let Some(df) = date_from {
        cq.push(" AND date >= ");
        cq.push_bind(df);
    }
    if let Some(dt) = date_to {
        cq.push(" AND date <= ");
        cq.push_bind(dt);
    }
    if let Some(cn) = case_number.filter(|s| !s.is_empty()) {
        cq.push(" AND case_number ILIKE ");
        cq.push_bind(format!("%{cn}%"));
    }
    let total: i64 = cq.build_query_scalar().fetch_one(pool).await?;

    // ── DATA ───────────────────────────────────────────────────────────────
    let mut dq: QueryBuilder<sqlx::Postgres> = if has_fts {
        let q = query.unwrap().trim();
        let mut qb = QueryBuilder::new(format!(
            "SELECT {J}, ts_headline('english', \
             COALESCE(title,'') || ' ' || COALESCE(summary_text,''), \
             websearch_to_tsquery('english', "
        ));
        qb.push_bind(q);
        qb.push("), 'StartSel=[[, StopSel=]], MaxWords=15, MinWords=5') AS snippet \
              FROM judgments WHERE 1=1");
        qb
    } else {
        QueryBuilder::new(format!("SELECT {J} FROM judgments WHERE 1=1"))
    };

    if has_fts {
        dq.push(" AND search_vector @@ websearch_to_tsquery('english', ");
        dq.push_bind(query.unwrap().trim());
        dq.push(")");
    }
    if use_court {
        if let Some(c) = court {
            dq.push(" AND court = ");
            dq.push_bind(c);
        }
    }
    if let Some(j) = judge {
        dq.push(" AND judge_name IS NOT NULL AND ");
        dq.push_bind(j);
        dq.push(" = ANY(ARRAY(SELECT TRIM(p) FROM unnest(string_to_array(judge_name, ',')) p))");
    }
    if !tags.is_empty() {
        dq.push(" AND tags && ");
        dq.push_bind(tags);
    }
    if let Some(df) = date_from {
        dq.push(" AND date >= ");
        dq.push_bind(df);
    }
    if let Some(dt) = date_to {
        dq.push(" AND date <= ");
        dq.push_bind(dt);
    }
    if let Some(cn) = case_number.filter(|s| !s.is_empty()) {
        dq.push(" AND case_number ILIKE ");
        dq.push_bind(format!("%{cn}%"));
    }

    if has_fts {
        dq.push(" ORDER BY ts_rank(search_vector, websearch_to_tsquery('english', ");
        dq.push_bind(query.unwrap().trim());
        dq.push(")) DESC, date DESC NULLS LAST");
    } else {
        dq.push(" ORDER BY date DESC NULLS LAST, created_at DESC");
    }
    dq.push(" LIMIT ");
    dq.push_bind(limit);
    dq.push(" OFFSET ");
    dq.push_bind(offset);

    let rows = dq.build_query_as::<Judgment>().fetch_all(pool).await?;
    Ok((rows, total))
}

pub async fn get_judgment_by_id(pool: &PgPool, id: i32) -> sqlx::Result<Option<Judgment>> {
    let sql = format!("SELECT {J} FROM judgments WHERE id = $1");
    sqlx::query_as::<_, Judgment>(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await
}

#[allow(dead_code)]
pub async fn get_judgment_by_case_number(
    pool: &PgPool,
    case_number: &str,
) -> sqlx::Result<Option<Judgment>> {
    let sql = format!("SELECT {J} FROM judgments WHERE case_number = $1");
    sqlx::query_as::<_, Judgment>(&sql)
        .bind(case_number)
        .fetch_optional(pool)
        .await
}

pub async fn upsert_judgment(
    pool: &PgPool,
    case_number: &str,
    title: Option<&str>,
    judge_name: Option<&str>,
    court: Option<&str>,
    date: Option<NaiveDate>,
    pdf_url: Option<&str>,
    local_pdf_path: Option<&str>,
    summary_text: Option<&str>,
    source_url: Option<&str>,
    tags: Vec<String>,
) -> sqlx::Result<Judgment> {
    let sql = format!(
        "INSERT INTO judgments
           (case_number, title, judge_name, court, date, pdf_url, local_pdf_path, summary_text, source_url, tags, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, NOW())
         ON CONFLICT (case_number) DO UPDATE SET
           title          = COALESCE(EXCLUDED.title, judgments.title),
           judge_name     = COALESCE(EXCLUDED.judge_name, judgments.judge_name),
           court          = COALESCE(EXCLUDED.court, judgments.court),
           date           = COALESCE(EXCLUDED.date, judgments.date),
           pdf_url        = COALESCE(EXCLUDED.pdf_url, judgments.pdf_url),
           local_pdf_path = COALESCE(EXCLUDED.local_pdf_path, judgments.local_pdf_path),
           summary_text   = COALESCE(EXCLUDED.summary_text, judgments.summary_text),
           source_url     = COALESCE(EXCLUDED.source_url, judgments.source_url),
           tags           = CASE WHEN array_length(EXCLUDED.tags, 1) > 0 THEN EXCLUDED.tags ELSE judgments.tags END,
           updated_at     = NOW()
         RETURNING {J}"
    );
    sqlx::query_as::<_, Judgment>(&sql)
        .bind(case_number)
        .bind(title)
        .bind(judge_name)
        .bind(court)
        .bind(date)
        .bind(pdf_url)
        .bind(local_pdf_path)
        .bind(summary_text)
        .bind(source_url)
        .bind(tags)
        .fetch_one(pool)
        .await
}

pub async fn set_local_pdf_path(
    pool: &PgPool,
    judgment_id: i32,
    path: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE judgments SET local_pdf_path = $1, updated_at = NOW() WHERE id = $2",
    )
    .bind(path)
    .bind(judgment_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Persist a freshly-verified PDF URL and its source detail-page URL so that
/// subsequent calls to the original-pdf endpoint return instantly from the DB.
pub async fn cache_judgment_pdf_url(
    pool: &PgPool,
    id: i32,
    pdf_url: &str,
    source_url: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE judgments
         SET pdf_url = $1, source_url = $2, updated_at = NOW()
         WHERE id = $3",
    )
    .bind(pdf_url)
    .bind(source_url)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn judgments_needing_pdf(pool: &PgPool) -> sqlx::Result<Vec<Judgment>> {
    let sql = format!(
        "SELECT {J} FROM judgments WHERE pdf_url IS NOT NULL AND local_pdf_path IS NULL"
    );
    sqlx::query_as::<_, Judgment>(&sql).fetch_all(pool).await
}

/// Clear `local_pdf_path` only, keeping `pdf_url` intact — for when the file
/// is confirmed missing from disk (e.g. Render's filesystem is ephemeral and
/// wipes downloaded PDFs on every redeploy/restart, while the DB row still
/// points at the old path). This makes `judgments_needing_pdf` pick the row
/// back up for a fresh download on the next run, instead of leaving it
/// permanently stuck — `local_pdf_path IS NULL` is exactly what that query
/// gates on.
pub async fn clear_local_pdf_path(pool: &PgPool, id: i32) -> sqlx::Result<()> {
    sqlx::query("UPDATE judgments SET local_pdf_path = NULL, updated_at = NOW() WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Clear pdf_url and local_pdf_path when the downloaded content doesn't match the case.
pub async fn nullify_judgment_pdf(pool: &PgPool, id: i32) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE judgments SET pdf_url = NULL, local_pdf_path = NULL, updated_at = NOW() WHERE id = $1",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// All judgments that have both a pdf_url and a local copy on disk.
/// Used by the one-time mismatch cleanup.
pub async fn judgments_with_local_pdf(pool: &PgPool) -> sqlx::Result<Vec<Judgment>> {
    let sql = format!(
        "SELECT {J} FROM judgments WHERE local_pdf_path IS NOT NULL AND pdf_url IS NOT NULL"
    );
    sqlx::query_as::<_, Judgment>(&sql).fetch_all(pool).await
}

/// Set `judge_name` only when it is currently NULL — safe to call repeatedly.
pub async fn set_judgment_judge_name(
    pool: &PgPool,
    judgment_id: i32,
    judge_name: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE judgments SET judge_name = $1, updated_at = NOW()
         WHERE id = $2 AND judge_name IS NULL",
    )
    .bind(judge_name)
    .bind(judgment_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// CoA judgments that have a local PDF but no judge name yet.
pub async fn coa_judgments_needing_judge_name(pool: &PgPool) -> sqlx::Result<Vec<Judgment>> {
    let sql = format!(
        "SELECT {J} FROM judgments
         WHERE court = 'Court of Appeal'
           AND judge_name IS NULL
           AND local_pdf_path IS NOT NULL"
    );
    sqlx::query_as::<_, Judgment>(&sql).fetch_all(pool).await
}

// ── Judges ─────────────────────────────────────────────────────────────────

pub async fn list_judges(pool: &PgPool, court: Option<&str>) -> sqlx::Result<Vec<JudgeWithCount>> {
    // judgments.judge_name can be a comma-separated list ("Smith JA, Jones JA").
    // The CTE expands every judgment's judge_name into one row per individual name
    // using unnest(string_to_array(...)).  We then do a plain equality LEFT JOIN so
    // sqlx never sees a correlated ARRAY(SELECT ...) subquery in a JOIN condition
    // (which causes sqlx to return zero rows even though psql returns correct data).
    if let Some(c) = court {
        sqlx::query_as::<_, JudgeWithCount>(
            "WITH expanded AS (
                 SELECT jm.id AS judgment_id,
                        TRIM(jn.name) AS single_name
                 FROM   judgments jm
                 CROSS JOIN LATERAL
                        unnest(string_to_array(jm.judge_name, ',')) AS jn(name)
                 WHERE  jm.judge_name IS NOT NULL
                   AND  TRIM(jm.judge_name) <> ''
             )
             SELECT j.id, j.name, j.court,
                    COUNT(DISTINCT e.judgment_id) AS total_cases
             FROM   judges j
             LEFT JOIN expanded e ON e.single_name = TRIM(j.name)
             WHERE  j.court = $1
             GROUP BY j.id, j.name, j.court
             ORDER BY j.name",
        )
        .bind(c)
        .fetch_all(pool)
        .await
    } else {
        sqlx::query_as::<_, JudgeWithCount>(
            "WITH expanded AS (
                 SELECT jm.id AS judgment_id,
                        TRIM(jn.name) AS single_name
                 FROM   judgments jm
                 CROSS JOIN LATERAL
                        unnest(string_to_array(jm.judge_name, ',')) AS jn(name)
                 WHERE  jm.judge_name IS NOT NULL
                   AND  TRIM(jm.judge_name) <> ''
             )
             SELECT j.id, j.name, j.court,
                    COUNT(DISTINCT e.judgment_id) AS total_cases
             FROM   judges j
             LEFT JOIN expanded e ON e.single_name = TRIM(j.name)
             GROUP BY j.id, j.name, j.court
             ORDER BY j.name",
        )
        .fetch_all(pool)
        .await
    }
}

pub async fn get_judge_by_id(pool: &PgPool, id: i32) -> sqlx::Result<Option<Judge>> {
    sqlx::query_as::<_, Judge>("SELECT * FROM judges WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn get_judgments_by_judge(
    pool: &PgPool,
    judge_name: &str,
) -> sqlx::Result<Vec<Judgment>> {
    // Match judgments where the judge appears anywhere in the comma-separated judge_name field.
    let sql = format!(
        "SELECT {J} FROM judgments
         WHERE judge_name IS NOT NULL
           AND $1 = ANY(
                 ARRAY(SELECT TRIM(p)
                       FROM unnest(string_to_array(judge_name, ',')) p)
               )
         ORDER BY date DESC NULLS LAST"
    );
    sqlx::query_as::<_, Judgment>(&sql)
        .bind(judge_name)
        .fetch_all(pool)
        .await
}

pub async fn autocomplete_judges(pool: &PgPool, q: &str) -> sqlx::Result<Vec<String>> {
    let pattern = format!("%{}%", q.trim());
    sqlx::query_scalar(
        "SELECT name FROM judges WHERE name ILIKE $1 ORDER BY name LIMIT 10",
    )
    .bind(pattern)
    .fetch_all(pool)
    .await
}

pub async fn upsert_judge(pool: &PgPool, name: &str, court: Option<&str>) -> sqlx::Result<Judge> {
    sqlx::query_as::<_, Judge>(
        "INSERT INTO judges (name, court, updated_at)
         VALUES ($1, $2, NOW())
         ON CONFLICT (name) DO UPDATE SET
           -- Keep the existing court if one is already set; only fill in a NULL.
           -- This prevents a less-specific scraper from overwriting a known assignment.
           court      = COALESCE(judges.court, EXCLUDED.court),
           updated_at = NOW()
         RETURNING *",
    )
    .bind(name)
    .bind(court)
    .fetch_one(pool)
    .await
}

/// Remove obviously non-judge entries that scrapers may introduce.
///
/// Safe to call repeatedly — matches only entries that cannot be real judge names:
///   • names with embedded newlines (multi-row scrape artefact)
///   • names with commas (multi-judge bench stored as single row)
///   • names longer than 60 characters (no real judge name is this long)
///   • names containing legal-document phrases that are never part of a name
pub async fn cleanup_judges_table(pool: &PgPool) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "DELETE FROM judges WHERE
             name ~ E'\\n'
             OR name LIKE '%,%'
             OR name = 'Supreme Court'
             OR length(name) > 60
             OR name ~* '\\m(mode\\s+of|last\\s+updated|court\\s+judges|formal\\s+mode|\
                            puisne|date\\s+of\\s+appointment|in\\s+writing|\
                            your\\s+honou?r|dear\\s+chief|my\\s+lord)\\M'",
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

pub async fn seed_judges_from_judgments(pool: &PgPool) -> sqlx::Result<u64> {
    // ── Diagnostic: count distinct judge names per court in judgments ────────
    let sc_src: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT TRIM(judge_name)) FROM judgments
         WHERE court = 'Supreme Court' AND judge_name IS NOT NULL AND TRIM(judge_name) <> ''",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(0);

    let coa_src: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT TRIM(judge_name)) FROM judgments
         WHERE court = 'Court of Appeal' AND judge_name IS NOT NULL AND TRIM(judge_name) <> ''",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(0);

    let parish_src: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT TRIM(judge_name)) FROM judgments
         WHERE court = 'Parish Court' AND judge_name IS NOT NULL AND TRIM(judge_name) <> ''",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(0);

    tracing::info!(
        "Seed diagnostic — distinct judge_name values in judgments: \
         SC={sc_src}, CoA={coa_src}, Parish={parish_src}"
    );

    // ── Pre-insert cleanup: remove corrupted rows from previous bad runs ────
    cleanup_judges_table(pool).await.ok();

    // ── Single-pass upsert ───────────────────────────────────────────────────
    // DISTINCT ON (TRIM(clean_name)) + ORDER BY TRIM(clean_name), date DESC
    // deduplicates leading/trailing-whitespace variants before conflicting on
    // the unique name index.  DO UPDATE overwrites any previous wrong-court
    // assignment (fixes judges bulk-inserted as SC on an earlier run).
    let result = sqlx::query(
        "INSERT INTO judges (name, court, updated_at)
         SELECT DISTINCT ON (TRIM(clean_name))
             TRIM(clean_name) AS name,
             court,
             NOW()            AS updated_at
         FROM (
             SELECT
                 court,
                 date,
                 unnest(
                     string_to_array(
                         regexp_replace(COALESCE(judge_name, ''), ' and ', ',', 'ig'),
                         ','
                     )
                 ) AS clean_name
             FROM judgments
             WHERE judge_name IS NOT NULL AND TRIM(judge_name) <> ''
         ) expanded
         WHERE TRIM(clean_name) <> ''
         ORDER BY TRIM(clean_name), date DESC NULLS LAST
         ON CONFLICT (name) DO UPDATE SET
             court      = EXCLUDED.court,
             updated_at = NOW()",
    )
    .execute(pool)
    .await?;

    let rows = result.rows_affected();
    tracing::info!("Seed: {rows} judge row(s) upserted (inserts + court corrections)");

    // ── Post-insert confirmation ─────────────────────────────────────────────
    let sc_now: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM judges WHERE court = 'Supreme Court'",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(0);

    let coa_now: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM judges WHERE court = 'Court of Appeal'",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(0);

    let parish_now: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM judges WHERE court = 'Parish Court'",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(0);

    tracing::info!(
        "Seed result — judges table: SC={sc_now}, CoA={coa_now}, Parish={parish_now}"
    );

    // Merge spelling variants of the same judge ("Frank Williams" /
    // "F Williams JA" / "F Williams JA (AG)").  Must run after every seed:
    // the insert above re-creates variant rows from judgment spellings.
    match dedupe_judges_table(pool).await {
        Ok(0) => {}
        Ok(n) => tracing::info!("Seed: merged {n} duplicate judge row(s)"),
        Err(e) => tracing::warn!("Seed: judge dedupe failed: {e}"),
    }

    Ok(rows)
}

/// One planned merge: every judge in `losers` is the same person as `keeper`.
#[derive(Debug)]
pub struct JudgeMerge {
    pub keeper: usize,
    pub losers: Vec<usize>,
}

/// Group judge rows that are spelling variants of the same person.
///
/// A pair merges only when [`judge_names_match`] accepts it AND neither row is
/// *ambiguous*.  A row is ambiguous when its matches are not all the same
/// person (e.g. a bare "Williams J" matches both "F Williams JA" and
/// "P Williams JA", which do not match each other) — such rows are left
/// untouched rather than risk chaining two real judges into one.
///
/// Keeper choice per group: most judgments under that exact spelling, then a
/// row with a court assigned, then the shortest name, then the oldest id.
/// Judgment counts use exact-name matching, so keeping the highest-count
/// spelling preserves the caseload numbers shown in the app.
pub fn plan_judge_merges(rows: &[JudgeWithCount]) -> Vec<JudgeMerge> {
    let n = rows.len();
    let tokens: Vec<(Vec<char>, Vec<String>)> =
        rows.iter().map(|r| judge_name_tokens(&r.name)).collect();

    let pair_matches = |a: usize, b: usize| -> bool {
        judge_tokens_match(&tokens[a], &tokens[b])
    };

    // Candidate lists.
    let mut matches: Vec<Vec<usize>> = vec![Vec::new(); n];
    for a in 0..n {
        for b in (a + 1)..n {
            if pair_matches(a, b) {
                matches[a].push(b);
                matches[b].push(a);
            }
        }
    }

    // Ambiguity: a row whose candidates are not all pairwise-matching.
    let ambiguous: Vec<bool> = (0..n)
        .map(|i| {
            let c = &matches[i];
            c.iter().enumerate().any(|(x, &a)| {
                c[x + 1..].iter().any(|&b| !pair_matches(a, b))
            })
        })
        .collect();

    // Union-find over unambiguous matching pairs.
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut Vec<usize>, mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    for a in 0..n {
        if ambiguous[a] {
            continue;
        }
        for &b in &matches[a] {
            if ambiguous[b] {
                continue;
            }
            let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
            if ra != rb {
                parent[ra] = rb;
            }
        }
    }

    let mut groups: std::collections::HashMap<usize, Vec<usize>> =
        std::collections::HashMap::new();
    for i in 0..n {
        let root = find(&mut parent, i);
        groups.entry(root).or_default().push(i);
    }

    let mut plans: Vec<JudgeMerge> = groups
        .into_values()
        .filter(|g| g.len() > 1)
        .map(|mut g| {
            g.sort_by(|&a, &b| {
                rows[b]
                    .total_cases
                    .cmp(&rows[a].total_cases)
                    .then_with(|| rows[b].court.is_some().cmp(&rows[a].court.is_some()))
                    .then_with(|| rows[a].name.len().cmp(&rows[b].name.len()))
                    .then_with(|| rows[a].id.cmp(&rows[b].id))
            });
            JudgeMerge {
                keeper: g[0],
                losers: g[1..].to_vec(),
            }
        })
        .collect();
    plans.sort_by_key(|p| rows[p.keeper].id);
    plans
}

/// Merge duplicate judge rows in place; returns how many rows were deleted.
pub async fn dedupe_judges_table(pool: &PgPool) -> sqlx::Result<u64> {
    let rows = list_judges(pool, None).await?;
    let plans = plan_judge_merges(&rows);
    let mut deleted = 0u64;

    for plan in &plans {
        let keeper = &rows[plan.keeper];
        let loser_ids: Vec<i32> = plan.losers.iter().map(|&i| rows[i].id).collect();
        let loser_names: Vec<&str> =
            plan.losers.iter().map(|&i| rows[i].name.as_str()).collect();

        // Inherit a court assignment from a variant if the keeper lacks one.
        if keeper.court.is_none() {
            if let Some(court) = plan.losers.iter().find_map(|&i| rows[i].court.clone()) {
                sqlx::query(
                    "UPDATE judges SET court = $1, updated_at = NOW()
                     WHERE id = $2 AND court IS NULL",
                )
                .bind(&court)
                .bind(keeper.id)
                .execute(pool)
                .await?;
            }
        }

        let res = sqlx::query("DELETE FROM judges WHERE id = ANY($1)")
            .bind(&loser_ids)
            .execute(pool)
            .await?;
        deleted += res.rows_affected();
        tracing::info!(
            "[JudgeDedupe] merged {loser_names:?} into '{}' (id {})",
            keeper.name,
            keeper.id
        );
    }

    Ok(deleted)
}

pub async fn list_judge_connections(pool: &PgPool) -> sqlx::Result<Vec<JudgeConnection>> {
    // Only real co-sittings: judges who appeared together on the same case.
    // (An earlier version padded this with every same-court pair, which turned
    // the constellation into a hairball once connections rendered by default.)
    sqlx::query_as::<_, JudgeConnection>(
        "WITH jc AS (
             -- Expand each judgment's judge_name into individual judge IDs.
             -- Handles 'A and B', 'A, B', and 'A, B and C' formats.
             SELECT
                 jm.case_number,
                 j.id AS judge_id
             FROM judgments jm
             CROSS JOIN LATERAL unnest(
                 string_to_array(
                     regexp_replace(COALESCE(jm.judge_name, ''), ' and ', ',', 'ig'),
                     ','
                 )
             ) AS raw_name
             JOIN judges j ON j.name = TRIM(raw_name)
             WHERE jm.judge_name IS NOT NULL
               AND TRIM(jm.judge_name) <> ''
         )
         SELECT
             LEAST(a.judge_id, b.judge_id)         AS judge_a_id,
             GREATEST(a.judge_id, b.judge_id)      AS judge_b_id,
             COUNT(DISTINCT a.case_number)::bigint AS count
         FROM jc a
         JOIN jc b ON a.case_number = b.case_number AND a.judge_id < b.judge_id
         GROUP BY 1, 2
         ORDER BY 1, 2",
    )
    .fetch_all(pool)
    .await
}

// ── Judge ↔ sitting name matching ──────────────────────────────────────────
//
// Judgment-derived judge names look like "P Williams JA" or "Simone
// Wolfe-Reece", while court lists write "Hon. Justice THE HON MISS JUSTICE
// P WILLIAMS JA" or "Hon. Justice S. Wong-Small".  Exact equality matches
// almost nothing, so names are reduced to (initials, surname tokens) and
// compared structurally.

/// Words that are titles/honorifics anywhere in a judge name.
const JUDGE_STOPWORDS: &[&str] = &[
    "hon", "honourable", "the", "justice", "justices", "judge", "master",
    "mr", "mrs", "miss", "ms", "madam", "sir", "dame", "chief", "his", "her",
    "lordship", "ladyship",
];

/// Trailing rank suffixes (JA = Appeal, P = President, CJ = Chief Justice…).
const JUDGE_SUFFIXES: &[&str] = &["ja", "j", "p", "cj", "ag", "actg", "acting", "snr", "jnr"];

/// Reduce a judge name to (single-letter initials, multi-letter name tokens).
fn judge_name_tokens(name: &str) -> (Vec<char>, Vec<String>) {
    // Drop parenthetical segments ("(Ag.)"), lowercase, hyphens → spaces,
    // strip punctuation.
    let mut cleaned = String::with_capacity(name.len());
    let mut depth = 0u32;
    for ch in name.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth > 0 => {}
            '-' | '/' => cleaned.push(' '),
            c if c.is_alphabetic() => cleaned.push(c.to_ascii_lowercase()),
            _ => cleaned.push(' '),
        }
    }

    // Known court-website misspellings, normalised before comparison.
    const SPELLING_ALIASES: &[(&str, &str)] = &[("shelley", "shelly")];

    let mut toks: Vec<String> = cleaned
        .split_whitespace()
        .filter(|t| !JUDGE_STOPWORDS.contains(t))
        .map(|t| {
            SPELLING_ALIASES
                .iter()
                .find(|(from, _)| *from == t)
                .map(|(_, to)| to.to_string())
                .unwrap_or_else(|| t.to_string())
        })
        .collect();

    // Trailing single-word rank suffixes are titles, not part of the name.
    while toks
        .last()
        .is_some_and(|t| JUDGE_SUFFIXES.contains(&t.as_str()))
    {
        toks.pop();
    }

    let initials = toks
        .iter()
        .filter(|t| t.len() == 1)
        .filter_map(|t| t.chars().next())
        .collect();
    let sig = toks.into_iter().filter(|t| t.len() > 1).collect();
    (initials, sig)
}

/// True when two judge-name spellings plausibly refer to the same person:
/// the shorter surname sequence must be a suffix of the longer one, and any
/// initials must be compatible ("P Williams" ≠ "F Williams", but
/// "S. Wolfe Reece" = "Simone Wolfe-Reece").
fn judge_names_match(a: &str, b: &str) -> bool {
    judge_tokens_match(&judge_name_tokens(a), &judge_name_tokens(b))
}

/// Token-level form of [`judge_names_match`] for callers that compare many
/// names and precompute [`judge_name_tokens`] once per name.
fn judge_tokens_match(
    (ia, sa): &(Vec<char>, Vec<String>),
    (ib, sb): &(Vec<char>, Vec<String>),
) -> bool {
    if sa.is_empty() || sb.is_empty() {
        return false;
    }
    let (short, long, i_short, i_long) = if sa.len() <= sb.len() {
        (sa, sb, ia, ib)
    } else {
        (sb, sa, ib, ia)
    };
    if !long.ends_with(short.as_slice()) {
        return false;
    }
    let extra = &long[..long.len() - short.len()];
    if let Some(&init) = i_short.first() {
        if let Some(first_extra) = extra.first() {
            // "S." must agree with the spelled-out first name ("Simone").
            if !first_extra.starts_with(init) {
                return false;
            }
        } else if let Some(&other) = i_long.first() {
            // Same surnames on both sides — initials must not conflict.
            if init != other {
                return false;
            }
        }
    }
    true
}

/// True when any comma/"and"-separated segment of a sitting's judge_name
/// field matches the given judge.
fn sitting_field_matches_judge(field: &str, judge_name: &str) -> bool {
    field
        .to_lowercase()
        .replace(" and ", ",")
        .split(',')
        .any(|seg| judge_names_match(seg, judge_name))
}

/// All sittings (past and upcoming) attributable to a judge, newest first.
pub async fn get_sittings_by_judge(
    pool: &PgPool,
    judge_name: &str,
    show_parish: bool,
) -> sqlx::Result<Vec<CourtSitting>> {
    let (_, sig) = judge_name_tokens(judge_name);
    let Some(surname) = sig.last() else {
        return Ok(vec![]);
    };

    // Cheap SQL prefilter on the primary surname, exact matching in Rust.
    let shown = parish_sittings_clause(show_parish, "court_division");
    let candidates = sqlx::query_as::<_, CourtSitting>(&format!(
        "SELECT * FROM court_sittings
         WHERE judge_name IS NOT NULL AND judge_name ILIKE $1
           AND {shown}
         ORDER BY event_date DESC NULLS LAST, event_time ASC
         LIMIT 500"
    ))
    .bind(format!("%{surname}%"))
    .fetch_all(pool)
    .await?;

    Ok(candidates
        .into_iter()
        .filter(|s| {
            s.judge_name
                .as_deref()
                .is_some_and(|n| sitting_field_matches_judge(n, judge_name))
        })
        .collect())
}

/// Judges who co-appeared on cases with the given judge, most frequent first.
pub async fn get_co_judges(pool: &PgPool, judge_id: i32) -> sqlx::Result<Vec<CoJudge>> {
    sqlx::query_as::<_, CoJudge>(
        "WITH jc AS (
             SELECT
                 jm.case_number,
                 j.id AS judge_id
             FROM judgments jm
             CROSS JOIN LATERAL unnest(
                 string_to_array(
                     regexp_replace(COALESCE(jm.judge_name, ''), ' and ', ',', 'ig'),
                     ','
                 )
             ) AS raw_name
             JOIN judges j ON j.name = TRIM(raw_name)
             WHERE jm.judge_name IS NOT NULL
               AND TRIM(jm.judge_name) <> ''
         )
         SELECT j.id, j.name, j.court,
                COUNT(DISTINCT a.case_number)::bigint AS shared_cases
         FROM jc a
         JOIN jc b ON a.case_number = b.case_number AND b.judge_id <> a.judge_id
         JOIN judges j ON j.id = b.judge_id
         WHERE a.judge_id = $1
         GROUP BY j.id, j.name, j.court
         ORDER BY shared_cases DESC, j.name
         LIMIT 8",
    )
    .bind(judge_id)
    .fetch_all(pool)
    .await
}

// ── User Cases ─────────────────────────────────────────────────────────────

pub async fn get_user_cases(
    pool: &PgPool,
    user_id: i32,
    show_parish: bool,
) -> sqlx::Result<Vec<UserCase>> {
    sqlx::query_as::<_, UserCase>(
        "SELECT uc.id, uc.user_id, uc.case_id, uc.case_type, uc.case_number,
                uc.last_event_date, uc.last_event_time, uc.created_at, uc.last_status,
                ucs.notify_immediately, ucs.notify_day_before, ucs.notify_morning_of
         FROM user_cases uc
         LEFT JOIN user_case_settings ucs ON ucs.user_case_id = uc.id
         WHERE uc.user_id = $1
           AND ($2 OR uc.case_type <> 'parish_court')
         ORDER BY uc.created_at DESC",
    )
    .bind(user_id)
    .bind(show_parish)
    .fetch_all(pool)
    .await
}

/// Insert a tracking entry by case ID.  Returns the new row, or `RowNotFound`
/// when the conflict index fires (already tracked — treat as success).
///
/// When `case_type = 'parish_court'`, seeds `last_status` from the case's
/// current status so the next `check_notifications` pass diffs against the
/// real starting point instead of firing a false "changed" notification.
pub async fn add_user_case(
    pool: &PgPool,
    user_id: i32,
    case_id: i32,
    case_type: &str,
) -> sqlx::Result<UserCase> {
    sqlx::query_as::<_, UserCase>(
        // Snapshot the case number at tracking time: judgment/sitting ids are
        // not stable across re-scrapes, so resolving it lazily through the id
        // orphans the docket row if the source row is ever re-created.
        "INSERT INTO user_cases (user_id, case_id, case_type, last_status, case_number)
         VALUES ($1, $2, $3, (
             SELECT status FROM parish_court_cases WHERE id = $2 AND $3 = 'parish_court'
         ), (
             CASE $3
                 WHEN 'judgment' THEN (SELECT case_number FROM judgments WHERE id = $2)
                 WHEN 'sitting'  THEN (SELECT case_number FROM court_sittings WHERE id = $2)
             END
         ))
         ON CONFLICT DO NOTHING
         RETURNING id, user_id, case_id, case_type, case_number,
                   last_event_date, last_event_time, created_at, last_status,
                   NULL::boolean AS notify_immediately,
                   NULL::boolean AS notify_day_before,
                   NULL::boolean AS notify_morning_of",
    )
    .bind(user_id)
    .bind(case_id)
    .bind(case_type)
    .fetch_one(pool)
    .await
}

/// Insert a tracking entry by case number (no known case_id yet).
pub async fn add_user_case_by_number(
    pool: &PgPool,
    user_id: i32,
    case_number: &str,
    case_type: &str,
) -> sqlx::Result<UserCase> {
    sqlx::query_as::<_, UserCase>(
        "INSERT INTO user_cases (user_id, case_number, case_type)
         VALUES ($1, $2, $3)
         ON CONFLICT DO NOTHING
         RETURNING id, user_id, case_id, case_type, case_number,
                   last_event_date, last_event_time, created_at,
                   NULL::boolean AS notify_immediately,
                   NULL::boolean AS notify_day_before,
                   NULL::boolean AS notify_morning_of",
    )
    .bind(user_id)
    .bind(case_number)
    .bind(case_type)
    .fetch_one(pool)
    .await
}

/// Returns `true` if the case_number exists in either `court_sittings` or
/// `judgments`.  Used to reject free-text tracking requests for unknown cases.
pub async fn case_number_exists(pool: &PgPool, case_number: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM court_sittings WHERE case_number = $1
               UNION
               SELECT 1 FROM judgments       WHERE case_number = $1
           )"#,
    )
    .bind(case_number)
    .fetch_one(pool)
    .await
}

/// Returns `true` if the user already has a `user_cases` row for this
/// case_number (tracked by case_number directly).
pub async fn user_tracks_case_number(
    pool: &PgPool,
    user_id: i32,
    case_number: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM user_cases WHERE user_id = $1 AND case_number = $2)",
    )
    .bind(user_id)
    .bind(case_number)
    .fetch_one(pool)
    .await
}

/// Delete by the tracked-case's ID (used by the tracking context for ID-based entries).
pub async fn remove_user_case(
    pool: &PgPool,
    user_id: i32,
    case_id: i32,
    case_type: &str,
) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "DELETE FROM user_cases WHERE user_id = $1 AND case_id = $2 AND case_type = $3",
    )
    .bind(user_id)
    .bind(case_id)
    .bind(case_type)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

/// Delete by the user_cases row ID (safe for both ID-based and case_number-based entries).
pub async fn remove_user_case_by_row(
    pool: &PgPool,
    user_id: i32,
    row_id: i32,
) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "DELETE FROM user_cases WHERE id = $1 AND user_id = $2",
    )
    .bind(row_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

// ── User Case Settings ──────────────────────────────────────────────────────

pub async fn upsert_user_case_settings(
    pool: &PgPool,
    user_case_id: i32,
    notify_immediately: bool,
    notify_day_before: bool,
    notify_morning_of: bool,
) -> sqlx::Result<UserCaseSettings> {
    sqlx::query_as::<_, UserCaseSettings>(
        "INSERT INTO user_case_settings
           (user_case_id, notify_immediately, notify_day_before, notify_morning_of, updated_at)
         VALUES ($1, $2, $3, $4, NOW())
         ON CONFLICT (user_case_id) DO UPDATE SET
           notify_immediately = EXCLUDED.notify_immediately,
           notify_day_before  = EXCLUDED.notify_day_before,
           notify_morning_of  = EXCLUDED.notify_morning_of,
           updated_at         = NOW()
         RETURNING id, user_case_id, notify_immediately, notify_day_before, notify_morning_of",
    )
    .bind(user_case_id)
    .bind(notify_immediately)
    .bind(notify_day_before)
    .bind(notify_morning_of)
    .fetch_one(pool)
    .await
}

#[derive(sqlx::FromRow)]
struct NotifyDefaultsRow {
    notify_immediately: bool,
    notify_day_before: bool,
    notify_morning_of: bool,
}

/// Notification toggles for a tracked case, defaulted to `true` when no
/// `user_case_settings` row exists yet (matches the dashboard's default).
pub async fn get_case_notify_settings(
    pool: &PgPool,
    user_case_id: i32,
) -> sqlx::Result<(bool, bool, bool)> {
    let row = sqlx::query_as::<_, NotifyDefaultsRow>(
        "SELECT COALESCE(ucs.notify_immediately, TRUE) AS notify_immediately,
                COALESCE(ucs.notify_day_before, TRUE)  AS notify_day_before,
                COALESCE(ucs.notify_morning_of, TRUE)  AS notify_morning_of
         FROM user_cases uc
         LEFT JOIN user_case_settings ucs ON ucs.user_case_id = uc.id
         WHERE uc.id = $1",
    )
    .bind(user_case_id)
    .fetch_one(pool)
    .await?;
    Ok((row.notify_immediately, row.notify_day_before, row.notify_morning_of))
}

// ── Notifications ──────────────────────────────────────────────────────────

pub async fn get_notifications(
    pool: &PgPool,
    user_id: i32,
    show_parish: bool,
) -> sqlx::Result<Vec<Notification>> {
    let shown = parish_notification_clause(show_parish, "n");
    sqlx::query_as::<_, Notification>(&format!(
        r#"SELECT n.id, n.user_id, n.case_id, n."type", n.sent_at, n.read_at,
                  n.archived_at, n.title, n.message, n.link, n.severity,
                  COALESCE(cs.case_number, j.case_number) AS case_number
           FROM notifications n
           LEFT JOIN court_sittings cs
                  ON cs.id = n.case_id
                 AND n.type IN ('sitting_changed','case_listed','sitting_reminder_1d','sitting_reminder_morning')
           LEFT JOIN judgments j
                  ON j.id = n.case_id
                 AND n.type IN ('new_judgment','case_available')
           WHERE n.user_id = $1
             AND n.archived_at IS NULL
             AND {shown}
           ORDER BY n.sent_at DESC
           LIMIT 100"#
    ))
    .bind(user_id)
    .fetch_all(pool)
    .await
}

pub async fn archive_notification(
    pool: &PgPool,
    notification_id: i32,
    user_id: i32,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "UPDATE notifications SET archived_at = NOW()
         WHERE id = $1 AND user_id = $2 AND archived_at IS NULL",
    )
    .bind(notification_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn create_welcome_notification(pool: &PgPool, user_id: i32) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO notifications (user_id, case_id, type, title, message, severity)
           SELECT $1, NULL, 'welcome',
                  'Welcome to CourtWatch JA!',
                  'You now have access to Jamaica''s most comprehensive court tracker. Let us show you around.',
                  'info'
           WHERE NOT EXISTS (
               SELECT 1 FROM notifications WHERE user_id = $1 AND type = 'welcome'
           )"#,
    )
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn get_unread_notification_count(
    pool: &PgPool,
    user_id: i32,
    show_parish: bool,
) -> sqlx::Result<i64> {
    let shown = parish_notification_clause(show_parish, "n");
    sqlx::query_scalar(&format!(
        "SELECT COUNT(*) FROM notifications n
         WHERE n.user_id = $1 AND n.read_at IS NULL AND n.archived_at IS NULL AND {shown}"
    ))
    .bind(user_id)
    .fetch_one(pool)
    .await
}

pub async fn mark_notifications_read(pool: &PgPool, user_id: i32) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "UPDATE notifications SET read_at = NOW() WHERE user_id = $1 AND read_at IS NULL",
    )
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

pub async fn mark_notification_read(
    pool: &PgPool,
    notification_id: i32,
    user_id: i32,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "UPDATE notifications SET read_at = NOW()
         WHERE id = $1 AND user_id = $2 AND read_at IS NULL",
    )
    .bind(notification_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

// ── Court Sittings ─────────────────────────────────────────────────────────

/// Returns a SQL fragment (no parameter bindings) that filters court_sittings
/// by court based on the court_division column.
///
/// Safe to interpolate directly — input is always one of three known internal
/// strings, never raw user input.
fn sitting_court_filter(court: &str) -> &'static str {
    match court {
        "Court of Appeal" => "court_division ILIKE '%Appeal%'",
        "Parish Court" => "court_division ILIKE '%Parish%'",
        _ => "(court_division NOT ILIKE '%Appeal%' AND court_division NOT ILIKE '%Parish%')",
    }
}

/// SQL condition that drops Parish Court rows from `court_sittings` unless
/// `show_parish` is set.  `col` is the (optionally aliased) division column.
///
/// Older scraper versions stored some Parish Court hearings in this table, so
/// hiding `parish_court_cases` alone would not hide everything.
fn parish_sittings_clause(show_parish: bool, col: &str) -> String {
    if show_parish {
        "TRUE".to_string()
    } else {
        format!("COALESCE({col}, '') NOT ILIKE '%Parish%'")
    }
}

/// SQL condition that drops "parish_status_changed" notifications, whose text
/// names the accused, unless listings are on and this one is not hidden.
/// `n` is the alias of the notifications table.
fn parish_notification_clause(show_parish: bool, n: &str) -> String {
    if show_parish {
        format!(
            "({n}.type IS DISTINCT FROM 'parish_status_changed'
              OR EXISTS (SELECT 1 FROM {VISIBLE_PARISH_CASES}
                         WHERE visible_parish_cases.id = {n}.case_id))"
        )
    } else {
        format!("{n}.type IS DISTINCT FROM 'parish_status_changed'")
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn list_court_sittings(
    pool: &PgPool,
    show_parish: bool,
    query: Option<&str>,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
    court: Option<&str>,
    judge: Option<&str>,
    case_number: Option<&str>,
    page: i64,
    limit: i64,
) -> sqlx::Result<(Vec<CourtSitting>, i64)> {
    use sqlx::QueryBuilder;

    let offset = (page - 1).max(0) * limit;
    let shown = parish_sittings_clause(show_parish, "court_division");
    let has_fts = query.map_or(false, |q| !q.trim().is_empty());

    // ── COUNT ──────────────────────────────────────────────────────────────
    let mut cq: QueryBuilder<sqlx::Postgres> =
        QueryBuilder::new(format!("SELECT COUNT(*) FROM court_sittings WHERE {shown}"));
    if has_fts {
        cq.push(" AND search_vector @@ websearch_to_tsquery('english', ");
        cq.push_bind(query.unwrap().trim());
        cq.push(")");
    }
    if let Some(c) = court {
        cq.push(format!(" AND {}", sitting_court_filter(c)));
    }
    if let Some(j) = judge {
        cq.push(" AND judge_name IS NOT NULL AND ");
        cq.push_bind(j);
        cq.push(" = ANY(ARRAY(SELECT TRIM(p) FROM unnest(string_to_array(judge_name, ',')) p))");
    }
    if let Some(df) = date_from {
        cq.push(" AND event_date >= ");
        cq.push_bind(df);
    }
    if let Some(dt) = date_to {
        cq.push(" AND event_date <= ");
        cq.push_bind(dt);
    }
    if let Some(cn) = case_number.filter(|s| !s.is_empty()) {
        cq.push(" AND case_number ILIKE ");
        cq.push_bind(format!("%{cn}%"));
    }
    let total: i64 = cq.build_query_scalar().fetch_one(pool).await?;

    // ── DATA ───────────────────────────────────────────────────────────────
    let mut dq: QueryBuilder<sqlx::Postgres> = if has_fts {
        let q = query.unwrap().trim();
        let mut qb = QueryBuilder::new(format!(
            "SELECT {S}, ts_headline('english', \
             COALESCE(title,'') || ' ' || COALESCE(case_number,'') || ' ' || COALESCE(judge_name,''), \
             websearch_to_tsquery('english', "
        ));
        qb.push_bind(q);
        qb.push(format!(
            "), 'StartSel=[[, StopSel=]], MaxWords=15, MinWords=5') AS snippet \
              FROM court_sittings WHERE {shown}"
        ));
        qb
    } else {
        QueryBuilder::new(format!("SELECT {S} FROM court_sittings WHERE {shown}"))
    };

    if has_fts {
        dq.push(" AND search_vector @@ websearch_to_tsquery('english', ");
        dq.push_bind(query.unwrap().trim());
        dq.push(")");
    }
    if let Some(c) = court {
        dq.push(format!(" AND {}", sitting_court_filter(c)));
    }
    if let Some(j) = judge {
        dq.push(" AND judge_name IS NOT NULL AND ");
        dq.push_bind(j);
        dq.push(" = ANY(ARRAY(SELECT TRIM(p) FROM unnest(string_to_array(judge_name, ',')) p))");
    }
    if let Some(df) = date_from {
        dq.push(" AND event_date >= ");
        dq.push_bind(df);
    }
    if let Some(dt) = date_to {
        dq.push(" AND event_date <= ");
        dq.push_bind(dt);
    }
    if let Some(cn) = case_number.filter(|s| !s.is_empty()) {
        dq.push(" AND case_number ILIKE ");
        dq.push_bind(format!("%{cn}%"));
    }

    if has_fts {
        dq.push(" ORDER BY ts_rank(search_vector, websearch_to_tsquery('english', ");
        dq.push_bind(query.unwrap().trim());
        dq.push(")) DESC, event_date ASC NULLS LAST");
    } else if court.is_none() {
        dq.push(
            " ORDER BY CASE \
               WHEN court_division ILIKE '%Appeal%'  THEN 2 \
               WHEN court_division ILIKE '%Parish%'  THEN 3 \
               ELSE 1 \
             END, event_date ASC, event_time NULLS LAST",
        );
    } else {
        dq.push(" ORDER BY event_date ASC, event_time NULLS LAST");
    }
    dq.push(" LIMIT ");
    dq.push_bind(limit);
    dq.push(" OFFSET ");
    dq.push_bind(offset);

    let rows = dq.build_query_as::<CourtSitting>().fetch_all(pool).await?;
    Ok((rows, total))
}


pub async fn get_today_sittings(
    pool: &PgPool,
    show_parish: bool,
) -> sqlx::Result<Vec<CourtSitting>> {
    let shown = parish_sittings_clause(show_parish, "court_division");
    let sql = format!(
        "SELECT {S} FROM court_sittings
         WHERE event_date = (NOW() AT TIME ZONE 'America/Jamaica')::date
           AND {shown}
         ORDER BY event_time NULLS LAST"
    );
    sqlx::query_as::<_, CourtSitting>(&sql).fetch_all(pool).await
}

/// Upsert a sitting **without ever deleting**.  If a sitting with the same
/// identity (case_number + event_date + event_type) already exists, it is
/// *corrected in place*; otherwise a new row is inserted.
///
/// Returns `Some(row)` only on a genuine new insert (so callers can count /
/// notify on new sittings); returns `None` when an existing sitting was
/// corrected in place or nothing changed.
///
/// Correction rules are deliberately non-destructive — a re-scrape can only
/// *improve* a stored sitting, never lose data:
///   * `court_division` — a later, unconfirmed parse (no division header seen,
///     so it defaults to 'Civil') can **never** overwrite a division that was
///     previously confirmed from an explicit header.  Otherwise the newest
///     parse wins.
///   * `division_confirmed` — sticky: once TRUE it stays TRUE.
///   * text fields (title/judge/lawyers/time/source) — only *fill in* values
///     that are currently NULL; existing non-null data is preserved.
///
/// This replaces the old delete-then-reinsert eviction path: sittings are
/// corrected in place, so an in-flight re-scrape can never make a hearing
/// disappear (the failure mode that dropped upcoming cases before).
pub async fn upsert_court_sitting(
    pool: &PgPool,
    case_number: Option<&str>,
    title: Option<&str>,
    judge_name: Option<&str>,
    court_division: Option<&str>,
    event_type: Option<&str>,
    event_date: Option<NaiveDate>,
    event_time: Option<NaiveTime>,
    lawyers: Option<&str>,
    pdf_source_url: Option<&str>,
    division_confirmed: bool,
) -> sqlx::Result<Option<CourtSitting>> {
    // 1. Try to correct an existing sitting in place (identity match).
    //    Same $1..$10 parameter order as the INSERT below.
    let update_sql = format!(
        "UPDATE court_sittings SET
             court_division = CASE
                 WHEN NOT $10::bool AND division_confirmed THEN court_division
                 ELSE COALESCE($4, court_division)
             END,
             division_confirmed = division_confirmed OR $10,
             title          = COALESCE(title, $2),
             judge_name     = COALESCE(judge_name, $3),
             lawyers        = COALESCE(lawyers, $8),
             event_time     = COALESCE(event_time, $7),
             pdf_source_url = COALESCE(pdf_source_url, $9)
         WHERE case_number = $1
           AND event_date  = $6
           AND event_type IS NOT DISTINCT FROM $5
         RETURNING {S}"
    );
    let updated = sqlx::query_as::<_, CourtSitting>(&update_sql)
        .bind(case_number)
        .bind(title)
        .bind(judge_name)
        .bind(court_division)
        .bind(event_type)
        .bind(event_date)
        .bind(event_time)
        .bind(lawyers)
        .bind(pdf_source_url)
        .bind(division_confirmed)
        .fetch_optional(pool)
        .await?;
    if updated.is_some() {
        // Existing sitting corrected in place — not a new arrival.
        return Ok(None);
    }

    // 2. No existing sitting matched — insert a new one.  ON CONFLICT DO NOTHING
    //    guards the race where a concurrent scrape inserted the same identity.
    let insert_sql = format!(
        "INSERT INTO court_sittings
           (case_number, title, judge_name, court_division, event_type,
            event_date, event_time, lawyers, pdf_source_url, division_confirmed)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
         ON CONFLICT DO NOTHING
         RETURNING {S}"
    );
    sqlx::query_as::<_, CourtSitting>(&insert_sql)
        .bind(case_number)
        .bind(title)
        .bind(judge_name)
        .bind(court_division)
        .bind(event_type)
        .bind(event_date)
        .bind(event_time)
        .bind(lawyers)
        .bind(pdf_source_url)
        .bind(division_confirmed)
        .fetch_optional(pool)
        .await
}

/// Returns `true` if ANY sitting exists for this case on this date, regardless
/// of event_type.  Used by the PDF backfill, where the same list may have been
/// partially ingested by an older parser that assigned different event_type
/// strings — the exact-match `sitting_exists` would let those through as
/// near-duplicates.
pub async fn sitting_exists_any_type(
    pool: &PgPool,
    case_number: &str,
    event_date: NaiveDate,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM court_sittings
             WHERE case_number = $1 AND event_date = $2
         )",
    )
    .bind(case_number)
    .bind(event_date)
    .fetch_one(pool)
    .await
}

/// Every distinct pdf_source_url present in court_sittings.  Used by the
/// backfill to map locally saved PDF files back to their original URLs.
pub async fn distinct_sitting_source_urls(pool: &PgPool) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT DISTINCT pdf_source_url FROM court_sittings WHERE pdf_source_url IS NOT NULL",
    )
    .fetch_all(pool)
    .await
}

/// Returns (pdf_hash, parser_version) recorded for a locally saved PDF, if any.
pub async fn get_pdf_ingest_state(
    pool: &PgPool,
    filename: &str,
) -> sqlx::Result<Option<(String, i32)>> {
    sqlx::query_as(
        "SELECT pdf_hash, parser_version FROM pdf_ingest_state WHERE filename = $1",
    )
    .bind(filename)
    .fetch_optional(pool)
    .await
}

pub async fn upsert_pdf_ingest_state(
    pool: &PgPool,
    filename: &str,
    pdf_hash: &str,
    parser_version: i32,
    entries_inserted: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO pdf_ingest_state (filename, pdf_hash, parser_version, entries_inserted, processed_at)
         VALUES ($1, $2, $3, $4, NOW())
         ON CONFLICT (filename) DO UPDATE SET
           pdf_hash = $2, parser_version = $3, entries_inserted = $4, processed_at = NOW()",
    )
    .bind(filename)
    .bind(pdf_hash)
    .bind(parser_version)
    .bind(entries_inserted)
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns `true` if a sitting with the same natural key already exists.
/// Uses `IS NOT DISTINCT FROM` so NULL event_type / event_time match correctly.
pub async fn sitting_exists(
    pool: &PgPool,
    case_number: &str,
    event_date: NaiveDate,
    event_type: Option<&str>,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM court_sittings
             WHERE case_number = $1
               AND event_date  = $2
               AND event_type  IS NOT DISTINCT FROM $3
         )",
    )
    .bind(case_number)
    .bind(event_date)
    .bind(event_type)
    .fetch_one(pool)
    .await
}

// ── Catch-up helpers ───────────────────────────────────────────────────────

pub async fn most_recent_judgment_date_by_court(
    pool: &PgPool,
    court: &str,
) -> sqlx::Result<Option<NaiveDate>> {
    sqlx::query_scalar("SELECT MAX(date) FROM judgments WHERE court = $1")
        .bind(court)
        .fetch_one(pool)
        .await
}

pub async fn most_recent_sitting_date(pool: &PgPool) -> sqlx::Result<Option<NaiveDate>> {
    sqlx::query_scalar("SELECT MAX(event_date) FROM court_sittings")
        .fetch_one(pool)
        .await
}

pub async fn most_recent_sitting_date_by_court(
    pool: &PgPool,
    court: &str,
) -> sqlx::Result<Option<NaiveDate>> {
    let filter = sitting_court_filter(court);
    let sql = format!("SELECT MAX(event_date) FROM court_sittings WHERE {filter}");
    sqlx::query_scalar(&sql).fetch_one(pool).await
}

pub async fn count_sittings_by_source_url(pool: &PgPool, url: &str) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT COUNT(*) FROM court_sittings WHERE pdf_source_url = $1")
        .bind(url)
        .fetch_one(pool)
        .await
}

/// Total rows in court_sittings for the given logical court, using the same
/// ILIKE filter as the rest of the queries layer.
pub async fn count_sittings_for_court(pool: &PgPool, court: &str) -> sqlx::Result<i64> {
    let filter = sitting_court_filter(court);
    let sql = format!("SELECT COUNT(*) FROM court_sittings WHERE {filter}");
    sqlx::query_scalar(&sql).fetch_one(pool).await
}

/// Exact-match count for a specific court_division value (e.g. "Criminal").
pub async fn count_sittings_by_division(pool: &PgPool, division: &str) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT COUNT(*) FROM court_sittings WHERE court_division = $1")
        .bind(division)
        .fetch_one(pool)
        .await
}

/// Returns true if there is at least one *current-or-future*, *unconfirmed*
/// 'Civil' row for this URL.  Unlike `has_only_civil_sittings_for_url`, this
/// fires even when the URL has a mix of Civil and non-Civil rows (e.g. a
/// backfill migration fixed some entries but left others as 'Civil').
///
/// `division_confirmed = FALSE` restricts this to rows where the parser never
/// saw an explicit division header and fell back to the 'Civil' default — a
/// row from a genuine, header-confirmed "CIVIL DIVISION" cause list must never
/// match here, or every real Civil cause list gets wiped and re-scraped on
/// every cron pass forever (it will always look "all Civil").
///
/// Past-dated rows are ignored: they are retained as docket history and must
/// never trigger (or be destroyed by) an eviction sweep.
pub async fn has_any_civil_sittings_for_url(pool: &PgPool, url: &str) -> sqlx::Result<bool> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM court_sittings \
         WHERE pdf_source_url = $1 AND court_division = 'Civil' AND division_confirmed = FALSE \
           AND (event_date IS NULL OR event_date >= (NOW() AT TIME ZONE 'America/Jamaica')::date)",
    )
    .bind(url)
    .fetch_one(pool)
    .await?;
    Ok(count > 0)
}

/// **Deletion is banned — this is now a no-op.**
///
/// Previously this deleted current-or-future, unconfirmed 'Civil' rows for a
/// URL before re-scraping, so the corrected rows could be re-inserted.  That
/// delete-then-reinsert window is exactly how upcoming hearings could vanish
/// if a re-scrape failed to complete.  `upsert_court_sitting` now corrects
/// sittings **in place**, so no deletion is needed: the forced re-scrape
/// updates the existing rows' division/details directly.  Kept as a no-op so
/// the eviction call sites still compile and continue to *force* a re-scrape.
pub async fn delete_civil_sittings_for_url(_pool: &PgPool, _url: &str) -> sqlx::Result<u64> {
    Ok(0)
}

/// **Deletion is banned — this is now a no-op.**  See
/// [`delete_civil_sittings_for_url`]: sittings are corrected in place by
/// `upsert_court_sitting` rather than deleted and re-inserted.
pub async fn delete_sittings_for_url(_pool: &PgPool, _url: &str) -> sqlx::Result<u64> {
    Ok(0)
}

/// **Deletion is banned — this is now a no-op.**  See
/// [`delete_civil_sittings_for_url`]: sittings are corrected in place by
/// `upsert_court_sitting` rather than deleted and re-inserted.
pub async fn delete_civil_sittings_for_domain(_pool: &PgPool, _domain: &str) -> sqlx::Result<u64> {
    Ok(0)
}

/// Returns true iff there is at least one current-or-future, *unconfirmed*
/// court_sitting for this URL AND every such sitting has court_division =
/// 'Civil' — indicating a PDF parsed before detect_division_header() was
/// implemented. Past-dated rows are excluded so retained history can't
/// re-trigger eviction forever. `division_confirmed = FALSE` ensures a
/// genuine, header-confirmed Civil Division cause list (which will always
/// look "all Civil") never matches.
pub async fn has_only_civil_sittings_for_url(pool: &PgPool, url: &str) -> sqlx::Result<bool> {
    let (total, non_civil): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COUNT(*) FILTER (WHERE court_division <> 'Civil' OR division_confirmed) \
         FROM court_sittings WHERE pdf_source_url = $1 \
           AND (event_date IS NULL OR event_date >= (NOW() AT TIME ZONE 'America/Jamaica')::date)",
    )
    .bind(url)
    .fetch_one(pool)
    .await?;
    Ok(total > 0 && non_civil == 0)
}

/// Returns true iff this URL has at least one court_sitting row and every row
/// is past-dated (none current-or-future, none undated). Catches the case
/// `has_only_civil_sittings_for_url` cannot: a URL whose upcoming-or-undated
/// row count is already zero returns `false` there, so a Civil-division cause
/// list that has gone entirely stale (the court reused the URL for a new week
/// but the scraper never revisited it) is never flagged for re-fetch. This
/// check has no division filter, so it also catches that case directly.
pub async fn has_only_past_sittings_for_url(pool: &PgPool, url: &str) -> sqlx::Result<bool> {
    let (total, upcoming_or_undated): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COUNT(*) FILTER (WHERE event_date IS NULL OR event_date >= (NOW() AT TIME ZONE 'America/Jamaica')::date) \
         FROM court_sittings WHERE pdf_source_url = $1",
    )
    .bind(url)
    .fetch_one(pool)
    .await?;
    Ok(total > 0 && upcoming_or_undated == 0)
}

/// Full-text search across court_sittings; returns ranked results with snippets.
pub async fn search_court_sittings(
    pool: &PgPool,
    q: &str,
    court: Option<&str>,
) -> sqlx::Result<Vec<CourtSitting>> {
    let snippet = "ts_headline('english',
        COALESCE(title,'') || ' ' || COALESCE(case_number,'') || ' ' || COALESCE(judge_name,''),
        websearch_to_tsquery('english', $1),
        'StartSel=[[, StopSel=]], MaxWords=15, MinWords=5'
    ) AS snippet";

    if let Some(c) = court {
        let filter = sitting_court_filter(c);
        let sql = format!(
            "SELECT {S}, {snippet}
             FROM court_sittings
             WHERE search_vector @@ websearch_to_tsquery('english', $1) AND {filter}
             ORDER BY ts_rank(search_vector, websearch_to_tsquery('english', $1)) DESC,
                      event_date DESC NULLS LAST
             LIMIT 100"
        );
        sqlx::query_as::<_, CourtSitting>(&sql)
            .bind(q)
            .fetch_all(pool)
            .await
    } else {
        let sql = format!(
            "SELECT {S}, {snippet}
             FROM court_sittings
             WHERE search_vector @@ websearch_to_tsquery('english', $1)
             ORDER BY ts_rank(search_vector, websearch_to_tsquery('english', $1)) DESC,
                      event_date DESC NULLS LAST
             LIMIT 100"
        );
        sqlx::query_as::<_, CourtSitting>(&sql)
            .bind(q)
            .fetch_all(pool)
            .await
    }
}

// ── Court Stats ────────────────────────────────────────────────────────────

pub async fn get_court_sitting_by_id(
    pool: &PgPool,
    id: i32,
    show_parish: bool,
) -> sqlx::Result<Option<CourtSitting>> {
    let shown = parish_sittings_clause(show_parish, "court_division");
    let sql = format!("SELECT {S} FROM court_sittings WHERE id = $1 AND {shown}");
    sqlx::query_as::<_, CourtSitting>(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn get_court_stats(
    pool: &PgPool,
    court: &str,
    show_parish: bool,
) -> sqlx::Result<CourtStats> {
    let total_judgments: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM judgments WHERE court = $1")
            .bind(court)
            .fetch_one(pool)
            .await?;

    let active_judges: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM judges WHERE court = $1")
            .bind(court)
            .fetch_one(pool)
            .await?;

    let filter = format!(
        "{} AND {}",
        sitting_court_filter(court),
        parish_sittings_clause(show_parish, "court_division")
    );

    let total_sittings_sql = format!("SELECT COUNT(*) FROM court_sittings WHERE {filter}");
    let total_sittings: i64 = sqlx::query_scalar(&total_sittings_sql)
        .fetch_one(pool)
        .await?;

    let week_sql = format!(
        "SELECT COUNT(*) FROM court_sittings
         WHERE event_date >= (NOW() AT TIME ZONE 'America/Jamaica')::date
           AND event_date <= (NOW() AT TIME ZONE 'America/Jamaica')::date + INTERVAL '7 days'
           AND {filter}"
    );
    let sittings_this_week: i64 = sqlx::query_scalar(&week_sql)
        .fetch_one(pool)
        .await?;

    Ok(CourtStats {
        court: court.to_string(),
        total_judgments,
        sittings_this_week,
        total_sittings,
        active_judges,
    })
}

// ── Notification engine ────────────────────────────────────────────────────

/// Called in a background task after every scraper run.
///
/// Judgment notifications: any judgment created in the last 48 h that a user
/// is tracking and hasn't been notified about yet.
///
/// Sitting notifications: any tracked sitting whose event_date or event_time
/// differs from the last known values stored in user_cases.  After notifying,
/// the stored values are updated so the same change isn't re-reported.
///
/// Nothing is generated from Parish Court data unless `show_parish` is set.
pub async fn check_notifications(pool: &PgPool, show_parish: bool) {
    check_notifications_at(pool, show_parish, crate::utils::jamaica::now()).await
}

/// `now` is Jamaica local time; split out so tests can set the clock.
pub(super) async fn check_notifications_at(
    pool: &PgPool,
    show_parish: bool,
    now: chrono::NaiveDateTime,
) {
    let shown = parish_sittings_clause(show_parish, "cs.court_division");

    // ── Judgment notifications ────────────────────────────────────────────
    #[derive(sqlx::FromRow)]
    struct JudgmentPair {
        user_id: i32,
        case_id: i32,
    }

    let judgment_pairs: Vec<JudgmentPair> = match sqlx::query_as(
        "SELECT uc.user_id, uc.case_id
         FROM user_cases uc
         JOIN judgments j ON j.id = uc.case_id
         LEFT JOIN user_case_settings ucs ON ucs.user_case_id = uc.id
         WHERE uc.case_type = 'judgment'
           AND COALESCE(ucs.notify_immediately, TRUE)
           AND NOT EXISTS (
               SELECT 1 FROM notifications n
               WHERE n.user_id = uc.user_id
                 AND n.case_id = uc.case_id
                 AND n.type = 'new_judgment'
           )",
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!("[Notifications] judgment query failed: {e}");
            return;
        }
    };

    for row in &judgment_pairs {
        if let Err(e) = sqlx::query(
            "INSERT INTO notifications (user_id, case_id, type)
             VALUES ($1, $2, 'new_judgment')
             ON CONFLICT DO NOTHING",
        )
        .bind(row.user_id)
        .bind(row.case_id)
        .execute(pool)
        .await
        {
            tracing::warn!(
                "[Notifications] failed to insert new_judgment for user {}: {e}",
                row.user_id
            );
        }
    }

    if !judgment_pairs.is_empty() {
        tracing::info!(
            "[Notifications] {} new_judgment notification(s) inserted",
            judgment_pairs.len()
        );
    }

    // ── Sitting change notifications ──────────────────────────────────────
    #[derive(sqlx::FromRow)]
    struct SittingChange {
        uc_id: i32,
        user_id: i32,
        case_id: i32,
        event_date: Option<NaiveDate>,
        event_time: Option<NaiveTime>,
    }

    let changed: Vec<SittingChange> = match sqlx::query_as(&format!(
        // Guard: skip cases where a sitting_changed was already sent in the last
        // 23 hours.  This prevents re-notification if the last_event_date UPDATE
        // failed mid-run, and handles concurrent check_notifications calls.
        "SELECT uc.id          AS uc_id,
                uc.user_id,
                uc.case_id,
                cs.event_date,
                cs.event_time
         FROM user_cases uc
         JOIN court_sittings cs ON cs.id = uc.case_id
         LEFT JOIN user_case_settings ucs ON ucs.user_case_id = uc.id
         WHERE uc.case_type = 'sitting'
           AND COALESCE(ucs.notify_immediately, TRUE)
           AND {shown}
           AND (uc.last_event_date IS DISTINCT FROM cs.event_date
                OR uc.last_event_time IS DISTINCT FROM cs.event_time)
           AND NOT EXISTS (
               SELECT 1 FROM notifications n
               WHERE n.user_id = uc.user_id
                 AND n.case_id = uc.case_id
                 AND n.type    = 'sitting_changed'
                 AND n.sent_at > NOW() - INTERVAL '23 hours'
           )"
    ))
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!("[Notifications] sitting query failed: {e}");
            return;
        }
    };

    for row in &changed {
        // Insert + state update are atomic: either the user is notified AND the
        // last-known event values advance, or neither happens and the next run
        // retries cleanly.
        let result: sqlx::Result<()> = async {
            let mut tx = pool.begin().await?;
            sqlx::query(
                "INSERT INTO notifications (user_id, case_id, type)
                 VALUES ($1, $2, 'sitting_changed')
                 ON CONFLICT DO NOTHING",
            )
            .bind(row.user_id)
            .bind(row.case_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE user_cases SET last_event_date = $1, last_event_time = $2 WHERE id = $3",
            )
            .bind(row.event_date)
            .bind(row.event_time)
            .bind(row.uc_id)
            .execute(&mut *tx)
            .await?;
            tx.commit().await
        }
        .await;

        if let Err(e) = result {
            tracing::warn!(
                "[Notifications] sitting_changed tx failed for user {}: {e}",
                row.user_id
            );
        }
    }

    if !changed.is_empty() {
        tracing::info!(
            "[Notifications] {} sitting_changed notification(s) inserted",
            changed.len()
        );
    }

    // ── Parish Court status-change notifications ──────────────────────────
    // Unlike judgments/sittings, parish cases have no separate title/court
    // lookup table to join in get_notifications, so title/message are built
    // and stored directly on the notification row.
    #[derive(sqlx::FromRow)]
    struct ParishStatusChange {
        uc_id: i32,
        user_id: i32,
        case_id: i32,
        accused_name: Option<String>,
        parish: String,
        status: Option<String>,
    }

    let parish_changed: Vec<ParishStatusChange> = match sqlx::query_as(&format!(
        "SELECT uc.id AS uc_id,
                uc.user_id,
                uc.case_id,
                visible_parish_cases.accused_name,
                visible_parish_cases.parish,
                visible_parish_cases.status
         FROM user_cases uc
         JOIN {VISIBLE_PARISH_CASES} ON visible_parish_cases.id = uc.case_id
         LEFT JOIN user_case_settings ucs ON ucs.user_case_id = uc.id
         WHERE uc.case_type = 'parish_court'
           AND $1
           AND COALESCE(ucs.notify_immediately, TRUE)
           AND uc.last_status IS DISTINCT FROM visible_parish_cases.status
           AND NOT EXISTS (
               SELECT 1 FROM notifications n
               WHERE n.user_id = uc.user_id
                 AND n.case_id = uc.case_id
                 AND n.type    = 'parish_status_changed'
                 AND n.sent_at > NOW() - INTERVAL '23 hours'
           )"
    ))
    .bind(show_parish)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!("[Notifications] parish status query failed: {e}");
            return;
        }
    };

    for row in &parish_changed {
        let name = row.accused_name.as_deref().unwrap_or("This case");
        let label = crate::db::models::parish_status_label(row.status.as_deref());
        let title = format!("Case status updated — {}", row.parish);
        let message =
            format!("{name}'s case in {} Parish Court is now: {label}.", row.parish);
        let link = format!("/parish-court/{}", row.case_id);

        let result: sqlx::Result<()> = async {
            let mut tx = pool.begin().await?;
            sqlx::query(
                "INSERT INTO notifications (user_id, case_id, type, title, message, link, severity)
                 VALUES ($1, $2, 'parish_status_changed', $3, $4, $5, 'info')",
            )
            .bind(row.user_id)
            .bind(row.case_id)
            .bind(&title)
            .bind(&message)
            .bind(&link)
            .execute(&mut *tx)
            .await?;
            sqlx::query("UPDATE user_cases SET last_status = $1 WHERE id = $2")
                .bind(&row.status)
                .bind(row.uc_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await
        }
        .await;

        if let Err(e) = result {
            tracing::warn!(
                "[Notifications] parish_status_changed tx failed for user {}: {e}",
                row.user_id
            );
        }
    }

    if !parish_changed.is_empty() {
        tracing::info!(
            "[Notifications] {} parish_status_changed notification(s) inserted",
            parish_changed.len()
        );
    }

    // ── Sitting reminders — 1 day before ─────────────────────────────────
    #[derive(sqlx::FromRow)]
    struct ReminderPair {
        user_id: i32,
        case_id: i32,
        event_date: Option<NaiveDate>,
        event_time: Option<NaiveTime>,
    }
    let keep_current = |rows: Vec<ReminderPair>, kind: &str| -> Vec<ReminderPair> {
        rows.into_iter()
            .filter(|r| {
                crate::utils::jamaica::reminder_is_current(kind, r.event_date, r.event_time, now)
            })
            .collect()
    };

    let day_before: Vec<ReminderPair> = match sqlx::query_as(&format!(
        // Dedup by (case_number, event_date) rather than case_id so that a
        // sitting row evicted and reinserted with a new id does not produce a
        // second reminder for the same calendar event.
        "SELECT uc.user_id, uc.case_id, cs.event_date, cs.event_time
         FROM user_cases uc
         JOIN court_sittings cs ON cs.id = uc.case_id
         LEFT JOIN user_case_settings ucs ON ucs.user_case_id = uc.id
         WHERE uc.case_type = 'sitting'
           AND uc.case_id IS NOT NULL
           AND {shown}
           AND COALESCE(ucs.notify_day_before, TRUE)
           AND cs.event_date = $1
           AND NOT EXISTS (
               SELECT 1
               FROM   notifications n
               JOIN   court_sittings cs2 ON cs2.id = n.case_id
               WHERE  n.user_id       = uc.user_id
                 AND  cs2.case_number = cs.case_number
                 AND  cs2.event_date  = cs.event_date
                 AND  n.type          = 'sitting_reminder_1d'
           )"
    ))
    .bind(now.date() + chrono::Duration::days(1))
    .fetch_all(pool)
    .await
    {
        Ok(rows) => keep_current(rows, "sitting_reminder_1d"),
        Err(e) => {
            tracing::warn!("[Notifications] sitting_reminder_1d query failed: {e}");
            return;
        }
    };

    for row in &day_before {
        if let Err(e) = sqlx::query(
            "INSERT INTO notifications (user_id, case_id, type)
             VALUES ($1, $2, 'sitting_reminder_1d')
             ON CONFLICT DO NOTHING",
        )
        .bind(row.user_id)
        .bind(row.case_id)
        .execute(pool)
        .await
        {
            tracing::warn!(
                "[Notifications] failed to insert sitting_reminder_1d for user {}: {e}",
                row.user_id
            );
        }
    }
    if !day_before.is_empty() {
        tracing::info!(
            "[Notifications] {} sitting_reminder_1d notification(s) inserted",
            day_before.len()
        );
    }

    // ── Sitting reminders — morning of ───────────────────────────────────
    let morning_of: Vec<ReminderPair> = match sqlx::query_as(&format!(
        // Same case_number+event_date dedup as sitting_reminder_1d above.
        "SELECT uc.user_id, uc.case_id, cs.event_date, cs.event_time
         FROM user_cases uc
         JOIN court_sittings cs ON cs.id = uc.case_id
         LEFT JOIN user_case_settings ucs ON ucs.user_case_id = uc.id
         WHERE uc.case_type = 'sitting'
           AND uc.case_id IS NOT NULL
           AND {shown}
           AND COALESCE(ucs.notify_morning_of, TRUE)
           AND cs.event_date = $1
           AND NOT EXISTS (
               SELECT 1
               FROM   notifications n
               JOIN   court_sittings cs2 ON cs2.id = n.case_id
               WHERE  n.user_id       = uc.user_id
                 AND  cs2.case_number = cs.case_number
                 AND  cs2.event_date  = cs.event_date
                 AND  n.type          = 'sitting_reminder_morning'
           )"
    ))
    .bind(now.date())
    .fetch_all(pool)
    .await
    {
        Ok(rows) => keep_current(rows, "sitting_reminder_morning"),
        Err(e) => {
            tracing::warn!("[Notifications] sitting_reminder_morning query failed: {e}");
            return;
        }
    };

    for row in &morning_of {
        if let Err(e) = sqlx::query(
            "INSERT INTO notifications (user_id, case_id, type)
             VALUES ($1, $2, 'sitting_reminder_morning')
             ON CONFLICT DO NOTHING",
        )
        .bind(row.user_id)
        .bind(row.case_id)
        .execute(pool)
        .await
        {
            tracing::warn!(
                "[Notifications] failed to insert sitting_reminder_morning for user {}: {e}",
                row.user_id
            );
        }
    }
    if !morning_of.is_empty() {
        tracing::info!(
            "[Notifications] {} sitting_reminder_morning notification(s) inserted",
            morning_of.len()
        );
    }

    // ── Case listed — case_number-only tracked entries now have a sitting ─
    #[derive(sqlx::FromRow)]
    struct CaseListed {
        user_id: i32,
        uc_id: i32,
        sitting_id: i32,
    }

    let listed: Vec<CaseListed> = match sqlx::query_as(&format!(
        // DISTINCT ON ensures exactly ONE notification per (user, case_number)
        // even when a case has multiple sittings — previously the JOIN could
        // return N rows and fire N case_listed notifications for the same case.
        //
        // NOT EXISTS now matches by case_number (not case_id) so a sitting that
        // was evicted and reinserted with a new id doesn't re-trigger the alert.
        "SELECT DISTINCT ON (uc.user_id, uc.case_number)
                uc.user_id,
                uc.id  AS uc_id,
                cs.id  AS sitting_id
         FROM   user_cases uc
         JOIN   court_sittings cs ON cs.case_number = uc.case_number
         LEFT JOIN user_case_settings ucs ON ucs.user_case_id = uc.id
         WHERE  uc.case_id IS NULL
           AND  uc.case_number IS NOT NULL
           AND  {shown}
           AND  COALESCE(ucs.notify_immediately, TRUE)
           AND  NOT EXISTS (
                    SELECT 1
                    FROM   notifications n
                    JOIN   court_sittings cs2 ON cs2.id = n.case_id
                    WHERE  n.user_id       = uc.user_id
                      AND  cs2.case_number = uc.case_number
                      AND  n.type          = 'case_listed'
                )
         ORDER BY uc.user_id, uc.case_number, cs.event_date ASC NULLS LAST"
    ))
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!("[Notifications] case_listed query failed: {e}");
            return;
        }
    };

    for row in &listed {
        // Upgrade the case_number-only entry to a real case_id so it stops
        // matching, and — critically — flip case_type to 'sitting': the id now
        // points into court_sittings, so leaving the default 'judgment' type
        // would (a) make the new_judgment query join it against an unrelated
        // judgment that happens to share the id, and (b) exclude the row from
        // every sitting-reminder query, which filter on case_type = 'sitting'.
        let result: sqlx::Result<()> = async {
            let mut tx = pool.begin().await?;
            sqlx::query(
                "INSERT INTO notifications (user_id, case_id, type)
                 VALUES ($1, $2, 'case_listed')
                 ON CONFLICT DO NOTHING",
            )
            .bind(row.user_id)
            .bind(row.sitting_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE user_cases SET case_id = $1, case_type = 'sitting' WHERE id = $2",
            )
            .bind(row.sitting_id)
            .bind(row.uc_id)
            .execute(&mut *tx)
            .await?;
            tx.commit().await
        }
        .await;

        if let Err(e) = result {
            tracing::warn!(
                "[Notifications] case_listed tx failed for user {}: {e}",
                row.user_id
            );
        }
    }
    if !listed.is_empty() {
        tracing::info!(
            "[Notifications] {} case_listed notification(s) inserted",
            listed.len()
        );
    }

    // ── Case available — pending entries matched to a judgment ────────────
    #[derive(sqlx::FromRow)]
    struct CaseAvailable {
        user_id: i32,
        uc_id: i32,
        judgment_id: i32,
        email: String,
        j_title: Option<String>,
        case_number: Option<String>,
    }

    let available: Vec<CaseAvailable> = match sqlx::query_as(
        "SELECT uc.user_id,
                uc.id          AS uc_id,
                j.id           AS judgment_id,
                u.email,
                j.title        AS j_title,
                uc.case_number
         FROM user_cases uc
         JOIN judgments j ON j.case_number = uc.case_number
         JOIN users u ON u.id = uc.user_id
         LEFT JOIN user_case_settings ucs ON ucs.user_case_id = uc.id
         WHERE uc.case_id IS NULL
           AND uc.case_number IS NOT NULL
           AND COALESCE(ucs.notify_immediately, TRUE)
           AND NOT EXISTS (
               SELECT 1 FROM notifications n
               WHERE n.user_id = uc.user_id
                 AND n.case_id = j.id
                 AND n.type = 'case_available'
           )",
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!("[Notifications] case_available query failed: {e}");
            return;
        }
    };

    for row in &available {
        let notif_title = row
            .j_title
            .as_deref()
            .unwrap_or("Case Available");
        let result: sqlx::Result<()> = async {
            let mut tx = pool.begin().await?;
            sqlx::query(
                "INSERT INTO notifications (user_id, case_id, type, title, message)
                 VALUES ($1, $2, 'case_available', $3, 'Your tracked case has been published as a judgment.')
                 ON CONFLICT DO NOTHING",
            )
            .bind(row.user_id)
            .bind(row.judgment_id)
            .bind(notif_title)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE user_cases SET case_id = $1, case_type = 'judgment' WHERE id = $2",
            )
            .bind(row.judgment_id)
            .bind(row.uc_id)
            .execute(&mut *tx)
            .await?;
            tx.commit().await
        }
        .await;

        if let Err(e) = result {
            tracing::warn!(
                "[Notifications] case_available tx failed for user {}: {e}",
                row.user_id
            );
            continue;
        }

        tracing::info!(
            "[Email stub] case_available → user_id={} email={} case_number={} judgment_id={}",
            row.user_id,
            row.email,
            row.case_number.as_deref().unwrap_or(""),
            row.judgment_id
        );
    }
    if !available.is_empty() {
        tracing::info!(
            "[Notifications] {} case_available notification(s) inserted",
            available.len()
        );
    }
}

// ── OAuth user ────────────────────────────────────────────────────────────

/// Find an existing user by email or create a new one for an OAuth sign-in.
/// OAuth users are assigned an unguessable password hash so they can never
/// log in via the password flow.
/// Returns `(user, is_new)`. `is_new` is `true` only when the account was
/// created by this call — callers use it to gate one-time actions like a
/// welcome email.
pub async fn find_or_create_oauth_user(
    pool: &PgPool,
    email: &str,
    display_name: Option<&str>,
) -> sqlx::Result<(User, bool)> {
    // Fast path: existing user
    if let Some(u) = find_user_by_email(pool, email).await? {
        if u.email_verified {
            return Ok((u, false));
        }
        // The account holds this address but never proved ownership of it:
        // it was created by password signup, or re-pointed here by an email
        // change, possibly by someone other than the address owner. The OAuth
        // provider has just verified the real owner, so hand the account to
        // them: drop the old password, revoke every existing session, and
        // discard pending tokens (which may carry a stranger's new password).
        let mut tx = pool.begin().await?;
        sqlx::query("DELETE FROM verification_tokens WHERE user_id = $1")
            .bind(u.id)
            .execute(&mut *tx)
            .await?;
        let claimed = sqlx::query_as::<_, User>(
            "UPDATE users
                SET email_verified = TRUE,
                    password_hash  = '$oauth$no_password',
                    token_version  = token_version + 1
              WHERE id = $1
              RETURNING id, email, password_hash, role, display_name, created_at, email_verified",
        )
        .bind(u.id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok((claimed, false));
    }

    // Create; ON CONFLICT DO NOTHING guards against a race.
    let maybe = sqlx::query_as::<_, User>(
        "INSERT INTO users (email, password_hash, display_name, email_verified)
         VALUES ($1, '$oauth$no_password', $2, TRUE)
         ON CONFLICT (email) DO NOTHING
         RETURNING id, email, password_hash, role, display_name, created_at, email_verified",
    )
    .bind(email)
    .bind(display_name)
    .fetch_optional(pool)
    .await?;

    if let Some(u) = maybe {
        return Ok((u, true));
    }

    // ON CONFLICT fired — another request beat us; just fetch.
    let u = find_user_by_email(pool, email)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    Ok((u, false))
}

// ── Email verification ─────────────────────────────────────────────────────

pub async fn create_verification_token(
    pool: &PgPool,
    user_id: i32,
    token: &str,
    expires_at: chrono::NaiveDateTime,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO verification_tokens (token, user_id, expires_at) VALUES ($1, $2, $3)",
    )
    .bind(token)
    .bind(user_id)
    .bind(expires_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete_verification_tokens_for_user(pool: &PgPool, user_id: i32) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM verification_tokens WHERE user_id = $1 AND token_type = 'email_verification'",
    )
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Atomically deletes the token if valid and not expired, returning its user_id.
pub async fn consume_verification_token(
    pool: &PgPool,
    token: &str,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(
        "DELETE FROM verification_tokens
         WHERE token = $1 AND token_type = 'email_verification' AND expires_at > NOW()
         RETURNING user_id",
    )
    .bind(token)
    .fetch_optional(pool)
    .await
}

/// Creates a password-change token, replacing any existing one for this user.
pub async fn create_password_change_token(
    pool: &PgPool,
    user_id: i32,
    token: &str,
    pending_hash: &str,
    expires_at: chrono::NaiveDateTime,
) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM verification_tokens WHERE user_id = $1 AND token_type = 'password_change'",
    )
    .bind(user_id)
    .execute(pool)
    .await?;

    sqlx::query(
        "INSERT INTO verification_tokens (token, user_id, expires_at, token_type, pending_password_hash)
         VALUES ($1, $2, $3, 'password_change', $4)",
    )
    .bind(token)
    .bind(user_id)
    .bind(expires_at)
    .bind(pending_hash)
    .execute(pool)
    .await?;
    Ok(())
}

/// Atomically consumes a password-change token, returning (user_id, pending_hash).
pub async fn consume_password_change_token(
    pool: &PgPool,
    token: &str,
) -> sqlx::Result<Option<(i32, String)>> {
    let row: Option<(i32, Option<String>)> = sqlx::query_as(
        "DELETE FROM verification_tokens
         WHERE token = $1 AND token_type = 'password_change' AND expires_at > NOW()
         RETURNING user_id, pending_password_hash",
    )
    .bind(token)
    .fetch_optional(pool)
    .await?;
    Ok(row.and_then(|(uid, hash)| hash.map(|h| (uid, h))))
}

pub async fn update_user_password(
    pool: &PgPool,
    user_id: i32,
    password_hash: &str,
) -> sqlx::Result<()> {
    // token_version bump revokes every outstanding JWT for this user — a
    // password change must sign out any session an attacker may hold.
    sqlx::query(
        "UPDATE users SET password_hash = $1, token_version = token_version + 1 WHERE id = $2",
    )
    .bind(password_hash)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Current token_version for a user — embedded in freshly-issued JWTs.
pub async fn get_token_version(pool: &PgPool, user_id: i32) -> sqlx::Result<i32> {
    sqlx::query_scalar("SELECT token_version FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(pool)
        .await
}

// ── Password reset (unauthenticated) ──────────────────────────────────────

pub async fn create_password_reset_token(
    pool: &PgPool,
    user_id: i32,
    token: &str,
    expires_at: chrono::NaiveDateTime,
) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM verification_tokens WHERE user_id = $1 AND token_type = 'password_reset'",
    )
    .bind(user_id)
    .execute(pool)
    .await?;

    sqlx::query(
        "INSERT INTO verification_tokens (token, user_id, expires_at, token_type)
         VALUES ($1, $2, $3, 'password_reset')",
    )
    .bind(token)
    .bind(user_id)
    .bind(expires_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Atomically consumes a password-reset token, returning the user_id on success.
pub async fn consume_password_reset_token(
    pool: &PgPool,
    token: &str,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(
        "DELETE FROM verification_tokens
         WHERE token = $1 AND token_type = 'password_reset' AND expires_at > NOW()
         RETURNING user_id",
    )
    .bind(token)
    .fetch_optional(pool)
    .await
}

pub async fn mark_email_verified(pool: &PgPool, user_id: i32) -> sqlx::Result<()> {
    sqlx::query("UPDATE users SET email_verified = TRUE WHERE id = $1")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

// ── Docket ─────────────────────────────────────────────────────────────────

/// Returns all cases a user is tracking, enriched with next-sitting metadata
/// and unread notification count.  No new tables — purely derived from
/// user_cases + court_sittings + judgments + notifications.
pub async fn get_docket_list(
    pool: &PgPool,
    user_id: i32,
    show_parish: bool,
) -> sqlx::Result<Vec<DocketListItem>> {
    let shown = parish_sittings_clause(show_parish, "court_division");
    sqlx::query_as::<_, DocketListItem>(&format!(
        r#"SELECT
               uc.id                                                          AS user_case_id,
               COALESCE(uc.case_number, j.case_number, cs_src.case_number)   AS case_number,
               COALESCE(jt.title, st.title)                                   AS title,
               uc.created_at                                                  AS tracked_at,
               ns.event_date                                                  AS next_event_date,
               ns.event_type                                                  AS next_event_type,
               ns.court_division                                              AS next_court_division,
               COALESCE(unread.cnt, 0)::BIGINT                                AS unread_count,
               COALESCE(ucs.notify_immediately, TRUE)                         AS notify_immediately,
               COALESCE(ucs.notify_day_before, TRUE)                          AS notify_day_before,
               COALESCE(ucs.notify_morning_of, TRUE)                          AS notify_morning_of
           FROM user_cases uc
           LEFT JOIN judgments j
                  ON j.id = uc.case_id
                 AND uc.case_type = 'judgment'
                 AND uc.case_number IS NULL
           LEFT JOIN court_sittings cs_src
                  ON cs_src.id = uc.case_id
                 AND uc.case_type = 'sitting'
                 AND uc.case_number IS NULL
           LEFT JOIN user_case_settings ucs ON ucs.user_case_id = uc.id
           LEFT JOIN LATERAL (
               SELECT event_date, event_type, court_division
               FROM court_sittings
               WHERE case_number = COALESCE(uc.case_number, j.case_number, cs_src.case_number)
                 AND event_date >= (NOW() AT TIME ZONE 'America/Jamaica')::date
                 AND {shown}
               ORDER BY event_date ASC
               LIMIT 1
           ) ns ON TRUE
           LEFT JOIN LATERAL (
               SELECT title FROM judgments
               WHERE case_number = COALESCE(uc.case_number, j.case_number, cs_src.case_number)
               ORDER BY date DESC NULLS LAST
               LIMIT 1
           ) jt ON TRUE
           LEFT JOIN LATERAL (
               SELECT title FROM court_sittings
               WHERE case_number = COALESCE(uc.case_number, j.case_number, cs_src.case_number)
                 AND title IS NOT NULL
                 AND {shown}
               ORDER BY event_date DESC NULLS LAST
               LIMIT 1
           ) st ON TRUE
           LEFT JOIN LATERAL (
               SELECT COUNT(*)::BIGINT AS cnt
               FROM notifications n
               LEFT JOIN court_sittings cs2
                      ON cs2.id = n.case_id
                     AND n.type IN ('sitting_changed','case_listed','sitting_reminder_1d','sitting_reminder_morning')
               LEFT JOIN judgments j2
                      ON j2.id = n.case_id
                     AND n.type IN ('new_judgment','case_available')
               WHERE n.user_id = $1
                 AND n.read_at IS NULL
                 AND n.archived_at IS NULL
                 AND COALESCE(cs2.case_number, j2.case_number)
                       = COALESCE(uc.case_number, j.case_number, cs_src.case_number)
           ) unread ON TRUE
           WHERE uc.user_id = $1
             AND COALESCE(uc.case_number, j.case_number, cs_src.case_number) IS NOT NULL
           ORDER BY uc.created_at DESC"#
    ))
    .bind(user_id)
    .fetch_all(pool)
    .await
}

/// Returns the `user_cases.id` for a given user + resolved case_number, or
/// `None` if the user is not tracking that case.  Used as a permission gate.
pub async fn get_user_case_id_for_case(
    pool: &PgPool,
    user_id: i32,
    case_number: &str,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(
        r#"SELECT uc.id
           FROM user_cases uc
           LEFT JOIN judgments j
                  ON j.id = uc.case_id
                 AND uc.case_type = 'judgment'
                 AND uc.case_number IS NULL
           LEFT JOIN court_sittings cs
                  ON cs.id = uc.case_id
                 AND uc.case_type = 'sitting'
                 AND uc.case_number IS NULL
           WHERE uc.user_id = $1
             AND COALESCE(uc.case_number, j.case_number, cs.case_number) = $2
           LIMIT 1"#,
    )
    .bind(user_id)
    .bind(case_number)
    .fetch_optional(pool)
    .await
}

/// Returns all court sittings for a given case_number, chronologically.
pub async fn get_sittings_for_case(
    pool: &PgPool,
    case_number: &str,
    show_parish: bool,
) -> sqlx::Result<Vec<CourtSitting>> {
    let shown = parish_sittings_clause(show_parish, "court_division");
    let sql = format!(
        "SELECT {S} FROM court_sittings WHERE case_number = $1 AND {shown} \
         ORDER BY event_date ASC NULLS LAST, event_time ASC NULLS LAST"
    );
    sqlx::query_as::<_, CourtSitting>(&sql)
        .bind(case_number)
        .fetch_all(pool)
        .await
}

// ── Email notification dispatch ────────────────────────────────────────────

#[derive(sqlx::FromRow)]
pub struct PendingEmailRow {
    pub email: String,
    pub notification_type: String,
    pub title: Option<String>,
    pub message: Option<String>,
    /// Resolved from court_sittings or judgments depending on notification type.
    pub case_number: Option<String>,
    pub event_date: Option<chrono::NaiveDate>,
    pub event_time: Option<chrono::NaiveTime>,
    pub event_type: Option<String>,
    pub court_division: Option<String>,
    /// Set directly on the notification row for types (like
    /// parish_status_changed) that don't join a separate table for a deep link.
    pub link: Option<String>,
    /// users.email_notifications — the user's global email opt-in — combined
    /// with the per-feature scan_alert_channel for 'scan_complete' rows. Rows
    /// for opted-out users are still claimed (so they never pile up) but the
    /// dispatcher skips sending them.
    pub email_enabled: bool,
}

/// Atomically claims notifications that still need an outbound email and
/// returns them with the data needed to render it.  Called after every
/// `check_notifications` run.
///
/// Claiming = setting `emailed_at` under FOR UPDATE SKIP LOCKED, so two
/// dispatchers running concurrently (overlapping cron + manual trigger, or a
/// re-deploy mid-run) can never both pick up the same notification — this is
/// what guarantees a user gets each email exactly once.
///
/// The 48-hour window is a safety valve: if the dispatcher was down for
/// longer than that, stale reminders are quietly retired rather than sent
/// late (a "your case is tomorrow" email two weeks later would be worse than
/// no email).
pub async fn claim_notifications_for_email(
    pool: &PgPool,
    show_parish: bool,
) -> sqlx::Result<Vec<PendingEmailRow>> {
    let shown = parish_notification_clause(show_parish, "pending");
    sqlx::query_as::<_, PendingEmailRow>(&format!(
        r#"WITH claimed AS (
               UPDATE notifications n
               SET    emailed_at = NOW()
               WHERE  n.id IN (
                   SELECT id
                   FROM   notifications pending
                   WHERE  emailed_at IS NULL
                     AND  sent_at > NOW() - INTERVAL '48 hours'
                     AND  {shown}
                     AND  type IN (
                            'case_available',
                            'case_listed',
                            'sitting_changed',
                            'sitting_reminder_1d',
                            'sitting_reminder_morning',
                            'parish_status_changed',
                            'scan_complete'
                          )
                   FOR UPDATE OF pending SKIP LOCKED
               )
               RETURNING n.id, n.user_id, n.case_id, n.type, n.title, n.message, n.link
           )
           SELECT u.email,
                  c.type        AS notification_type,
                  c.title,
                  c.message,
                  COALESCE(cs.case_number, j.case_number) AS case_number,
                  cs.event_date,
                  cs.event_time,
                  cs.event_type,
                  cs.court_division,
                  c.link,
                  (u.email_notifications
                   AND (c.type <> 'scan_complete' OR u.scan_alert_channel = 'both')) AS email_enabled
           FROM   claimed c
           JOIN   users u ON u.id = c.user_id
           LEFT JOIN court_sittings cs
                  ON cs.id = c.case_id
                 AND c.type IN ('case_listed', 'sitting_changed', 'sitting_reminder_1d', 'sitting_reminder_morning')
           LEFT JOIN judgments j
                  ON j.id = c.case_id
                 AND c.type IN ('case_available')"#
    ))
    .fetch_all(pool)
    .await
}

/// Retire any never-emailed notifications that fell outside the 48-hour
/// dispatch window so the unemailed partial index stays small.
pub async fn retire_stale_unemailed_notifications(pool: &PgPool) -> sqlx::Result<u64> {
    sqlx::query(
        "UPDATE notifications SET emailed_at = sent_at
         WHERE emailed_at IS NULL AND sent_at <= NOW() - INTERVAL '48 hours'",
    )
    .execute(pool)
    .await
    .map(|r| r.rows_affected())
}

// ── Global notification preferences ────────────────────────────────────────

pub const SCAN_ALERT_CHANNELS: &[&str] = &["in_app", "both"];
pub const SCAN_ALERT_FREQUENCIES: &[&str] = &["every_scan", "daily", "weekly"];

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct UserNotificationPrefs {
    pub email_notifications: bool,
    pub notify_on_scan: bool,
    /// 'in_app' | 'both'
    pub scan_alert_channel: String,
    /// 'every_scan' | 'daily' | 'weekly'
    pub scan_alert_frequency: String,
}

pub async fn get_user_notification_prefs(
    pool: &PgPool,
    user_id: i32,
) -> sqlx::Result<UserNotificationPrefs> {
    sqlx::query_as::<_, UserNotificationPrefs>(
        "SELECT email_notifications, notify_on_scan, scan_alert_channel, scan_alert_frequency
         FROM users WHERE id = $1",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await
}

/// Every scan-alert field is optional so older clients that only send the
/// email flag keep working without resetting the scan preferences.  Callers
/// validate `channel` / `frequency` against the constants above first.
pub async fn set_user_notification_prefs(
    pool: &PgPool,
    user_id: i32,
    email_notifications: bool,
    notify_on_scan: Option<bool>,
    scan_alert_channel: Option<&str>,
    scan_alert_frequency: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE users
         SET email_notifications  = $1,
             notify_on_scan       = COALESCE($2, notify_on_scan),
             scan_alert_channel   = COALESCE($3, scan_alert_channel),
             scan_alert_frequency = COALESCE($4, scan_alert_frequency)
         WHERE id = $5",
    )
    .bind(email_notifications)
    .bind(notify_on_scan)
    .bind(scan_alert_channel)
    .bind(scan_alert_frequency)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Database clock in the same (session-local, tz-less) form that
/// `notifications.sent_at DEFAULT NOW()` stores, so callers can compare
/// against it without worrying about the server's timezone.
pub async fn db_now(pool: &PgPool) -> sqlx::Result<NaiveDateTime> {
    sqlx::query_scalar("SELECT NOW()::timestamp").fetch_one(pool).await
}

/// Scan-complete digest.  For every user who opted in (users.notify_on_scan)
/// and tracks at least one case, insert one notification summarising the
/// scans since their previous digest: how many tracked cases are being
/// watched and how many case alerts were generated in that window (falling
/// back to `since`, the start of this pass, for a user's first digest).
///
/// users.scan_alert_frequency gates how often a digest may be created:
///   every_scan → at most one per 30 min (overlap guard only)
///   daily      → at most one per 20 h  (first pass of each day, ~6 am)
///   weekly     → at most one per 6½ d  (same weekday / pass each week)
///
/// Emailed only when users.scan_alert_channel = 'both' (and the global email
/// opt-in is on); the claim query computes that per row.
pub async fn create_scan_complete_notifications(
    pool: &PgPool,
    since: NaiveDateTime,
    show_parish: bool,
) -> sqlx::Result<u64> {
    let shown = parish_notification_clause(show_parish, "recent");
    sqlx::query(&format!(
        r#"INSERT INTO notifications (user_id, case_id, type, title, message, link, severity)
           SELECT u.id,
                  NULL,
                  'scan_complete',
                  CASE u.scan_alert_frequency
                       WHEN 'weekly' THEN 'Weekly court scan summary'
                       WHEN 'daily'  THEN 'Daily court scan summary'
                       ELSE               'Court scan complete'
                  END,
                  format(
                      '%s tracked case%s checked, %s update%s since your last scan alert.',
                      c.cnt,
                      CASE WHEN c.cnt = 1 THEN '' ELSE 's' END,
                      COALESCE(n.cnt, 0),
                      CASE WHEN COALESCE(n.cnt, 0) = 1 THEN '' ELSE 's' END
                  ),
                  CASE WHEN COALESCE(n.cnt, 0) > 0 THEN '/notifications' ELSE '/docket' END,
                  'info'
           FROM   users u
           JOIN  (SELECT user_id, COUNT(*) AS cnt
                  FROM   user_cases
                  WHERE  ($2 OR case_type <> 'parish_court')
                  GROUP  BY user_id) c ON c.user_id = u.id
           LEFT JOIN LATERAL (
                  SELECT MAX(sent_at) AS at
                  FROM   notifications
                  WHERE  user_id = u.id AND type = 'scan_complete'
           ) last ON TRUE
           LEFT JOIN LATERAL (
                  SELECT COUNT(*) AS cnt
                  FROM   notifications recent
                  WHERE  user_id = u.id
                    AND  {shown}
                    AND  sent_at >= COALESCE(last.at, $1)
                    AND  type IN ('new_judgment', 'case_available', 'case_listed',
                                  'sitting_changed', 'sitting_reminder_1d',
                                  'sitting_reminder_morning', 'parish_status_changed')
           ) n ON TRUE
           WHERE  u.notify_on_scan
             AND  (
                    last.at IS NULL
                    OR last.at <= NOW() - CASE u.scan_alert_frequency
                                               WHEN 'weekly' THEN INTERVAL '6 days 12 hours'
                                               WHEN 'daily'  THEN INTERVAL '20 hours'
                                               ELSE               INTERVAL '30 minutes'
                                          END
                  )"#
    ))
    .bind(since)
    .bind(show_parish)
    .execute(pool)
    .await
    .map(|r| r.rows_affected())
}

// ── Legal News ─────────────────────────────────────────────────────────────

pub async fn upsert_legal_news(
    pool: &PgPool,
    title: &str,
    description: Option<&str>,
    source: &str,
    url: &str,
    published_at: Option<chrono::NaiveDateTime>,
    category: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO legal_news (title, description, source, url, published_at, category)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (url) DO NOTHING",
    )
    .bind(title)
    .bind(description)
    .bind(source)
    .bind(url)
    .bind(published_at)
    .bind(category)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_legal_news(
    pool: &PgPool,
    category: Option<&str>,
    limit: i64,
) -> sqlx::Result<Vec<LegalNews>> {
    if let Some(cat) = category {
        sqlx::query_as::<_, LegalNews>(
            "SELECT id, title, description, source, url, published_at, category, created_at
             FROM legal_news
             WHERE category = $1
             ORDER BY COALESCE(published_at, created_at) DESC
             LIMIT $2",
        )
        .bind(cat)
        .bind(limit)
        .fetch_all(pool)
        .await
    } else {
        sqlx::query_as::<_, LegalNews>(
            "SELECT id, title, description, source, url, published_at, category, created_at
             FROM legal_news
             ORDER BY COALESCE(published_at, created_at) DESC
             LIMIT $1",
        )
        .bind(limit)
        .fetch_all(pool)
        .await
    }
}

// ── Parish Court Cases ─────────────────────────────────────────────────────

/// Parish Court listings that may be shown: everything except those an admin
/// has hidden.  Use this in place of the bare table for anything a user sees.
const VISIBLE_PARISH_CASES: &str = "(SELECT p.* FROM parish_court_cases p
      WHERE NOT EXISTS (
          SELECT 1 FROM parish_case_suppressions s
          WHERE s.listing_key =
                parish_listing_key(p.parish, p.accused_name, p.offence, p.pdf_source_url)
      )) visible_parish_cases";

const PC: &str = "id, parish, accused_name, offence, status, week_of, pdf_source_url, created_at, COALESCE(case_type, 'criminal') AS case_type";

/// `%keyword%` ILIKE patterns for a category, sourced from the same keyword
/// lists as `utils::offence_category::categorise` — see that module for why
/// this consolidation matters. `None` for an unrecognised category string.
fn parish_category_patterns(category: &str) -> Option<Vec<String>> {
    use crate::utils::offence_category::{all_categorised_keywords, keywords, Category};

    let cat = Category::from_str_loose(category)?;
    let kws: Vec<&str> = if cat == Category::Other {
        all_categorised_keywords()
    } else {
        keywords(cat).to_vec()
    };
    Some(kws.into_iter().map(|k| format!("%{k}%")).collect())
}

pub async fn list_parish_cases(
    pool: &PgPool,
    parish: Option<&str>,
    q: Option<&str>,
    category: Option<&str>,
    page: i64,
    limit: i64,
) -> sqlx::Result<(Vec<ParishCourtCase>, i64)> {
    use sqlx::QueryBuilder;

    let offset = (page - 1).max(0) * limit;
    let search_pattern = q.map(|s| format!("%{}%", s.to_lowercase()));
    let is_other = category
        .map(|c| c.to_lowercase().trim() == "other")
        .unwrap_or(false);
    let cat_patterns = category.and_then(parish_category_patterns);

    // Build shared WHERE fragment via a helper closure that applies conditions
    // to whichever QueryBuilder is passed in.
    macro_rules! apply_filters {
        ($qb:expr) => {{
            if let Some(p) = parish {
                $qb.push(" AND parish = ");
                $qb.push_bind(p);
            }
            if let Some(ref pat) = search_pattern {
                $qb.push(" AND (LOWER(accused_name) LIKE ");
                $qb.push_bind(pat.clone());
                $qb.push(" OR LOWER(offence) LIKE ");
                $qb.push_bind(pat.clone());
                if parish.is_none() {
                    $qb.push(" OR LOWER(parish) LIKE ");
                    $qb.push_bind(pat.clone());
                }
                $qb.push(")");
            }
            if let Some(ref patterns) = cat_patterns {
                if is_other {
                    // NULL offence categorises as Other client-side, so treat it
                    // the same way here rather than letting `NOT (NULL)` drop it.
                    $qb.push(" AND (offence IS NULL OR NOT (offence ILIKE ANY(");
                    $qb.push_bind(patterns.clone());
                    $qb.push(")))");
                } else {
                    $qb.push(" AND offence ILIKE ANY(");
                    $qb.push_bind(patterns.clone());
                    $qb.push(")");
                }
            }
        }};
    }

    // ── Count ─────────────────────────────────────────────────────────────────
    let mut cq: QueryBuilder<sqlx::Postgres> =
        QueryBuilder::new(format!("SELECT COUNT(*) FROM {VISIBLE_PARISH_CASES} WHERE 1=1"));
    apply_filters!(cq);
    let total: i64 = cq.build_query_scalar().fetch_one(pool).await?;

    // ── Data ──────────────────────────────────────────────────────────────────
    let mut dq: QueryBuilder<sqlx::Postgres> =
        QueryBuilder::new(format!("SELECT {PC} FROM {VISIBLE_PARISH_CASES} WHERE 1=1"));
    apply_filters!(dq);
    dq.push(" ORDER BY week_of DESC NULLS LAST, id DESC LIMIT ");
    dq.push_bind(limit);
    dq.push(" OFFSET ");
    dq.push_bind(offset);

    let rows = dq.build_query_as::<ParishCourtCase>().fetch_all(pool).await?;
    Ok((rows, total))
}

/// Count court_sittings rows for `court` (using the same filter as list_court_sittings)
/// where event_date >= today.  Used to detect when no upcoming sittings exist for a court.
pub async fn count_upcoming_sittings_for_court(pool: &PgPool, court: &str) -> sqlx::Result<i64> {
    let filter = sitting_court_filter(court);
    let sql = format!(
        "SELECT COUNT(*) FROM court_sittings WHERE event_date >= (NOW() AT TIME ZONE 'America/Jamaica')::date AND {filter}"
    );
    sqlx::query_scalar(&sql).fetch_one(pool).await
}

/// Returns parish_court_cases where week_of >= `week_from`, optionally filtered by parish.
pub async fn list_parish_cases_from_week(
    pool: &PgPool,
    week_from: NaiveDate,
    parish: Option<&str>,
    limit: i64,
) -> sqlx::Result<(Vec<ParishCourtCase>, i64)> {
    use sqlx::QueryBuilder;

    let mut cq: QueryBuilder<sqlx::Postgres> =
        QueryBuilder::new(format!(
            "SELECT COUNT(*) FROM {VISIBLE_PARISH_CASES} WHERE week_of >= "
        ));
    cq.push_bind(week_from);
    if let Some(p) = parish {
        cq.push(" AND parish = ");
        cq.push_bind(p);
    }
    let total: i64 = cq.build_query_scalar().fetch_one(pool).await?;

    let mut dq: QueryBuilder<sqlx::Postgres> = QueryBuilder::new(format!(
        "SELECT {PC} FROM {VISIBLE_PARISH_CASES} WHERE week_of >= "
    ));
    dq.push_bind(week_from);
    if let Some(p) = parish {
        dq.push(" AND parish = ");
        dq.push_bind(p);
    }
    dq.push(" ORDER BY week_of ASC, parish, id LIMIT ");
    dq.push_bind(limit);

    let rows = dq.build_query_as::<ParishCourtCase>().fetch_all(pool).await?;
    Ok((rows, total))
}

pub async fn parish_summary(pool: &PgPool) -> sqlx::Result<Vec<ParishSummary>> {
    sqlx::query_as::<_, ParishSummary>(&format!(
        "SELECT parish AS name, COUNT(*) AS total_cases
         FROM {VISIBLE_PARISH_CASES}
         GROUP BY parish
         ORDER BY parish"
    ))
    .fetch_all(pool)
    .await
}

// ── Journalist analytics ────────────────────────────────────────────────────

/// Most-charged offence descriptions, optionally scoped to a parish.
pub async fn parish_offence_leaderboard(
    pool: &PgPool,
    parish: Option<&str>,
    limit: i64,
) -> sqlx::Result<Vec<crate::db::models::OffenceLeaderboardRow>> {
    use sqlx::QueryBuilder;

    let mut qb: QueryBuilder<sqlx::Postgres> = QueryBuilder::new(format!(
        "SELECT offence, COUNT(*) AS count
         FROM {VISIBLE_PARISH_CASES}
         WHERE offence IS NOT NULL"
    ));
    if let Some(p) = parish {
        qb.push(" AND parish = ");
        qb.push_bind(p);
    }
    qb.push(" GROUP BY offence ORDER BY count DESC LIMIT ");
    qb.push_bind(limit);

    qb.build_query_as::<crate::db::models::OffenceLeaderboardRow>()
        .fetch_all(pool)
        .await
}

/// For each parish, compares case volume in its most recent scraped week
/// against the week before — a week-over-week spike signal. Compares each
/// parish against its own last two weeks rather than a shared calendar week,
/// since parishes are not all scraped on identical publication dates.
pub async fn parish_weekly_spikes(
    pool: &PgPool,
) -> sqlx::Result<Vec<crate::db::models::ParishSpikeRow>> {
    sqlx::query_as::<_, crate::db::models::ParishSpikeRow>(&format!(
        "WITH ranked AS (
             SELECT parish, week_of, COUNT(*) AS cnt,
                    ROW_NUMBER() OVER (PARTITION BY parish ORDER BY week_of DESC) AS rn
             FROM {VISIBLE_PARISH_CASES}
             WHERE week_of IS NOT NULL
             GROUP BY parish, week_of
         )
         SELECT cur.parish,
                cur.week_of  AS current_week,
                cur.cnt      AS current_count,
                prev.week_of AS previous_week,
                prev.cnt     AS previous_count
         FROM ranked cur
         JOIN ranked prev ON prev.parish = cur.parish AND prev.rn = cur.rn + 1
         WHERE cur.rn = 1
         ORDER BY parish"
    ))
    .fetch_all(pool)
    .await
}

/// Charges (accused + parish + offence) that have appeared in 2+ distinct
/// weekly cause lists — a proxy for court backlog. Also returns a per-parish
/// flagged count.
///
/// Deliberately not filtered on a specific "Adjourned" status code: real
/// scraped parish court lists use ~30 different status abbreviations
/// (M, T, RI, DJ, PT, PH, CH, CM, …) that vary by parish and are not
/// consistently decodable, and none of them is literally "A". Recurrence
/// across weeks is a status-vocabulary-independent signal that a charge
/// hasn't been resolved.
pub async fn parish_backlog(
    pool: &PgPool,
    limit: i64,
) -> sqlx::Result<(
    Vec<crate::db::models::BacklogRow>,
    Vec<crate::db::models::ParishBacklogCount>,
)> {
    let top = sqlx::query_as::<_, crate::db::models::BacklogRow>(&format!(
        "SELECT accused_name, parish, offence,
                COUNT(DISTINCT week_of) AS appearance_count,
                COUNT(*)                AS total_appearances,
                MIN(week_of)            AS first_seen,
                MAX(week_of)            AS last_seen
         FROM {VISIBLE_PARISH_CASES}
         WHERE accused_name IS NOT NULL AND offence IS NOT NULL
         GROUP BY accused_name, parish, offence
         HAVING COUNT(DISTINCT week_of) >= 2
         ORDER BY appearance_count DESC, first_seen ASC NULLS LAST
         LIMIT $1"
    ))
    .bind(limit)
    .fetch_all(pool)
    .await?;

    let by_parish = sqlx::query_as::<_, crate::db::models::ParishBacklogCount>(&format!(
        "SELECT parish, COUNT(*) AS flagged_count
         FROM (
             SELECT parish, accused_name, offence
             FROM {VISIBLE_PARISH_CASES}
             WHERE accused_name IS NOT NULL AND offence IS NOT NULL
             GROUP BY parish, accused_name, offence
             HAVING COUNT(DISTINCT week_of) >= 2
         ) flagged
         GROUP BY parish
         ORDER BY flagged_count DESC"
    ))
    .fetch_all(pool)
    .await?;

    Ok((top, by_parish))
}

pub async fn list_all_charges_for_accused(
    pool: &PgPool,
    accused_name: &str,
) -> sqlx::Result<Vec<ParishCourtCase>> {
    sqlx::query_as::<_, ParishCourtCase>(&format!(
        "SELECT {PC} FROM {VISIBLE_PARISH_CASES}
         WHERE accused_name = $1
         ORDER BY week_of DESC NULLS LAST, parish, id"
    ))
    .bind(accused_name)
    .fetch_all(pool)
    .await
}

pub async fn get_parish_case(pool: &PgPool, id: i32) -> sqlx::Result<Option<ParishCourtCase>> {
    sqlx::query_as::<_, ParishCourtCase>(&format!(
        "SELECT {PC} FROM {VISIBLE_PARISH_CASES} WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
}

pub async fn list_related_parish_charges(
    pool: &PgPool,
    exclude_id: i32,
    accused_name: &str,
    parish: &str,
    week_of: NaiveDate,
) -> sqlx::Result<Vec<ParishCourtCase>> {
    sqlx::query_as::<_, ParishCourtCase>(&format!(
        "SELECT {PC} FROM {VISIBLE_PARISH_CASES}
         WHERE accused_name = $1 AND parish = $2 AND week_of = $3 AND id != $4
         ORDER BY id"
    ))
    .bind(accused_name)
    .bind(parish)
    .bind(week_of)
    .bind(exclude_id)
    .fetch_all(pool)
    .await
}

/// Insert a scraped listing.  A listing an admin has hidden is never stored
/// again, whichever week's PDF it turns up in.
pub async fn upsert_parish_case(
    pool: &PgPool,
    parish: &str,
    accused_name: Option<&str>,
    offence: Option<&str>,
    status: Option<&str>,
    week_of: Option<NaiveDate>,
    pdf_source_url: &str,
    case_type: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO parish_court_cases
             (parish, accused_name, offence, status, week_of, pdf_source_url, case_type)
         SELECT $1::text, $2::text, $3::text, $4::text, $5::date, $6::text, $7::text
         WHERE NOT EXISTS (
             SELECT 1 FROM parish_case_suppressions
             WHERE listing_key = parish_listing_key($1, $2, $3, $6)
         )
         ON CONFLICT (
             parish,
             COALESCE(accused_name,   ''),
             COALESCE(offence,        ''),
             COALESCE(week_of,        '1970-01-01'::date),
             COALESCE(pdf_source_url, '')
         ) DO NOTHING",
    )
    .bind(parish)
    .bind(accused_name)
    .bind(offence)
    .bind(status)
    .bind(week_of)
    .bind(pdf_source_url)
    .bind(case_type)
    .execute(pool)
    .await?;
    Ok(())
}

/// Set `week_of` on rows from one source PDF that were stored without a date.
/// Returns the number of rows updated.
pub async fn backfill_parish_case_week(
    pool: &PgPool,
    pdf_source_url: &str,
    week_of: NaiveDate,
) -> sqlx::Result<u64> {
    let res = sqlx::query(
        "UPDATE parish_court_cases
            SET week_of = $1
          WHERE pdf_source_url = $2
            AND week_of IS NULL",
    )
    .bind(week_of)
    .bind(pdf_source_url)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Distinct source PDFs that still have rows without a `week_of`.
pub async fn undated_parish_case_pdf_urls(pool: &PgPool) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT DISTINCT pdf_source_url
           FROM parish_court_cases
          WHERE week_of IS NULL
            AND pdf_source_url IS NOT NULL",
    )
    .fetch_all(pool)
    .await
}

// ── Hidden Parish Court listings (admin) ───────────────────────────────────

/// Admin search over every stored listing, hidden ones included.
pub async fn admin_search_parish_listings(
    pool: &PgPool,
    q: Option<&str>,
    hidden_only: bool,
    page: i64,
    limit: i64,
) -> sqlx::Result<(Vec<crate::db::models::AdminParishListing>, i64)> {
    let pattern = q
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{}%", s.to_lowercase()));
    const FROM: &str = "FROM parish_court_cases p
         LEFT JOIN parish_case_suppressions s
                ON s.listing_key =
                   parish_listing_key(p.parish, p.accused_name, p.offence, p.pdf_source_url)
         WHERE ($1::TEXT IS NULL
                OR LOWER(p.accused_name) LIKE $1
                OR LOWER(p.offence) LIKE $1
                OR LOWER(p.parish) LIKE $1)
           AND (NOT $2 OR s.id IS NOT NULL)";

    let total: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) {FROM}"))
        .bind(&pattern)
        .bind(hidden_only)
        .fetch_one(pool)
        .await?;
    let rows = sqlx::query_as(&format!(
        "SELECT p.id, p.parish, p.accused_name, p.offence, p.status, p.week_of,
                s.created_at AS hidden_at, s.reason AS hidden_reason
         {FROM}
         ORDER BY p.week_of DESC NULLS LAST, p.id DESC
         LIMIT $3 OFFSET $4"
    ))
    .bind(&pattern)
    .bind(hidden_only)
    .bind(limit)
    .bind((page - 1).max(0) * limit)
    .fetch_all(pool)
    .await?;
    Ok((rows, total))
}

/// Hide the listing that row `id` belongs to.  The rows are kept.
/// Returns `false` when there is no such row; hiding twice is a no-op.
pub async fn hide_parish_listing(
    pool: &PgPool,
    id: i32,
    reason: Option<&str>,
    admin_id: i32,
) -> sqlx::Result<bool> {
    let found: Option<i32> = sqlx::query_scalar(
        "WITH target AS (
             SELECT id, parish_listing_key(parish, accused_name, offence, pdf_source_url) AS key
             FROM parish_court_cases WHERE id = $1
         ), hidden AS (
             INSERT INTO parish_case_suppressions (listing_key, parish_case_id, reason, created_by)
             SELECT key, id, $2, $3 FROM target
             ON CONFLICT (listing_key) DO NOTHING
         )
         SELECT id FROM target",
    )
    .bind(id)
    .bind(reason)
    .bind(admin_id)
    .fetch_optional(pool)
    .await?;
    Ok(found.is_some())
}

/// Undo `hide_parish_listing`.  Returns `false` when it was not hidden.
pub async fn unhide_parish_listing(pool: &PgPool, id: i32) -> sqlx::Result<bool> {
    let res = sqlx::query(
        "DELETE FROM parish_case_suppressions
         WHERE listing_key = (
             SELECT parish_listing_key(parish, accused_name, offence, pdf_source_url)
             FROM parish_court_cases WHERE id = $1
         )",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

// ── Case lookup ────────────────────────────────────────────────────────────────

pub async fn case_lookup(
    pool: &PgPool,
    case_number: &str,
    show_parish: bool,
) -> sqlx::Result<(Vec<CaseLookupJudgmentRow>, Vec<CaseLookupSittingRow>)> {
    let pattern = format!("%{}%", case_number.to_uppercase());

    let judgments = sqlx::query_as::<_, CaseLookupJudgmentRow>(
        "SELECT id, case_number, title, date, court
         FROM judgments
         WHERE UPPER(case_number) LIKE $1
         ORDER BY date DESC NULLS LAST
         LIMIT 5",
    )
    .bind(&pattern)
    .fetch_all(pool)
    .await?;

    let shown = parish_sittings_clause(show_parish, "court_division");
    let sittings = sqlx::query_as::<_, CaseLookupSittingRow>(&format!(
        "SELECT id, case_number, title, event_date, court_division
         FROM court_sittings
         WHERE UPPER(case_number) LIKE $1
           AND {shown}
         ORDER BY event_date DESC NULLS LAST
         LIMIT 5"
    ))
    .bind(&pattern)
    .fetch_all(pool)
    .await?;

    Ok((judgments, sittings))
}

// ── Public preview (no auth) ───────────────────────────────────────────────

pub async fn get_preview_judgments(pool: &PgPool) -> sqlx::Result<Vec<Judgment>> {
    sqlx::query_as::<_, Judgment>(
        "SELECT id, case_number, title, judge_name, court, date, pdf_url, local_pdf_path, \
         summary_text, created_at, updated_at, source_url, tags \
         FROM judgments WHERE title IS NOT NULL \
         ORDER BY date DESC NULLS LAST, id DESC LIMIT 3",
    )
    .fetch_all(pool)
    .await
}

/// Public landing-page preview.  No login is involved, so Parish Court rows are
/// never included, whatever PARISH_COURT_ENABLED says.
pub async fn get_preview_sittings(pool: &PgPool) -> sqlx::Result<Vec<CourtSitting>> {
    let shown = parish_sittings_clause(false, "court_division");
    sqlx::query_as(&format!(
        "SELECT {S} FROM court_sittings \
         WHERE event_date >= (NOW() AT TIME ZONE 'America/Jamaica')::date AND {shown} \
         ORDER BY event_date ASC, id ASC LIMIT 3"
    ))
    .fetch_all(pool)
    .await
}

// ── Promos ────────────────────────────────────────────────────────────────────

fn parse_dt(s: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M"))
        .ok()
}

pub async fn get_active_promo(pool: &PgPool, user_id: Option<i32>) -> sqlx::Result<Option<Promo>> {
    sqlx::query_as::<_, Promo>(
        r#"SELECT id, title, message, url, url_text, image_url, display_frequency, starts_at, ends_at, enabled, created_at
           FROM promos
           WHERE enabled = true
             AND (starts_at IS NULL OR starts_at <= NOW())
             AND (ends_at IS NULL OR ends_at >= NOW())
             AND (
               $1::INT IS NULL
               OR display_frequency = 'every_session'
               OR NOT EXISTS (
                 SELECT 1 FROM promo_dismissals pd
                 WHERE pd.promo_id = promos.id
                   AND pd.user_id = $1
                   AND (
                     (display_frequency = 'once')
                     OR (display_frequency = 'daily' AND pd.dismissed_at >= date_trunc('day', NOW()))
                     OR (display_frequency = 'weekly' AND pd.dismissed_at >= NOW() - INTERVAL '7 days')
                   )
               )
             )
           ORDER BY created_at DESC
           LIMIT 1"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
}

pub async fn dismiss_promo(pool: &PgPool, user_id: i32, promo_id: i32) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO promo_dismissals (user_id, promo_id, dismissed_at)
         VALUES ($1, $2, NOW())
         ON CONFLICT (user_id, promo_id) DO UPDATE SET dismissed_at = NOW()",
    )
    .bind(user_id)
    .bind(promo_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn admin_list_promos(pool: &PgPool) -> sqlx::Result<Vec<Promo>> {
    sqlx::query_as::<_, Promo>(
        "SELECT id, title, message, url, url_text, image_url, display_frequency, starts_at, ends_at, enabled, created_at
         FROM promos ORDER BY created_at DESC",
    )
    .fetch_all(pool)
    .await
}

pub struct PromoInput<'a> {
    pub title: &'a str,
    pub message: &'a str,
    pub url: Option<&'a str>,
    pub url_text: Option<&'a str>,
    pub image_url: Option<&'a str>,
    pub display_frequency: &'a str,
    pub starts_at: Option<NaiveDateTime>,
    pub ends_at: Option<NaiveDateTime>,
    pub enabled: bool,
}

pub async fn admin_create_promo(pool: &PgPool, input: PromoInput<'_>) -> sqlx::Result<Promo> {
    sqlx::query_as::<_, Promo>(
        "INSERT INTO promos (title, message, url, url_text, display_frequency, starts_at, ends_at, enabled, image_url)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         RETURNING id, title, message, url, url_text, image_url, display_frequency, starts_at, ends_at, enabled, created_at",
    )
    .bind(input.title)
    .bind(input.message)
    .bind(input.url)
    .bind(input.url_text)
    .bind(input.display_frequency)
    .bind(input.starts_at)
    .bind(input.ends_at)
    .bind(input.enabled)
    .bind(input.image_url)
    .fetch_one(pool)
    .await
}

pub async fn admin_update_promo(pool: &PgPool, id: i32, input: PromoInput<'_>) -> sqlx::Result<Option<Promo>> {
    sqlx::query_as::<_, Promo>(
        "UPDATE promos SET title=$1, message=$2, url=$3, url_text=$4, display_frequency=$5,
         starts_at=$6, ends_at=$7, enabled=$8, image_url=$10
         WHERE id=$9
         RETURNING id, title, message, url, url_text, image_url, display_frequency, starts_at, ends_at, enabled, created_at",
    )
    .bind(input.title)
    .bind(input.message)
    .bind(input.url)
    .bind(input.url_text)
    .bind(input.display_frequency)
    .bind(input.starts_at)
    .bind(input.ends_at)
    .bind(input.enabled)
    .bind(id)
    .bind(input.image_url)
    .fetch_optional(pool)
    .await
}

pub async fn admin_delete_promo(pool: &PgPool, id: i32) -> sqlx::Result<bool> {
    let res = sqlx::query("DELETE FROM promos WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

pub fn parse_promo_dt(s: &str) -> Option<NaiveDateTime> {
    parse_dt(s)
}

// ── Admin Logs ─────────────────────────────────────────────────────────────

pub async fn log_admin_action(
    pool: &PgPool,
    admin_user_id: i32,
    action: &str,
    target_type: Option<&str>,
    target_id: Option<i32>,
    details: Option<serde_json::Value>,
    ip_address: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO admin_logs (admin_user_id, action, target_type, target_id, details, ip_address)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(admin_user_id)
    .bind(action)
    .bind(target_type)
    .bind(target_id)
    .bind(details)
    .bind(ip_address)
    .execute(pool)
    .await?;
    Ok(())
}

pub struct AdminLogFilter<'a> {
    pub page: i64,
    pub limit: i64,
    pub from: Option<&'a str>,
    pub to: Option<&'a str>,
    pub admin_user_id: Option<i32>,
    pub action: Option<&'a str>,
}

pub async fn admin_get_logs(
    pool: &PgPool,
    f: AdminLogFilter<'_>,
) -> sqlx::Result<(Vec<AdminLogRow>, i64)> {
    let offset = (f.page - 1) * f.limit;
    let from_dt = f.from.and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&chrono::Utc)));
    let to_dt = f.to.and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&chrono::Utc)));

    let rows = sqlx::query_as::<_, AdminLogRow>(
        "SELECT al.id, al.admin_user_id, u.email AS admin_email,
                al.action, al.target_type, al.target_id, al.details, al.ip_address, al.created_at
         FROM admin_logs al
         JOIN users u ON u.id = al.admin_user_id
         WHERE ($1::TIMESTAMPTZ IS NULL OR al.created_at >= $1)
           AND ($2::TIMESTAMPTZ IS NULL OR al.created_at <= $2)
           AND ($3::INTEGER  IS NULL OR al.admin_user_id = $3)
           AND ($4::TEXT     IS NULL OR al.action = $4)
         ORDER BY al.created_at DESC
         LIMIT $5 OFFSET $6",
    )
    .bind(from_dt)
    .bind(to_dt)
    .bind(f.admin_user_id)
    .bind(f.action)
    .bind(f.limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_logs al
         WHERE ($1::TIMESTAMPTZ IS NULL OR al.created_at >= $1)
           AND ($2::TIMESTAMPTZ IS NULL OR al.created_at <= $2)
           AND ($3::INTEGER  IS NULL OR al.admin_user_id = $3)
           AND ($4::TEXT     IS NULL OR al.action = $4)",
    )
    .bind(from_dt)
    .bind(to_dt)
    .bind(f.admin_user_id)
    .bind(f.action)
    .fetch_one(pool)
    .await?;

    Ok((rows, total))
}

// ── Admin: Dashboard Stats ─────────────────────────────────────────────────

pub async fn admin_get_dashboard_stats(pool: &PgPool) -> sqlx::Result<AdminDashboardStats> {
    let user_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(pool)
        .await?;

    let active_trackers: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT user_id) FROM user_cases",
    )
    .fetch_one(pool)
    .await?;

    let emails_sent_this_month: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notifications WHERE sent_at >= date_trunc('month', NOW())",
    )
    .fetch_one(pool)
    .await?;

    let today = crate::utils::jamaica::today();
    let upcoming_sittings: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM court_sittings WHERE event_date >= $1",
    )
    .bind(today)
    .fetch_one(pool)
    .await?;

    let pending_notifications: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notifications WHERE read_at IS NULL AND archived_at IS NULL",
    )
    .fetch_one(pool)
    .await?;

    let judgment_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM judgments")
        .fetch_one(pool)
        .await?;

    let sittings_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM court_sittings")
        .fetch_one(pool)
        .await?;

    Ok(AdminDashboardStats {
        user_count,
        active_trackers,
        emails_sent_this_month,
        upcoming_sittings,
        pending_notifications,
        last_scrape_at: None,
        judgment_count,
        sittings_count,
    })
}

pub async fn admin_users_per_week(pool: &PgPool) -> sqlx::Result<Vec<WeeklyCount>> {
    sqlx::query_as::<_, WeeklyCount>(
        "SELECT to_char(date_trunc('week', created_at), 'YYYY-MM-DD') AS week,
                COUNT(*) AS count
         FROM users
         WHERE created_at >= NOW() - INTERVAL '8 weeks'
         GROUP BY 1
         ORDER BY 1 ASC",
    )
    .fetch_all(pool)
    .await
}

pub async fn admin_emails_per_day(pool: &PgPool) -> sqlx::Result<Vec<DailyCount>> {
    sqlx::query_as::<_, DailyCount>(
        "SELECT to_char(date_trunc('day', sent_at), 'YYYY-MM-DD') AS day,
                COUNT(*) AS count
         FROM notifications
         WHERE sent_at >= NOW() - INTERVAL '14 days'
         GROUP BY 1
         ORDER BY 1 ASC",
    )
    .fetch_all(pool)
    .await
}

// ── Admin: Users (filtered + paginated) ────────────────────────────────────

/// Sort orders accepted by the admin user list.  Mapped from the query-string
/// `sort` param; anything unrecognised falls back to newest-first.
pub enum UserSort {
    NewestFirst,
    OldestFirst,
    MostCases,
    EmailAz,
}

impl UserSort {
    pub fn from_param(s: Option<&str>) -> Self {
        match s {
            Some("oldest") => Self::OldestFirst,
            Some("cases") => Self::MostCases,
            Some("email") => Self::EmailAz,
            _ => Self::NewestFirst,
        }
    }

    fn order_clause(&self) -> &'static str {
        match self {
            Self::NewestFirst => "u.created_at DESC",
            Self::OldestFirst => "u.created_at ASC",
            Self::MostCases => "case_count DESC, u.created_at DESC",
            Self::EmailAz => "u.email ASC",
        }
    }
}

pub async fn admin_list_users_filtered(
    pool: &PgPool,
    q: Option<&str>,
    role: Option<&str>,
    verified: Option<bool>,
    sort: UserSort,
    page: i64,
    limit: i64,
) -> sqlx::Result<(Vec<AdminUserRow>, i64)> {
    let offset = (page - 1) * limit;
    let search = q
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{}%", s.to_lowercase()));

    // order_clause() returns a fixed &'static str, never user input.
    let sql = format!(
        "SELECT u.id, u.email, u.display_name, u.role, u.created_at, u.email_verified,
                COUNT(uc.id) AS case_count
         FROM users u
         LEFT JOIN user_cases uc ON uc.user_id = u.id
         WHERE ($1::TEXT IS NULL OR LOWER(u.email) LIKE $1 OR LOWER(COALESCE(u.display_name,'')) LIKE $1)
           AND ($2::TEXT IS NULL OR u.role = $2)
           AND ($3::BOOLEAN IS NULL OR u.email_verified = $3)
         GROUP BY u.id
         ORDER BY {}
         LIMIT $4 OFFSET $5",
        sort.order_clause()
    );
    let rows = sqlx::query_as::<_, AdminUserRow>(&sql)
        .bind(&search)
        .bind(role)
        .bind(verified)
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await?;

    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM users u
         WHERE ($1::TEXT IS NULL OR LOWER(u.email) LIKE $1 OR LOWER(COALESCE(u.display_name,'')) LIKE $1)
           AND ($2::TEXT IS NULL OR u.role = $2)
           AND ($3::BOOLEAN IS NULL OR u.email_verified = $3)",
    )
    .bind(&search)
    .bind(role)
    .bind(verified)
    .fetch_one(pool)
    .await?;

    Ok((rows, total))
}

// ── Scraper health telemetry ───────────────────────────────────────────────

/// Every scraper source we track, with the SQL that counts its rows, the SQL
/// for its most recent row-insertion time, and how many days of silence count
/// as "stale" (used by both the health endpoint and the alert email).
pub const SCRAPER_SOURCES: &[(&str, &str, i64)] = &[
    ("sc_judgments", "judgments WHERE court = 'Supreme Court'", 14),
    ("coa_judgments", "judgments WHERE court = 'Court of Appeal'", 21),
    ("parish_judgments", "judgments WHERE court = 'Parish Court'", 60),
    (
        "sc_court_lists",
        "court_sittings WHERE court_division NOT IN ('Court of Appeal', 'Parish Court')",
        7,
    ),
    (
        "coa_court_lists",
        "court_sittings WHERE court_division = 'Court of Appeal'",
        14,
    ),
    ("parish_cases", "parish_court_cases", 60),
    ("news", "legal_news", 3),
];

pub async fn record_scraper_run(
    pool: &PgPool,
    source: &str,
    started_at: chrono::NaiveDateTime,
    rows_added: i64,
    success: bool,
    error: Option<&str>,
) {
    if let Err(e) = sqlx::query(
        "INSERT INTO scraper_runs (source, started_at, finished_at, rows_added, success, error)
         VALUES ($1, $2, NOW(), $3, $4, $5)",
    )
    .bind(source)
    .bind(started_at)
    .bind(rows_added)
    .bind(success)
    .bind(error)
    .execute(pool)
    .await
    {
        tracing::warn!("[Health] failed to record scraper run for {source}: {e}");
    }
}

/// Row count for a source's table+filter.  The FROM/WHERE fragment comes from
/// the SCRAPER_SOURCES constant, never from user input.
pub async fn source_row_count(pool: &PgPool, source: &str) -> i64 {
    let Some((_, fragment, _)) = SCRAPER_SOURCES.iter().find(|(s, _, _)| *s == source) else {
        return 0;
    };
    sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {fragment}"))
        .fetch_one(pool)
        .await
        .unwrap_or(0)
}

#[derive(serde::Serialize)]
pub struct SourceHealth {
    pub source: String,
    pub total_rows: i64,
    /// Most recent row insertion (created_at) for this source's data.
    pub last_data_at: Option<chrono::NaiveDateTime>,
    /// Days of silence before this source is flagged stale.
    pub stale_after_days: i64,
    pub stale: bool,
    pub last_run_at: Option<chrono::NaiveDateTime>,
    pub last_run_success: Option<bool>,
    pub last_run_rows: Option<i64>,
    pub last_run_error: Option<String>,
    /// Consecutive most-recent successful runs that added 0 rows.
    pub consecutive_zero_runs: i64,
}

/// Sources the scraper is currently meant to collect.  The Parish Court ones
/// drop out while listings are off: they are switched off on purpose, so their
/// silence must not read as a breakage.
pub fn active_scraper_sources(
    parish_enabled: bool,
) -> impl Iterator<Item = &'static (&'static str, &'static str, i64)> {
    SCRAPER_SOURCES
        .iter()
        .filter(move |(source, _, _)| parish_enabled || !source.starts_with("parish_"))
}

pub async fn scraper_health(pool: &PgPool, parish_enabled: bool) -> Vec<SourceHealth> {
    let mut out = Vec::with_capacity(SCRAPER_SOURCES.len());
    for (source, fragment, stale_days) in active_scraper_sources(parish_enabled) {
        let total_rows: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {fragment}"))
            .fetch_one(pool)
            .await
            .unwrap_or(0);
        let last_data_at: Option<chrono::NaiveDateTime> =
            sqlx::query_scalar(&format!("SELECT MAX(created_at) FROM {fragment}"))
                .fetch_one(pool)
                .await
                .unwrap_or(None);

        let last_run: Option<(chrono::NaiveDateTime, bool, i64, Option<String>)> =
            sqlx::query_as(
                "SELECT started_at, success, rows_added, error
                 FROM scraper_runs WHERE source = $1
                 ORDER BY started_at DESC LIMIT 1",
            )
            .bind(source)
            .fetch_optional(pool)
            .await
            .unwrap_or(None);

        let zero_streak: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM (
                 SELECT rows_added FROM scraper_runs
                 WHERE source = $1 AND success
                 ORDER BY started_at DESC LIMIT 10
             ) recent
             WHERE rows_added = 0",
        )
        .bind(source)
        .fetch_one(pool)
        .await
        .unwrap_or(0);

        let stale = last_data_at
            .map(|t| (chrono::Utc::now().naive_utc() - t).num_days() >= *stale_days)
            .unwrap_or(total_rows == 0);

        out.push(SourceHealth {
            source: source.to_string(),
            total_rows,
            last_data_at,
            stale_after_days: *stale_days,
            stale,
            last_run_at: last_run.as_ref().map(|r| r.0),
            last_run_success: last_run.as_ref().map(|r| r.1),
            last_run_rows: last_run.as_ref().map(|r| r.2),
            last_run_error: last_run.and_then(|r| r.3),
            consecutive_zero_runs: zero_streak,
        });
    }
    out
}

// ── Email delivery stats ───────────────────────────────────────────────────

#[derive(serde::Serialize)]
pub struct EmailStats {
    /// Actually dispatched (claimed by the sender) today, Jamaica time.
    pub sent_today: i64,
    pub sent_7d: i64,
    /// Awaiting dispatch on the next scraper run.
    pub pending: i64,
    /// Fell outside the 48-hour window and were retired unsent (last 7 days).
    pub retired_7d: i64,
}

/// `emailed_at > sent_at` means the row was claimed by the dispatcher;
/// `emailed_at = sent_at` means it was backfilled or retired without sending.
pub async fn email_stats(pool: &PgPool) -> sqlx::Result<EmailStats> {
    let (sent_today, sent_7d, pending, retired_7d): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT
             COUNT(*) FILTER (WHERE emailed_at > sent_at
                 AND ((emailed_at AT TIME ZONE 'UTC') AT TIME ZONE 'America/Jamaica')::date
                     = (NOW() AT TIME ZONE 'America/Jamaica')::date),
             COUNT(*) FILTER (WHERE emailed_at > sent_at
                 AND emailed_at > NOW() - INTERVAL '7 days'),
             COUNT(*) FILTER (WHERE emailed_at IS NULL),
             COUNT(*) FILTER (WHERE emailed_at = sent_at
                 AND emailed_at > NOW() - INTERVAL '7 days'
                 AND type IN ('case_available','case_listed','sitting_reminder_1d','sitting_reminder_morning'))
         FROM notifications",
    )
    .fetch_one(pool)
    .await?;
    Ok(EmailStats { sent_today, sent_7d, pending, retired_7d })
}

pub async fn admin_get_user_detail(
    pool: &PgPool,
    user_id: i32,
) -> sqlx::Result<Option<AdminUserDetail>> {
    let user = sqlx::query_as::<_, User>(
        "SELECT id, email, password_hash, role, display_name, created_at, email_verified
         FROM users WHERE id = $1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;

    let user = match user {
        Some(u) => u,
        None => return Ok(None),
    };

    let tracked_cases = sqlx::query_as::<_, TrackedCaseSummary>(
        "SELECT id, case_number, case_type, created_at FROM user_cases
         WHERE user_id = $1 ORDER BY created_at DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;

    let recent_notifications = sqlx::query_as::<_, RecentNotifSummary>(
        "SELECT id, type, sent_at, title FROM notifications
         WHERE user_id = $1 ORDER BY sent_at DESC LIMIT 5",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;

    Ok(Some(AdminUserDetail {
        id: user.id,
        email: user.email,
        display_name: user.display_name,
        role: user.role,
        created_at: user.created_at,
        email_verified: user.email_verified,
        tracked_cases,
        recent_notifications,
    }))
}

// ── Broadcast emails ───────────────────────────────────────────────────────

/// Returns emails of all verified users, used for broadcast sends.
pub async fn get_all_verified_emails(pool: &PgPool) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT email FROM users WHERE email_verified = true ORDER BY id")
        .fetch_all(pool)
        .await
}

/// Logs a completed broadcast to the broadcast_emails table.
pub async fn log_broadcast_email(
    pool: &PgPool,
    subject: &str,
    body_html: &str,
    recipient_count: i32,
) -> sqlx::Result<i32> {
    sqlx::query_scalar(
        "INSERT INTO broadcast_emails (subject, body_html, recipient_count, status)
         VALUES ($1, $2, $3, 'done') RETURNING id",
    )
    .bind(subject)
    .bind(body_html)
    .bind(recipient_count)
    .fetch_one(pool)
    .await
}

#[cfg(test)]
mod judge_match_tests {
    use super::{judge_names_match, sitting_field_matches_judge};

    #[test]
    fn matches_initial_against_full_first_name() {
        assert!(judge_names_match("Hon. Justice S. Wolfe-Reece", "Simone Wolfe-Reece"));
        assert!(judge_names_match("Hon. Justice L. Pusey", "Leighton Pusey"));
    }

    #[test]
    fn matches_honorific_heavy_court_list_spelling() {
        assert!(judge_names_match(
            "Hon. Justice THE HON MISS JUSTICE P WILLIAMS JA",
            "P Williams JA",
        ));
        assert!(judge_names_match("Master C. Thomas", "C Thomas"));
        assert!(judge_names_match("Hon. Justice A. Martin Swaby (ag.)", "A Martin Swaby"));
    }

    #[test]
    fn rejects_conflicting_initials_and_different_surnames() {
        assert!(!judge_names_match("Hon. Justice F. Williams", "P Williams JA"));
        assert!(!judge_names_match("Hon. Justice S. Wong-Small", "Simone Wolfe-Reece"));
        assert!(!judge_names_match("Hon. Justice :", "P Williams JA"));
    }

    #[test]
    fn matches_any_segment_of_a_panel_listing() {
        assert!(sitting_field_matches_judge(
            "Mcdonald-bishop JA, Foster-pusey JA and Brown JA",
            "Foster-Pusey JA",
        ));
        assert!(!sitting_field_matches_judge(
            "Mcdonald-bishop JA, Foster-pusey JA and Brown JA",
            "Edwards JA",
        ));
    }
}

#[cfg(test)]
mod judge_dedupe_tests {
    use super::plan_judge_merges;
    use crate::db::models::JudgeWithCount;

    fn judge(id: i32, name: &str, court: Option<&str>, total_cases: i64) -> JudgeWithCount {
        JudgeWithCount {
            id,
            name: name.to_string(),
            court: court.map(str::to_string),
            total_cases,
        }
    }

    /// Real duplicate families observed in the production judges table.
    #[test]
    fn merges_spelling_variants_and_keeps_highest_count() {
        let rows = vec![
            judge(1, "F Williams JA", Some("Court of Appeal"), 40),
            judge(2, "F Williams JA (AG)", Some("Court of Appeal"), 5),
            judge(3, "Frank Williams", Some("Court of Appeal"), 2),
            judge(4, "P Williams JA", Some("Court of Appeal"), 50),
            judge(5, "Paulette Williams", Some("Court of Appeal"), 1),
            judge(6, "Lorna Shelly-Williams", Some("Supreme Court"), 3),
            judge(7, "Shelly Williams JA (AG)", Some("Court of Appeal"), 4),
            judge(8, "The Hon. Mrs. Justice Lorna Shelly-Williams", Some("Supreme Court"), 0),
            judge(9, "Simone Wolfe-Reece", Some("Supreme Court"), 10),
            judge(10, "The Hon. Mrs. Justice Simone Wolfe-Reece", Some("Supreme Court"), 0),
            judge(11, "D Fraser JA", Some("Court of Appeal"), 12),
        ];
        let plans = plan_judge_merges(&rows);

        let mut merged: Vec<(i32, Vec<i32>)> = plans
            .iter()
            .map(|p| {
                let mut l: Vec<i32> = p.losers.iter().map(|&i| rows[i].id).collect();
                l.sort();
                (rows[p.keeper].id, l)
            })
            .collect();
        merged.sort();

        assert_eq!(
            merged,
            vec![
                (1, vec![2, 3]),      // F Williams JA ← (AG) variant + Frank
                (4, vec![5]),         // P Williams JA ← Paulette
                (7, vec![6, 8]),      // Shelly Williams ← Lorna variants
                (9, vec![10]),        // Simone Wolfe-Reece ← honorific variant
            ],
        );
    }

    /// A bare surname matching several distinct judges must not chain-merge
    /// them into one person.
    #[test]
    fn ambiguous_bare_surname_is_left_alone() {
        let rows = vec![
            judge(1, "F Williams JA", Some("Court of Appeal"), 40),
            judge(2, "Frank Williams", Some("Court of Appeal"), 2),
            judge(3, "P Williams JA", Some("Court of Appeal"), 50),
            judge(4, "Williams J", None, 1),
        ];
        let plans = plan_judge_merges(&rows);

        let merged: Vec<Vec<i32>> = plans
            .iter()
            .map(|p| {
                let mut ids: Vec<i32> = p.losers.iter().map(|&i| rows[i].id).collect();
                ids.push(rows[p.keeper].id);
                ids.sort();
                ids
            })
            .collect();

        // Only the F pair merges; P and the bare "Williams J" stay separate.
        assert_eq!(merged, vec![vec![1, 2]]);
    }

    #[test]
    fn distinct_judges_never_merge() {
        let rows = vec![
            judge(1, "D Batts", Some("Supreme Court"), 30),
            judge(2, "B Morrison", Some("Court of Appeal"), 20),
            judge(3, "K Anderson", Some("Supreme Court"), 25),
            judge(4, "D Fraser JA", Some("Court of Appeal"), 12),
            judge(5, "G Fraser (AG)", Some("Court of Appeal"), 3),
        ];
        assert!(plan_judge_merges(&rows).is_empty());
    }

    /// Apply the merge plan to a live database.  Run manually with:
    ///   DATABASE_URL=… cargo test dedupe_apply -- --ignored --nocapture
    /// (Also runs automatically after every judge seed; this is for
    /// cleaning a database on demand.)
    #[tokio::test]
    #[ignore]
    async fn dedupe_apply_against_database() {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL not set");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .expect("db connect");
        let deleted = super::dedupe_judges_table(&pool).await.expect("dedupe");
        println!("deleted {deleted} duplicate judge row(s)");
    }

    /// OAuth sign-in must take over an account that holds the address without
    /// having verified it, and must leave a verified account untouched.
    /// Creates and removes its own throwaway users.  Run manually with:
    ///   DATABASE_URL=… cargo test oauth_claims_unverified -- --ignored
    #[tokio::test]
    #[ignore]
    async fn oauth_claims_unverified_account_against_database() {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL not set");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .expect("db connect");
        let tag = uuid::Uuid::new_v4();
        let squatted = format!("oauth-test-squat-{tag}@example.invalid");
        let verified = format!("oauth-test-ok-{tag}@example.invalid");

        // Unverified account with a password someone else chose.
        let u = super::create_user(&pool, &squatted, "$2y$12$attackerchosenhash", None)
            .await
            .expect("create");
        assert!(!u.email_verified);
        let v0 = super::get_token_version(&pool, u.id).await.unwrap();
        let (claimed, is_new) = super::find_or_create_oauth_user(&pool, &squatted, None)
            .await
            .expect("oauth");
        assert!(!is_new);
        assert_eq!(claimed.id, u.id);
        assert!(claimed.email_verified);
        assert_eq!(claimed.password_hash, "$oauth$no_password");
        assert_eq!(super::get_token_version(&pool, u.id).await.unwrap(), v0 + 1);

        // Verified account keeps its password and sessions.
        let w = super::create_user(&pool, &verified, "$2y$12$ownerhash", None)
            .await
            .expect("create");
        super::mark_email_verified(&pool, w.id).await.unwrap();
        let w0 = super::get_token_version(&pool, w.id).await.unwrap();
        let (same, _) = super::find_or_create_oauth_user(&pool, &verified, None)
            .await
            .expect("oauth");
        assert_eq!(same.password_hash, "$2y$12$ownerhash");
        assert_eq!(super::get_token_version(&pool, w.id).await.unwrap(), w0);

        super::admin_delete_user(&pool, u.id).await.unwrap();
        super::admin_delete_user(&pool, w.id).await.unwrap();
    }

    /// Promo image link round-trips through create / update / list.
    /// Creates and removes its own throwaway promo (disabled, so it is never shown).
    ///   DATABASE_URL=… cargo test promo_image_url_round_trip -- --ignored
    #[tokio::test]
    #[ignore]
    async fn promo_image_url_round_trip_against_database() {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL not set");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .expect("db connect");
        let input = |image_url| super::PromoInput {
            title: "image test",
            message: "m",
            url: None,
            url_text: None,
            image_url,
            display_frequency: "once",
            starts_at: None,
            ends_at: None,
            enabled: false,
        };
        let created = super::admin_create_promo(&pool, input(Some("https://cdn.example.com/a.png")))
            .await
            .expect("create");
        assert_eq!(created.image_url.as_deref(), Some("https://cdn.example.com/a.png"));
        let listed = super::admin_list_promos(&pool).await.expect("list");
        assert!(listed.iter().any(|p| p.id == created.id && p.image_url.is_some()));
        let cleared = super::admin_update_promo(&pool, created.id, input(None))
            .await
            .expect("update")
            .expect("row");
        assert_eq!(cleared.image_url, None);
        assert!(super::admin_delete_promo(&pool, created.id).await.expect("delete"));
    }

    /// Dry run against a live database: prints the merge plan without
    /// touching any rows.  Run manually with:
    ///   DATABASE_URL=… cargo test dedupe_dry_run -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn dedupe_dry_run_against_database() {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL not set");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .expect("db connect");
        let rows = super::list_judges(&pool, None).await.expect("list_judges");
        let plans = plan_judge_merges(&rows);
        println!("── {} merge group(s) across {} judges ──", plans.len(), rows.len());
        for p in &plans {
            let k = &rows[p.keeper];
            println!(
                "KEEP  '{}' (id {}, {:?}, {} cases)",
                k.name, k.id, k.court, k.total_cases
            );
            for &l in &p.losers {
                let r = &rows[l];
                println!(
                    "  drop '{}' (id {}, {:?}, {} cases)",
                    r.name, r.id, r.court, r.total_cases
                );
            }
        }
    }
}
