use std::sync::atomic::Ordering;

use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::IntoResponse,
    Extension, Json,
};
use chrono::{NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::{api::errors::AppError, db::queries, notifications::email as notif_email, scraper::ScraperState, AppState};

pub(crate) fn get_client_ip(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or(s).trim().to_string())
}

// ── Shared helpers ─────────────────────────────────────────────────────────

fn is_valid_role(role: &str) -> bool {
    matches!(role, "user" | "admin" | "super_admin")
}

// ── Users ──────────────────────────────────────────────────────────────────

#[derive(Serialize)]
pub struct UsersResponse {
    pub users: Vec<UserRow>,
}

#[derive(Serialize)]
pub struct UserRow {
    pub id: i32,
    pub email: String,
    pub role: String,
    pub created_at: String,
}

pub async fn list_users(State(state): State<AppState>) -> Result<Json<UsersResponse>, AppError> {
    let users = queries::admin_list_users(&state.db).await?;
    Ok(Json(UsersResponse {
        users: users
            .into_iter()
            .map(|u| UserRow {
                id: u.id,
                email: u.email,
                role: u.role,
                created_at: u.created_at.to_string(),
            })
            .collect(),
    }))
}

#[derive(Deserialize)]
pub struct SetRoleBody {
    pub role: String,
}

pub async fn set_user_role(
    State(state): State<AppState>,
    Extension(caller_id): Extension<i32>,
    Path(user_id): Path<i32>,
    Json(body): Json<SetRoleBody>,
) -> Result<Json<Value>, AppError> {
    if caller_id == user_id {
        return Err(AppError::BadRequest("Cannot change your own role".into()));
    }
    if !is_valid_role(&body.role) {
        return Err(AppError::BadRequest(format!("Invalid role: {}", body.role)));
    }
    let updated = queries::admin_set_user_role(&state.db, user_id, &body.role)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(
        json!({ "id": updated.id, "email": updated.email, "role": updated.role }),
    ))
}

pub async fn delete_user(
    State(state): State<AppState>,
    Extension(caller_id): Extension<i32>,
    Path(user_id): Path<i32>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    if caller_id == user_id {
        return Err(AppError::BadRequest(
            "Cannot delete your own account".into(),
        ));
    }
    // Capture email before deletion for the log
    let target_email: Option<String> = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(&state.db)
        .await?;
    let deleted = queries::admin_delete_user(&state.db, user_id).await?;
    if !deleted {
        return Err(AppError::NotFound);
    }
    let _ = queries::log_admin_action(
        &state.db,
        caller_id,
        "USER_DELETE",
        Some("user"),
        Some(user_id),
        Some(json!({ "email": target_email })),
        get_client_ip(&headers).as_deref(),
    )
    .await;
    Ok(Json(json!({ "deleted": true })))
}

// ── Config ─────────────────────────────────────────────────────────────────

pub async fn get_config(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = queries::admin_list_config(&state.db).await?;
    Ok(Json(json!({ "config": rows })))
}

#[derive(Deserialize)]
pub struct SetConfigBody {
    pub value: String,
}

pub async fn set_config(
    State(state): State<AppState>,
    Path(key): Path<String>,
    Json(body): Json<SetConfigBody>,
) -> Result<Json<Value>, AppError> {
    if body.value.is_empty() {
        return Err(AppError::BadRequest("Value cannot be empty".into()));
    }
    queries::set_system_config(&state.db, &key, &body.value).await?;
    Ok(Json(
        json!({ "key": key, "value": body.value, "updated": true }),
    ))
}

// ── Scraper ────────────────────────────────────────────────────────────────

pub async fn get_scraper_state(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let scraper_state = ScraperState::load_from_db(&state.db, &state.config.scraper_state_path).await;
    let is_running = state.scraper_running.load(Ordering::SeqCst);

    Ok(Json(json!({
        "is_running": is_running,
        "processed_sc_count": scraper_state.processed_pdf_urls.len(),
        "processed_coa_count": scraper_state.processed_appeal_pdf_urls.len(),
        "processed_parish_count": scraper_state.processed_parish_pdf_urls.len(),
        "last_sc_scraped": scraper_state.last_judges_scraped_at,
        "last_coa_scraped": scraper_state.last_appeal_judges_scraped_at,
        "next_judgment_page": scraper_state.next_judgment_page,
        "next_appeal_page": scraper_state.next_appeal_page,
        "next_parish_page": scraper_state.next_parish_page,
        "pdf_failures": scraper_state.pdf_download_failures,
        "pdf_skipped": scraper_state.pdf_skipped,
        "pdf_skipped_count": scraper_state.pdf_skipped.len(),
    })))
}

pub async fn trigger_scraper(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    if state.scraper_running.load(Ordering::SeqCst) {
        return Err(AppError::BadRequest("Scraper is already running".into()));
    }
    state.scraper_running.store(true, Ordering::SeqCst);

    let pool = state.db.clone();
    let config = state.config.clone();
    let flag = state.scraper_running.clone();

    tokio::spawn(async move {
        if let Err(e) = crate::scraper::runner::run_all(&pool, &config).await {
            tracing::error!("[Admin] Manual scrape failed: {e}");
        }
        flag.store(false, Ordering::SeqCst);
    });

    Ok(Json(
        json!({ "started": true, "message": "Scraper started in background" }),
    ))
}

/// Run the notification engine + email dispatcher now, without scraping.
/// Useful for verifying alert plumbing (per-case preferences, scan digests,
/// email opt-outs) against whatever is already in the database.
pub async fn run_notifications_now(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let client = crate::scraper::http_client()
        .map_err(|e| AppError::Internal(format!("http client: {e}")))?;
    let pool = state.db.clone();
    let config = state.config.clone();
    tokio::spawn(async move {
        tracing::info!("[Admin] manual notification pass starting");
        crate::scraper::runner::run_notification_pass(&pool, &client, &config).await;
        tracing::info!("[Admin] manual notification pass complete");
    });
    Ok(Json(json!({ "started": true })))
}

pub async fn deep_scrape(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    if state.scraper_running.load(Ordering::SeqCst) {
        return Err(AppError::BadRequest("Scraper is already running".into()));
    }
    state.scraper_running.store(true, Ordering::SeqCst);

    let pool = state.db.clone();
    let config = state.config.clone();
    let flag = state.scraper_running.clone();

    tokio::spawn(async move {
        // Lower the cutoff so scrapers go back to 2020
        if let Err(e) =
            crate::db::queries::set_system_config(&pool, "judgment_cutoff_date", "2020-01-01").await
        {
            tracing::error!("[DeepScrape] Failed to lower cutoff: {e}");
        }

        // Reset the listing-page cursors and retry list so the scrape re-walks
        // EVERY listing page from the start.  The judgment upsert refills any
        // missing pdf_url on conflict, so this re-discovers PDF links for
        // judgments whose PDFs were nullified or never captured.
        {
            let mut s =
                ScraperState::load_from_db(&pool, &config.scraper_state_path).await;
            s.next_judgment_page = 0;
            s.next_appeal_page = 0;
            s.next_appeal_criminal_page = 0;
            s.next_parish_page = 0;
            let skipped = s.pdf_skipped.len();
            s.pdf_skipped.clear();
            s.pdf_download_failures.clear();
            if let Err(e) = s.save_to_db(&pool).await {
                tracing::error!("[DeepScrape] Failed to reset scraper state: {e}");
            } else {
                tracing::info!(
                    "[DeepScrape] Page cursors reset to 0; {skipped} permanently-skipped \
                     PDF(s) requeued for retry"
                );
            }
        }
        tracing::info!("[DeepScrape] Cutoff set to 2020-01-01 — starting full backfill");

        if let Err(e) = crate::scraper::runner::run_all(&pool, &config).await {
            tracing::error!("[DeepScrape] run_all failed: {e}");
        }

        match crate::db::queries::seed_judges_from_judgments(&pool).await {
            Ok(n) => tracing::info!("[DeepScrape] Judge seed: {n} row(s) upserted"),
            Err(e) => tracing::error!("[DeepScrape] Judge seed failed: {e}"),
        }

        // Restore the cutoff
        if let Err(e) =
            crate::db::queries::set_system_config(&pool, "judgment_cutoff_date", "2026-01-01").await
        {
            tracing::error!("[DeepScrape] Failed to restore cutoff: {e}");
        }
        tracing::info!("[DeepScrape] Cutoff restored to 2026-01-01. Deep scrape complete.");

        flag.store(false, Ordering::SeqCst);
    });

    Ok(Json(json!({
        "started": true,
        "message": "Deep backfill started (cutoff → 2020-01-01, restores to 2026-01-01 when done)"
    })))
}

#[derive(Deserialize)]
pub struct RemoveSkippedBody {
    pub url: String,
}

pub async fn remove_skipped_pdf(
    State(state): State<AppState>,
    Json(body): Json<RemoveSkippedBody>,
) -> Result<Json<Value>, AppError> {
    let mut scraper_state = ScraperState::load_from_db(&state.db, &state.config.scraper_state_path).await;
    scraper_state.clear_pdf_failure(&body.url);
    scraper_state
        .save_to_db(&state.db)
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?;
    Ok(Json(json!({ "removed": true, "url": body.url })))
}

// ── Data: Judgments ────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
pub struct DataFilterParams {
    #[serde(default = "default_page")]
    pub page: i64,
    #[serde(default = "default_limit")]
    pub limit: i64,
    /// Free-text search across case number, title, and judge (and lawyers for sittings).
    pub search: Option<String>,
    /// Judgments: exact court name.
    pub court: Option<String>,
    /// Sittings: exact court_division.
    pub division: Option<String>,
    /// Inclusive date range on the record's own date (YYYY-MM-DD).
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    /// "oldest" flips to oldest-first; anything else is newest-first.
    pub sort: Option<String>,
}
fn default_page() -> i64 {
    1
}
fn default_limit() -> i64 {
    50
}

fn parse_date_param(v: &Option<String>, name: &str) -> Result<Option<NaiveDate>, AppError> {
    v.as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d"))
        .transpose()
        .map_err(|_| AppError::BadRequest(format!("Invalid {name}; expected YYYY-MM-DD")))
}

pub async fn list_judgments(
    State(state): State<AppState>,
    Query(params): Query<DataFilterParams>,
) -> Result<Json<Value>, AppError> {
    let date_from = parse_date_param(&params.date_from, "date_from")?;
    let date_to = parse_date_param(&params.date_to, "date_to")?;
    let (judgments, total) = queries::admin_list_judgments(
        &state.db,
        params.page,
        params.limit.min(200),
        params.search.as_deref(),
        params.court.as_deref().filter(|s| !s.is_empty()),
        date_from,
        date_to,
        params.sort.as_deref() == Some("oldest"),
    )
    .await?;
    Ok(Json(json!({ "judgments": judgments, "total": total })))
}

#[derive(Deserialize)]
pub struct UpdateJudgmentBody {
    pub title: Option<String>,
    pub judge_name: Option<String>,
    pub court: Option<String>,
    pub date: Option<String>,
    pub summary_text: Option<String>,
}

pub async fn update_judgment(
    State(state): State<AppState>,
    Path(id): Path<i32>,
    Json(body): Json<UpdateJudgmentBody>,
) -> Result<Json<Value>, AppError> {
    let date: Option<NaiveDate> = body
        .date
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d"))
        .transpose()
        .map_err(|_| AppError::BadRequest("Invalid date format; expected YYYY-MM-DD".into()))?;

    let judgment = queries::admin_update_judgment(
        &state.db,
        id,
        body.title.as_deref(),
        body.judge_name.as_deref(),
        body.court.as_deref(),
        date,
        body.summary_text.as_deref(),
    )
    .await?
    .ok_or(AppError::NotFound)?;

    Ok(Json(json!({ "judgment": judgment })))
}

pub async fn delete_judgment(
    State(state): State<AppState>,
    Extension(caller_id): Extension<i32>,
    Path(id): Path<i32>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let deleted = queries::admin_delete_judgment(&state.db, id).await?;
    if !deleted {
        return Err(AppError::NotFound);
    }
    let _ = queries::log_admin_action(
        &state.db,
        caller_id,
        "JUDGMENT_DELETE",
        Some("judgment"),
        Some(id),
        None,
        get_client_ip(&headers).as_deref(),
    )
    .await;
    Ok(Json(json!({ "deleted": true })))
}

// ── Data: Sittings ─────────────────────────────────────────────────────────

pub async fn list_sittings(
    State(state): State<AppState>,
    Query(params): Query<DataFilterParams>,
) -> Result<Json<Value>, AppError> {
    let date_from = parse_date_param(&params.date_from, "date_from")?;
    let date_to = parse_date_param(&params.date_to, "date_to")?;
    let (sittings, total) = queries::admin_list_sittings(
        &state.db,
        params.page,
        params.limit.min(200),
        params.search.as_deref(),
        params.division.as_deref().filter(|s| !s.is_empty()),
        date_from,
        date_to,
        params.sort.as_deref() == Some("oldest"),
    )
    .await?;
    Ok(Json(json!({ "sittings": sittings, "total": total })))
}

#[derive(Deserialize)]
pub struct UpdateSittingBody {
    pub title: Option<String>,
    pub judge_name: Option<String>,
    pub event_date: Option<String>,
    pub event_time: Option<String>,
}

pub async fn update_sitting(
    State(state): State<AppState>,
    Path(id): Path<i32>,
    Json(body): Json<UpdateSittingBody>,
) -> Result<Json<Value>, AppError> {
    let event_date: Option<NaiveDate> = body
        .event_date
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d"))
        .transpose()
        .map_err(|_| AppError::BadRequest("Invalid date format".into()))?;

    let event_time: Option<NaiveTime> = body
        .event_time
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| {
            NaiveTime::parse_from_str(s, "%H:%M:%S")
                .or_else(|_| NaiveTime::parse_from_str(s, "%H:%M"))
        })
        .transpose()
        .map_err(|_| {
            AppError::BadRequest("Invalid time format; expected HH:MM or HH:MM:SS".into())
        })?;

    let sitting = queries::admin_update_sitting(
        &state.db,
        id,
        body.title.as_deref(),
        body.judge_name.as_deref(),
        event_date,
        event_time,
    )
    .await?
    .ok_or(AppError::NotFound)?;

    Ok(Json(json!({ "sitting": sitting })))
}

pub async fn delete_sitting(
    State(state): State<AppState>,
    Extension(caller_id): Extension<i32>,
    Path(id): Path<i32>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let deleted = queries::admin_delete_sitting(&state.db, id).await?;
    if !deleted {
        return Err(AppError::NotFound);
    }
    let _ = queries::log_admin_action(
        &state.db,
        caller_id,
        "SITTING_DELETE",
        Some("sitting"),
        Some(id),
        None,
        get_client_ip(&headers).as_deref(),
    )
    .await;
    Ok(Json(json!({ "deleted": true })))
}

// ── Logs ───────────────────────────────────────────────────────────────────

pub async fn get_activity_log(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = queries::admin_recent_activity(&state.db, 100).await?;
    Ok(Json(json!({ "activity": rows })))
}

#[derive(Deserialize, Default)]
pub struct LogFilterParams {
    #[serde(default = "default_page")]
    pub page: i64,
    #[serde(default = "default_limit")]
    pub limit: i64,
    pub from: Option<String>,
    pub to: Option<String>,
    pub admin_user_id: Option<i32>,
    pub action: Option<String>,
}

pub async fn get_admin_logs(
    State(state): State<AppState>,
    Query(params): Query<LogFilterParams>,
) -> Result<Json<Value>, AppError> {
    let filter = queries::AdminLogFilter {
        page: params.page,
        limit: params.limit.min(200),
        from: params.from.as_deref(),
        to: params.to.as_deref(),
        admin_user_id: params.admin_user_id,
        action: params.action.as_deref(),
    };
    let (logs, total) = queries::admin_get_logs(&state.db, filter).await?;
    Ok(Json(json!({ "logs": logs, "total": total, "page": params.page, "limit": params.limit.min(200) })))
}

// ── Scraper: Skip PDF permanently ─────────────────────────────────────────

pub async fn skip_pdf(
    State(state): State<AppState>,
    Json(body): Json<RemoveSkippedBody>,
) -> Result<Json<Value>, AppError> {
    let mut scraper_state = ScraperState::load_from_db(&state.db, &state.config.scraper_state_path).await;
    scraper_state.skip_pdf_permanently(&body.url);
    scraper_state
        .save_to_db(&state.db)
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?;
    Ok(Json(json!({ "skipped": true, "url": body.url })))
}

// ── Data: Create Judgment ──────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct CreateJudgmentBody {
    pub case_number: String,
    pub title: Option<String>,
    pub judge_name: Option<String>,
    pub court: Option<String>,
    pub date: Option<String>,
    pub pdf_url: Option<String>,
    pub summary_text: Option<String>,
}

pub async fn create_judgment(
    State(state): State<AppState>,
    Json(body): Json<CreateJudgmentBody>,
) -> Result<Json<Value>, AppError> {
    if body.case_number.trim().is_empty() {
        return Err(AppError::BadRequest("case_number is required".into()));
    }
    let date: Option<NaiveDate> = body
        .date
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d"))
        .transpose()
        .map_err(|_| AppError::BadRequest("Invalid date; expected YYYY-MM-DD".into()))?;
    let judgment = queries::admin_create_judgment(
        &state.db,
        &body.case_number,
        body.title.as_deref(),
        body.judge_name.as_deref(),
        body.court.as_deref(),
        date,
        body.pdf_url.as_deref(),
        body.summary_text.as_deref(),
    )
    .await?;
    Ok(Json(json!({ "judgment": judgment })))
}

// ── Data: Create Sitting ───────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct CreateSittingBody {
    pub case_number: Option<String>,
    pub title: Option<String>,
    pub judge_name: Option<String>,
    pub court_division: Option<String>,
    pub event_type: Option<String>,
    pub event_date: Option<String>,
    pub event_time: Option<String>,
    pub lawyers: Option<String>,
    pub pdf_source_url: Option<String>,
}

pub async fn create_sitting(
    State(state): State<AppState>,
    Json(body): Json<CreateSittingBody>,
) -> Result<Json<Value>, AppError> {
    let event_date: Option<NaiveDate> = body
        .event_date
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d"))
        .transpose()
        .map_err(|_| AppError::BadRequest("Invalid date format".into()))?;
    let event_time: Option<NaiveTime> = body
        .event_time
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| {
            NaiveTime::parse_from_str(s, "%H:%M:%S")
                .or_else(|_| NaiveTime::parse_from_str(s, "%H:%M"))
        })
        .transpose()
        .map_err(|_| AppError::BadRequest("Invalid time; expected HH:MM or HH:MM:SS".into()))?;
    let sitting = queries::admin_create_sitting(
        &state.db,
        body.case_number.as_deref(),
        body.title.as_deref(),
        body.judge_name.as_deref(),
        body.court_division.as_deref(),
        body.event_type.as_deref(),
        event_date,
        event_time,
        body.lawyers.as_deref(),
        body.pdf_source_url.as_deref(),
    )
    .await?;
    Ok(Json(json!({ "sitting": sitting })))
}

// ── Announce ───────────────────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct AnnounceBody {
    pub title: String,
    pub message: String,
    pub promo: Option<bool>,
    /// Optional banner image for the email (public https URL).
    pub image_url: Option<String>,
}

pub async fn announce(
    State(state): State<AppState>,
    Json(body): Json<AnnounceBody>,
) -> Result<Json<Value>, AppError> {
    if body.title.trim().is_empty() {
        return Err(AppError::BadRequest("Title is required".into()));
    }
    if body.message.trim().is_empty() {
        return Err(AppError::BadRequest("Message is required".into()));
    }
    // Validate before anything is sent so a bad link can't half-deliver.
    let image_url = crate::api::promos::clean_image_url(body.image_url.as_deref())?;
    let user_count = queries::admin_announce(&state.db, &body.title, &body.message).await?;
    if body.promo.unwrap_or(false) {
        if let Some(api_key) = state.config.resend_api_key.clone() {
            let pool = state.db.clone();
            let subject = body.title.clone();
            let message = body.message.clone();
            tokio::spawn(async move {
                send_broadcast(&pool, &api_key, &subject, &message, image_url.as_deref()).await;
            });
        } else {
            tracing::warn!("[Broadcast] RESEND_API_KEY not set — email broadcast skipped (in-app notifications were still sent)");
        }
    }
    Ok(Json(json!({ "sent": true, "user_count": user_count })))
}

async fn send_broadcast(
    pool: &PgPool,
    api_key: &str,
    subject: &str,
    message: &str,
    image_url: Option<&str>,
) {
    let emails = match queries::get_all_verified_emails(pool).await {
        Ok(e) => e,
        Err(err) => {
            tracing::error!("[Broadcast] Failed to fetch user emails: {err}");
            return;
        }
    };

    let total = emails.len();
    tracing::info!("[Broadcast] Starting email broadcast '{subject}' → {total} verified recipients");

    if total == 0 {
        tracing::warn!("[Broadcast] No verified users found — nothing to send");
        return;
    }

    let html = format_broadcast_html(subject, message, image_url);
    let client = reqwest::Client::new();
    let mut sent: i32 = 0;

    for (i, chunk) in emails.chunks(50).enumerate() {
        if i > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        for email in chunk {
            match notif_email::send_email(
                &client,
                api_key,
                notif_email::EmailSender::Alerts,
                email,
                subject,
                &html,
            )
            .await
            {
                Ok(()) => sent += 1,
                Err(e) => tracing::error!("[Broadcast] Failed to send to {email}: {e}"),
            }
        }
    }

    match queries::log_broadcast_email(pool, subject, &html, sent).await {
        Ok(id) => tracing::info!("[Broadcast] Logged as broadcast_emails.id={id}"),
        Err(e) => tracing::error!("[Broadcast] Failed to log broadcast: {e}"),
    }

    tracing::info!("[Broadcast] Done — {sent}/{total} emails delivered");
}

fn format_broadcast_html(title: &str, message: &str, image_url: Option<&str>) -> String {
    use crate::notifications::email;
    let app_url = email::app_url();
    // Escaped here; newlines in the admin's message become line breaks.
    let message_html = html_escape(message).replace('\n', "<br>");
    email::render_with_image(
        title,
        email::Accent::Green,
        image_url,
        &email::p(&message_html),
        &[],
        Some(("Visit CourtWatch JA", &app_url)),
        Some("You're receiving this because you registered at courtwatchjamaica.com."),
    )
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// ── Maintenance mode ───────────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct MaintenanceBody {
    pub enabled: bool,
}

pub async fn toggle_maintenance(
    State(state): State<AppState>,
    Json(body): Json<MaintenanceBody>,
) -> Result<Json<Value>, AppError> {
    use std::sync::atomic::Ordering;
    state.maintenance_mode.store(body.enabled, Ordering::SeqCst);
    tracing::info!("[Admin] Maintenance mode → {}", body.enabled);
    Ok(Json(json!({ "maintenance_mode": body.enabled })))
}

// ── Dashboard Stats ────────────────────────────────────────────────────────

pub async fn get_admin_stats(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let stats = queries::admin_get_dashboard_stats(&state.db).await?;
    let weeks = queries::admin_users_per_week(&state.db).await?;
    let days = queries::admin_emails_per_day(&state.db).await?;
    Ok(Json(json!({
        "user_count": stats.user_count,
        "active_trackers": stats.active_trackers,
        "emails_sent_this_month": stats.emails_sent_this_month,
        "upcoming_sittings": stats.upcoming_sittings,
        "pending_notifications": stats.pending_notifications,
        "last_scrape_at": stats.last_scrape_at,
        "judgment_count": stats.judgment_count,
        "sittings_count": stats.sittings_count,
        "users_per_week": weeks,
        "emails_per_day": days,
    })))
}

// ── Users: filtered + paginated ────────────────────────────────────────────

#[derive(Deserialize, Default)]
pub struct UserFilterParams {
    pub q: Option<String>,
    pub role: Option<String>,
    /// "verified" / "unverified" — anything else means no filter.
    pub verified: Option<String>,
    /// "newest" (default) | "oldest" | "cases" | "email"
    pub sort: Option<String>,
    #[serde(default = "default_page")]
    pub page: i64,
    #[serde(default = "default_limit_20")]
    pub limit: i64,
}
fn default_limit_20() -> i64 {
    20
}

pub async fn list_users_filtered(
    State(state): State<AppState>,
    Query(params): Query<UserFilterParams>,
) -> Result<Json<Value>, AppError> {
    let verified = match params.verified.as_deref() {
        Some("verified") => Some(true),
        Some("unverified") => Some(false),
        _ => None,
    };
    let (users, total) = queries::admin_list_users_filtered(
        &state.db,
        params.q.as_deref(),
        params.role.as_deref().filter(|s| !s.is_empty()),
        verified,
        queries::UserSort::from_param(params.sort.as_deref()),
        params.page,
        params.limit.min(100),
    )
    .await?;
    Ok(Json(json!({ "users": users, "total": total, "page": params.page, "limit": params.limit.min(100) })))
}

pub async fn get_user_detail(
    State(state): State<AppState>,
    Path(user_id): Path<i32>,
) -> Result<Json<Value>, AppError> {
    let detail = queries::admin_get_user_detail(&state.db, user_id)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(json!({ "user": detail })))
}

// ── Upload PDF (stub — OCR hookup pending) ─────────────────────────────────

#[derive(Deserialize)]
pub struct UploadPdfBody {
    pub filename: String,
    pub content: String,  // base64-encoded PDF bytes
    pub doc_type: String, // "judgment" | "court_list"
    pub court: String,
}

pub async fn upload_pdf(
    State(_state): State<AppState>,
    Json(_body): Json<UploadPdfBody>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(json!({
        "extracted": 0,
        "message": "Upload received. Processing will run on next scheduled scrape."
    })))
}

// ── Database backup ────────────────────────────────────────────────────────

const BACKUP_RATE_LIMIT_KEY: &str = "backup_last_request_at";
const BACKUP_RATE_LIMIT_SECS: i64 = 900; // 15 minutes

pub async fn download_backup(
    State(state): State<AppState>,
    Extension(admin_id): Extension<i32>,
    req_headers: HeaderMap,
) -> Result<axum::response::Response, AppError> {
    // ── Rate limit: once per 15 minutes ──────────────────────────────────
    if let Ok(Some(last_str)) =
        queries::get_system_config(&state.db, BACKUP_RATE_LIMIT_KEY).await
    {
        if let Ok(last_dt) =
            chrono::NaiveDateTime::parse_from_str(&last_str, "%Y-%m-%dT%H:%M:%S")
        {
            let elapsed = (chrono::Utc::now().naive_utc() - last_dt).num_seconds();
            if elapsed < BACKUP_RATE_LIMIT_SECS {
                let retry_after = BACKUP_RATE_LIMIT_SECS - elapsed;
                let mut res = (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({
                        "error": "Backup rate-limited",
                        "retry_after_secs": retry_after
                    })),
                )
                    .into_response();
                res.headers_mut()
                    .insert("retry-after", retry_after.to_string().parse().unwrap());
                return Ok(res);
            }
        }
    }

    // Record this request immediately so parallel requests are also blocked.
    let _ = queries::set_system_config(
        &state.db,
        BACKUP_RATE_LIMIT_KEY,
        &chrono::Utc::now().naive_utc().format("%Y-%m-%dT%H:%M:%S").to_string(),
    )
    .await;

    // ── Generate the SQL dump ─────────────────────────────────────────────
    let sql =
        build_sql_backup(&state.db)
            .await
            .map_err(|e| AppError::Internal(format!("Backup generation failed: {e}")))?;

    // ── Update the staleness indicator used by the overview page ─────────
    let date_str = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    let _ = queries::set_system_config(&state.db, "backup_last_date", &date_str).await;

    // ── Audit log ─────────────────────────────────────────────────────────
    let _ = queries::log_admin_action(
        &state.db,
        admin_id,
        "DB_BACKUP_DOWNLOAD",
        None,
        None,
        Some(json!({ "size_bytes": sql.len() })),
        get_client_ip(&req_headers).as_deref(),
    )
    .await;

    let filename = format!(
        "courtwatch_backup_{}.sql",
        chrono::Utc::now().format("%Y-%m-%d_%H%M%S")
    );

    let mut res = (StatusCode::OK, sql).into_response();
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    res.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=\"{filename}\"")
            .parse::<HeaderValue>()
            .unwrap(),
    );
    Ok(res)
}

// ── SQL dump generation ────────────────────────────────────────────────────

async fn build_sql_backup(pool: &PgPool) -> anyhow::Result<String> {
    use std::fmt::Write as FmtWrite;

    let now = chrono::Utc::now();
    let mut out = String::with_capacity(1024 * 1024); // 1 MB initial capacity

    // ── Header ────────────────────────────────────────────────────────────
    writeln!(out, "-- CourtWatch JA — Database Backup")?;
    writeln!(out, "-- Generated : {}", now.format("%Y-%m-%d %H:%M:%S UTC"))?;
    writeln!(out)?;
    writeln!(out, "-- RESTORE (incremental — skips rows that already exist):")?;
    writeln!(out, "--   psql \"$DATABASE_URL\" < backup.sql")?;
    writeln!(out)?;
    writeln!(out, "-- RESTORE (full replace — add TRUNCATE block first):")?;
    writeln!(out, "--   Uncomment the TRUNCATE lines below, then run psql.")?;
    writeln!(out)?;
    writeln!(out, "BEGIN;")?;
    writeln!(out, "SET session_replication_role = 'replica'; -- skip FK checks during restore")?;
    writeln!(out)?;
    writeln!(out, "-- Uncomment for full-replace restore (wipes all data):")?;

    // ── Discover tables ───────────────────────────────────────────────────
    let tables: Vec<(String,)> = sqlx::query_as(
        "SELECT table_name
         FROM information_schema.tables
         WHERE table_schema = 'public'
           AND table_type   = 'BASE TABLE'
           AND table_name NOT IN ('_sqlx_migrations', 'verification_tokens')
         ORDER BY table_name",
    )
    .fetch_all(pool)
    .await?;

    // Emit a commented-out TRUNCATE for all tables (users can uncomment it).
    let table_list = tables
        .iter()
        .map(|(t,)| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(", ");
    writeln!(out, "-- TRUNCATE {table_list} RESTART IDENTITY CASCADE;")?;
    writeln!(out)?;

    // ── Dump each table ───────────────────────────────────────────────────
    for (table_name,) in &tables {
        dump_table(&mut out, pool, table_name).await?;
    }

    // ── Reset sequences ───────────────────────────────────────────────────
    let seq_cols: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT table_name, column_name, column_default
         FROM information_schema.columns
         WHERE table_schema  = 'public'
           AND column_default LIKE 'nextval%'",
    )
    .fetch_all(pool)
    .await?;

    if !seq_cols.is_empty() {
        writeln!(out)?;
        writeln!(out, "-- Reset sequences to current max so future inserts don't collide")?;
        for (table, col, default) in &seq_cols {
            if let Some(seq) = extract_seq_name(default) {
                writeln!(
                    out,
                    "SELECT setval('{seq}', COALESCE((SELECT MAX(\"{col}\") FROM \"{table}\"), 0) + 1, false);"
                )?;
            }
        }
    }

    writeln!(out)?;
    writeln!(out, "SET session_replication_role = 'origin';")?;
    writeln!(out, "COMMIT;")?;

    Ok(out)
}

async fn dump_table(out: &mut String, pool: &PgPool, table_name: &str) -> anyhow::Result<()> {
    use std::fmt::Write as FmtWrite;

    // Ordered column list from schema
    let columns: Vec<(String,)> = sqlx::query_as(
        "SELECT column_name
         FROM information_schema.columns
         WHERE table_schema = 'public' AND table_name = $1
         ORDER BY ordinal_position",
    )
    .bind(table_name)
    .fetch_all(pool)
    .await?;

    if columns.is_empty() {
        return Ok(());
    }

    let col_names: Vec<String> = columns.into_iter().map(|(c,)| c).collect();

    // Pick a stable ORDER BY column: prefer id, then first column
    let order_col = if col_names.iter().any(|c| c == "id") {
        "id"
    } else {
        col_names[0].as_str()
    };

    let cols_select = col_names
        .iter()
        .map(|c| format!("\"{c}\""))
        .collect::<Vec<_>>()
        .join(", ");

    // row_to_json handles all Postgres type → JSON serialization for us
    let query = format!(
        "SELECT row_to_json(row)::text \
         FROM (SELECT {cols_select} FROM \"{table_name}\" ORDER BY \"{order_col}\") row"
    );

    let rows: Vec<(String,)> = sqlx::query_as(&query).fetch_all(pool).await?;

    writeln!(out)?;
    writeln!(out, "-- {table_name} ({} row(s))", rows.len())?;

    if rows.is_empty() {
        return Ok(());
    }

    let col_list = col_names
        .iter()
        .map(|c| format!("\"{c}\""))
        .collect::<Vec<_>>()
        .join(", ");

    for (json_str,) in &rows {
        let val: serde_json::Value = serde_json::from_str(json_str)
            .map_err(|e| anyhow::anyhow!("row_to_json parse error in {table_name}: {e}"))?;

        let obj = val
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("expected JSON object for table {table_name}"))?;

        let values = col_names
            .iter()
            .map(|c| json_val_to_sql(obj.get(c.as_str())))
            .collect::<Vec<_>>()
            .join(", ");

        writeln!(
            out,
            "INSERT INTO \"{table_name}\" ({col_list}) VALUES ({values}) ON CONFLICT DO NOTHING;"
        )?;
    }

    Ok(())
}

/// Convert a serde_json Value coming out of `row_to_json` to a SQL literal.
fn json_val_to_sql(val: Option<&serde_json::Value>) -> String {
    match val {
        None | Some(serde_json::Value::Null) => "NULL".to_string(),
        Some(serde_json::Value::Bool(b)) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        Some(serde_json::Value::String(s)) => {
            // Escape embedded single quotes by doubling them (standard SQL)
            format!("'{}'", s.replace('\'', "''"))
        }
        Some(serde_json::Value::Array(arr)) => {
            // Postgres text[] — row_to_json emits text arrays as JSON arrays
            if arr.is_empty() {
                "ARRAY[]::text[]".to_string()
            } else {
                let elems = arr
                    .iter()
                    .map(|v| json_val_to_sql(Some(v)))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("ARRAY[{elems}]")
            }
        }
        Some(obj @ serde_json::Value::Object(_)) => {
            // JSONB column — embed as a quoted JSON literal with ::jsonb cast
            format!("'{}'::jsonb", obj.to_string().replace('\'', "''"))
        }
    }
}

/// Extract the sequence name from a `column_default` value like
/// `nextval('users_id_seq'::regclass)`.
fn extract_seq_name(default_val: &str) -> Option<String> {
    let start = default_val.find('\'')? + 1;
    let rest = &default_val[start..];
    let end = rest.find('\'')?;
    Some(rest[..end].to_string())
}

// ── Health dashboard ───────────────────────────────────────────────────────

pub async fn scraper_health(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let sources = queries::scraper_health(&state.db, state.config.parish_court_enabled).await;
    Ok(Json(json!({ "sources": sources })))
}

pub async fn email_stats(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let stats = queries::email_stats(&state.db).await?;
    Ok(Json(json!({ "stats": stats })))
}

pub async fn data_quality(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    async fn scalar(pool: &PgPool, sql: &str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(pool).await.unwrap_or(0)
    }
    let db = &state.db;
    let sittings_missing_case_number = scalar(
        db,
        "SELECT COUNT(*) FROM court_sittings WHERE case_number IS NULL OR TRIM(case_number) = ''",
    )
    .await;
    let sittings_missing_date =
        scalar(db, "SELECT COUNT(*) FROM court_sittings WHERE event_date IS NULL").await;
    let judgments_missing_pdf = scalar(
        db,
        "SELECT COUNT(*) FROM judgments WHERE pdf_url IS NULL AND local_pdf_path IS NULL",
    )
    .await;
    let judgments_missing_judge =
        scalar(db, "SELECT COUNT(*) FROM judgments WHERE judge_name IS NULL").await;
    let duplicate_judgment_numbers = scalar(
        db,
        "SELECT COUNT(*) FROM (
             SELECT case_number FROM judgments
             GROUP BY case_number HAVING COUNT(*) > 1
         ) dupes",
    )
    .await;
    let unverified_users_stuck = scalar(
        db,
        "SELECT COUNT(*) FROM users
         WHERE NOT email_verified AND created_at < NOW() - INTERVAL '7 days'",
    )
    .await;

    Ok(Json(json!({
        "checks": [
            { "key": "sittings_missing_case_number", "label": "Sittings without a case number", "count": sittings_missing_case_number },
            { "key": "sittings_missing_date", "label": "Sittings without a date", "count": sittings_missing_date },
            { "key": "judgments_missing_pdf", "label": "Judgments with no PDF", "count": judgments_missing_pdf },
            { "key": "judgments_missing_judge", "label": "Judgments with no judge name", "count": judgments_missing_judge },
            { "key": "duplicate_judgment_numbers", "label": "Duplicate judgment case numbers", "count": duplicate_judgment_numbers },
            { "key": "unverified_users_stuck", "label": "Users unverified for 7+ days", "count": unverified_users_stuck },
        ]
    })))
}

// ── Notification debugger ──────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct DebugNotifParams {
    pub email: String,
    pub case_number: Option<String>,
}

pub async fn debug_notifications(
    State(state): State<AppState>,
    Query(params): Query<DebugNotifParams>,
) -> Result<Json<Value>, AppError> {
    let db = &state.db;
    let email = params.email.trim();
    if email.is_empty() {
        return Err(AppError::BadRequest("email is required".into()));
    }

    let user: Option<(i32, String, bool, chrono::NaiveDateTime)> = sqlx::query_as(
        "SELECT id, role, email_verified, created_at FROM users WHERE LOWER(email) = LOWER($1)",
    )
    .bind(email)
    .fetch_optional(db)
    .await?;

    let Some((user_id, role, verified, created_at)) = user else {
        return Ok(Json(json!({ "found": false })));
    };

    let case_filter = params
        .case_number
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Tracked rows with resolved case numbers and per-case settings.
    #[derive(sqlx::FromRow, Serialize)]
    struct TrackedRow {
        id: i32,
        case_type: String,
        case_id: Option<i32>,
        case_number: Option<String>,
        resolved_case_number: Option<String>,
        created_at: chrono::NaiveDateTime,
        notify_immediately: Option<bool>,
        notify_day_before: Option<bool>,
        notify_morning_of: Option<bool>,
    }
    let tracked: Vec<TrackedRow> = sqlx::query_as(
        "SELECT uc.id, uc.case_type, uc.case_id, uc.case_number,
                COALESCE(uc.case_number, j.case_number, cs.case_number) AS resolved_case_number,
                uc.created_at,
                ucs.notify_immediately, ucs.notify_day_before, ucs.notify_morning_of
         FROM user_cases uc
         LEFT JOIN judgments j ON j.id = uc.case_id AND uc.case_type = 'judgment'
         LEFT JOIN court_sittings cs ON cs.id = uc.case_id AND uc.case_type = 'sitting'
         LEFT JOIN user_case_settings ucs ON ucs.user_case_id = uc.id
         WHERE uc.user_id = $1
           AND ($2::TEXT IS NULL
                OR COALESCE(uc.case_number, j.case_number, cs.case_number) ILIKE '%' || $2 || '%')
         ORDER BY uc.created_at DESC",
    )
    .bind(user_id)
    .bind(case_filter)
    .fetch_all(db)
    .await?;

    // Sittings & judgment on record for the case number (what SHOULD trigger alerts).
    #[derive(sqlx::FromRow, Serialize)]
    struct SittingRow {
        id: i32,
        case_number: Option<String>,
        event_date: Option<NaiveDate>,
        event_type: Option<String>,
        court_division: Option<String>,
    }
    let matching_sittings: Vec<SittingRow> = match case_filter {
        Some(num) => sqlx::query_as(
            "SELECT id, case_number, event_date, event_type, court_division
             FROM court_sittings WHERE case_number ILIKE '%' || $1 || '%'
             ORDER BY event_date DESC NULLS LAST LIMIT 25",
        )
        .bind(num)
        .fetch_all(db)
        .await?,
        None => Vec::new(),
    };

    #[derive(sqlx::FromRow, Serialize)]
    struct JudgmentRow {
        id: i32,
        case_number: String,
        title: Option<String>,
        date: Option<NaiveDate>,
    }
    let matching_judgments: Vec<JudgmentRow> = match case_filter {
        Some(num) => sqlx::query_as(
            "SELECT id, case_number, title, date FROM judgments
             WHERE case_number ILIKE '%' || $1 || '%' LIMIT 10",
        )
        .bind(num)
        .fetch_all(db)
        .await?,
        None => Vec::new(),
    };

    // Notifications actually recorded for this user (newest first).
    #[derive(sqlx::FromRow, Serialize)]
    struct NotifRow {
        id: i32,
        #[sqlx(rename = "type")]
        #[serde(rename = "type")]
        notif_type: Option<String>,
        case_id: Option<i32>,
        resolved_case_number: Option<String>,
        sent_at: Option<chrono::NaiveDateTime>,
        emailed_at: Option<chrono::NaiveDateTime>,
        read_at: Option<chrono::NaiveDateTime>,
    }
    let notifications: Vec<NotifRow> = sqlx::query_as(
        "SELECT n.id, n.type, n.case_id,
                COALESCE(cs.case_number, j.case_number) AS resolved_case_number,
                n.sent_at, n.emailed_at, n.read_at
         FROM notifications n
         LEFT JOIN court_sittings cs ON cs.id = n.case_id
         LEFT JOIN judgments j ON j.id = n.case_id
         WHERE n.user_id = $1
           AND ($2::TEXT IS NULL
                OR COALESCE(cs.case_number, j.case_number) ILIKE '%' || $2 || '%')
         ORDER BY n.sent_at DESC
         LIMIT 30",
    )
    .bind(user_id)
    .bind(case_filter)
    .fetch_all(db)
    .await?;

    Ok(Json(json!({
        "found": true,
        "user": {
            "id": user_id,
            "email": email,
            "role": role,
            "email_verified": verified,
            "created_at": created_at,
        },
        "tracked": tracked,
        "matching_sittings": matching_sittings,
        "matching_judgments": matching_judgments,
        "notifications": notifications,
    })))
}

// ── Bulk delete ────────────────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct BulkDeleteBody {
    pub ids: Vec<i32>,
}

pub async fn bulk_delete_judgments(
    State(state): State<AppState>,
    Extension(caller_id): Extension<i32>,
    headers: HeaderMap,
    Json(body): Json<BulkDeleteBody>,
) -> Result<Json<Value>, AppError> {
    if body.ids.is_empty() || body.ids.len() > 500 {
        return Err(AppError::BadRequest("ids must contain 1–500 entries".into()));
    }
    let deleted = sqlx::query("DELETE FROM judgments WHERE id = ANY($1)")
        .bind(&body.ids)
        .execute(&state.db)
        .await?
        .rows_affected();
    let _ = queries::log_admin_action(
        &state.db,
        caller_id,
        "JUDGMENT_BULK_DELETE",
        Some("judgment"),
        None,
        Some(json!({ "deleted": deleted })),
        get_client_ip(&headers).as_deref(),
    )
    .await;
    Ok(Json(json!({ "deleted": deleted })))
}

pub async fn bulk_delete_sittings(
    State(state): State<AppState>,
    Extension(caller_id): Extension<i32>,
    headers: HeaderMap,
    Json(body): Json<BulkDeleteBody>,
) -> Result<Json<Value>, AppError> {
    if body.ids.is_empty() || body.ids.len() > 500 {
        return Err(AppError::BadRequest("ids must contain 1–500 entries".into()));
    }
    let deleted = sqlx::query("DELETE FROM court_sittings WHERE id = ANY($1)")
        .bind(&body.ids)
        .execute(&state.db)
        .await?
        .rows_affected();
    let _ = queries::log_admin_action(
        &state.db,
        caller_id,
        "SITTING_BULK_DELETE",
        Some("sitting"),
        None,
        Some(json!({ "deleted": deleted })),
        get_client_ip(&headers).as_deref(),
    )
    .await;
    Ok(Json(json!({ "deleted": deleted })))
}
