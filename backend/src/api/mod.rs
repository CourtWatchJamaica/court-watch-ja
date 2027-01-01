pub mod admin;
pub mod auth;
pub mod court_sittings;
pub mod court_stats;
pub mod docket;
pub mod errors;
pub mod judge_connections;
pub mod judgments;
pub mod judges;
pub mod maintenance;
pub mod news;
pub mod notifications;
pub mod parish_cases;
pub mod pdf;
pub mod promos;
pub mod public;
pub mod service_alert;
pub mod tracking;

pub fn court_slug_to_name(slug: &str) -> &'static str {
    if slug.eq_ignore_ascii_case("court-of-appeal")
        || slug.eq_ignore_ascii_case("court of appeal")
    {
        "Court of Appeal"
    } else if slug.eq_ignore_ascii_case("parish-court")
        || slug.eq_ignore_ascii_case("parish court")
    {
        "Parish Court"
    } else {
        "Supreme Court"
    }
}

use axum::{
    middleware,
    routing::{delete, get, post, put},
    Router,
};

use crate::{
    middleware::auth::{
        require_admin, require_auth, require_parish_court_enabled, require_super_admin,
    },
    AppState,
};

pub fn router(state: AppState) -> Router {
    // ── Public ────────────────────────────────────────────────────────────
    let public = Router::new()
        .route("/api/auth/signup", post(auth::signup))
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/oauth", post(auth::oauth_login))
        .route("/api/auth/verify-email", post(auth::verify_email))
        .route("/api/auth/confirm-password-change", post(auth::confirm_password_change))
        .route("/api/auth/forgot-password", post(auth::forgot_password))
        .route("/api/auth/reset-password", post(auth::reset_password))
        .route("/api/maintenance/status", get(maintenance::status))
        .route("/api/pdf/judgment/:id", get(pdf::judgment_pdf))
        .route("/api/pdf/sitting/:id", get(pdf::sitting_pdf))
        .route("/api/public/preview", get(public::get_preview))
        .route("/api/public/case-history/*case_number", get(public::get_case_history))
        .route("/api/promo/active", get(promos::get_active_promo))
        .route("/api/service-alert", get(service_alert::get_service_alert));

    // ── Parish Court listings ─────────────────────────────────────────────
    // These carry names and charges of accused people.  The layer added last
    // runs first: 404 for everyone while PARISH_COURT_ENABLED is off, and a
    // login is required when it is on.
    let parish = Router::new()
        .route("/api/parish-cases", get(parish_cases::list_parish_cases))
        .route("/api/parish-cases/export", get(parish_cases::export_parish_cases_csv))
        .route("/api/parish-cases/analytics", get(parish_cases::parish_analytics))
        .route("/api/parish-cases/:id", get(parish_cases::get_parish_case_by_id))
        .route("/api/parish-summary", get(parish_cases::parish_summary))
        .layer(middleware::from_fn_with_state(state.clone(), require_auth))
        .layer(middleware::from_fn_with_state(state.clone(), require_parish_court_enabled));

    // ── Protected (any authenticated user) ───────────────────────────────
    let protected = Router::new()
        .route("/api/auth/me", get(auth::me))
        .route("/api/user/profile", put(auth::update_profile))
        .route("/api/user/account", delete(auth::delete_own_account))
        .route("/api/auth/request-password-change", post(auth::request_password_change))
        .route("/api/judgments", get(judgments::list_judgments))
        .route("/api/judgments/:id", get(judgments::get_judgment))
        .route("/api/judgments/:id/original-pdf", get(judgments::get_original_pdf_url))
        .route("/api/judges", get(judges::list_judges))
        .route("/api/judges/autocomplete", get(judges::autocomplete_judges))
        .route("/api/judges/:id", get(judges::get_judge))
        .route("/api/judge-connections", get(judge_connections::list_judge_connections))
        .route("/api/docket", get(docket::get_docket_list))
        .route("/api/docket/*case_number", get(docket::get_docket_detail))
        .route("/api/user/cases", get(tracking::get_user_cases))
        .route("/api/user/cases", post(tracking::add_user_case))
        .route("/api/user/cases/:case_id", delete(tracking::remove_user_case))
        .route("/api/user/cases/row/:row_id", delete(tracking::remove_user_case_by_row))
        .route("/api/user/cases/:row_id/settings", put(tracking::update_case_settings))
        .route("/api/legal-news", get(news::list_news))
        .route("/api/case-lookup", get(judgments::case_lookup))
        .route("/api/notifications", get(notifications::get_notifications))
        .route("/api/notifications/unread-count", get(notifications::get_unread_count))
        .route("/api/notifications/mark-read", post(notifications::mark_all_read))
        .route("/api/notifications/:id/mark-read", post(notifications::mark_one_read))
        .route("/api/notifications/:id", delete(notifications::archive_notification))
        .route(
            "/api/user/preferences",
            get(notifications::get_preferences).put(notifications::update_preferences),
        )
        .route("/api/court-sittings", get(court_sittings::list_sittings))
        .route("/api/court-sittings/today", get(court_sittings::today_sittings))
        .route("/api/court-sittings/:id", get(court_sittings::get_sitting))
        .route("/api/court-stats", get(court_stats::get_court_stats))
        .route("/api/promo/dismiss", post(promos::dismiss_promo))
        .layer(middleware::from_fn_with_state(state.clone(), require_auth));

    // ── Admin (admin + super_admin) ───────────────────────────────────────
    // Layers run outermost-first: require_auth decodes JWT & inserts Claims,
    // then require_admin checks the role.
    let admin_routes = Router::new()
        .route("/api/admin/users", get(admin::list_users_filtered))
        .route("/api/admin/users/:id/detail", get(admin::get_user_detail))
        .route("/api/admin/stats", get(admin::get_admin_stats))
        .route("/api/admin/logs/audit", get(admin::get_admin_logs))
        .route("/api/admin/config", get(admin::get_config))
        .route("/api/admin/config/:key", put(admin::set_config))
        .route("/api/admin/scraper/state", get(admin::get_scraper_state))
        .route("/api/admin/scraper/health", get(admin::scraper_health))
        .route("/api/admin/email-stats", get(admin::email_stats))
        .route("/api/admin/data-quality", get(admin::data_quality))
        .route("/api/admin/debug/notifications", get(admin::debug_notifications))
        .route("/api/admin/data/judgments/bulk-delete", post(admin::bulk_delete_judgments))
        .route("/api/admin/data/sittings/bulk-delete", post(admin::bulk_delete_sittings))
        .route("/api/admin/scraper/trigger", post(admin::trigger_scraper))
        .route("/api/admin/notifications/run", post(admin::run_notifications_now))
        .route("/api/admin/deep-scrape", post(admin::deep_scrape))
        .route("/api/admin/scraper/skipped", delete(admin::remove_skipped_pdf))
        .route("/api/admin/scraper/skip", post(admin::skip_pdf))
        .route("/api/admin/data/judgments", get(admin::list_judgments))
        .route("/api/admin/data/judgments", post(admin::create_judgment))
        .route("/api/admin/data/judgments/:id", put(admin::update_judgment))
        .route("/api/admin/data/judgments/:id", delete(admin::delete_judgment))
        .route("/api/admin/data/sittings", get(admin::list_sittings))
        .route("/api/admin/data/sittings", post(admin::create_sitting))
        .route("/api/admin/data/sittings/:id", put(admin::update_sitting))
        .route("/api/admin/data/sittings/:id", delete(admin::delete_sitting))
        // Work while PARISH_COURT_ENABLED is off, so removal requests can be
        // handled before the listings are ever shown again.
        .route("/api/admin/parish-listings", get(parish_cases::admin_search_listings))
        .route("/api/admin/parish-listings/:id/hide", post(parish_cases::admin_hide_listing))
        .route("/api/admin/parish-listings/:id/unhide", post(parish_cases::admin_unhide_listing))
        .route("/api/admin/logs", get(admin::get_activity_log))
        .route("/api/admin/announce", post(admin::announce))
        .route("/api/admin/maintenance", post(admin::toggle_maintenance))
        .route("/api/admin/upload-pdf", post(admin::upload_pdf))
        .route("/api/admin/promos", get(promos::admin_list_promos))
        .route("/api/admin/promos", post(promos::admin_create_promo))
        .route("/api/admin/promos/:id", put(promos::admin_update_promo))
        .route("/api/admin/promos/:id", delete(promos::admin_delete_promo))
        .route("/api/admin/service-alert", post(service_alert::set_service_alert))
        .layer(middleware::from_fn(require_admin))
        .layer(middleware::from_fn_with_state(state.clone(), require_auth));

    // ── Super-admin only (user role management) ───────────────────────────
    let super_admin_routes = Router::new()
        .route("/api/admin/users/:id/role", put(admin::set_user_role))
        .route("/api/admin/users/:id", delete(admin::delete_user))
        // Full dump includes password hashes — super_admin only.
        .route("/api/admin/backup", get(admin::download_backup))
        .layer(middleware::from_fn(require_super_admin))
        .layer(middleware::from_fn_with_state(state.clone(), require_auth));

    public
        .merge(parish)
        .merge(protected)
        .merge(admin_routes)
        .merge(super_admin_routes)
        .with_state(state)
}

#[cfg(test)]
mod parish_gate_tests {
    use std::sync::Arc;

    use crate::{config::Config, AppState};

    const PARISH_ROUTES: [&str; 5] = [
        "/api/parish-cases",
        "/api/parish-cases/export",
        "/api/parish-cases/analytics",
        "/api/parish-cases/1",
        "/api/parish-summary",
    ];

    /// Serve the real router on a free local port.  The pool never connects:
    /// every request here must be answered before the database is needed.
    async fn serve(parish_court_enabled: bool) -> String {
        let config = Config {
            database_url: String::new(),
            jwt_secret: "x".repeat(32),
            port: 0,
            judgment_cutoff_date: chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            scraper_state_path: String::new(),
            pdf_dir: String::new(),
            resend_api_key: None,
            oauth_exchange_secret: None,
            trust_proxy: false,
            proxy_secret: None,
            parish_court_enabled,
        };
        let state = AppState {
            db: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://nobody@127.0.0.1:1/none")
                .unwrap(),
            config: Arc::new(config),
            scraper_running: Default::default(),
            maintenance_mode: Default::default(),
            rate_limiter: Default::default(),
            service_alert: Default::default(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, super::router(state)).await });
        base
    }

    async fn status(url: String, token: Option<&str>) -> u16 {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut request = client.get(url);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        request.send().await.unwrap().status().as_u16()
    }

    #[tokio::test]
    async fn parish_routes_are_404_when_off() {
        let base = serve(false).await;
        for route in PARISH_ROUTES {
            assert_eq!(status(format!("{base}{route}"), None).await, 404, "{route}");
            assert_eq!(status(format!("{base}{route}"), Some("any")).await, 404, "{route}");
        }
    }

    #[tokio::test]
    async fn parish_routes_need_a_login_when_on() {
        let base = serve(true).await;
        for route in PARISH_ROUTES {
            assert_eq!(status(format!("{base}{route}"), None).await, 401, "{route}");
            assert_eq!(status(format!("{base}{route}"), Some("bad")).await, 401, "{route}");
        }
    }

    #[tokio::test]
    async fn hiding_a_listing_needs_a_login_even_when_off() {
        let base = serve(false).await;
        assert_eq!(status(format!("{base}/api/admin/parish-listings"), None).await, 401);
        for action in ["hide", "unhide"] {
            let url = format!("{base}/api/admin/parish-listings/1/{action}");
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            assert_eq!(client.post(url).send().await.unwrap().status().as_u16(), 401);
        }
    }
}
