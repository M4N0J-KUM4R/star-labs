//! Integration tests for the accessibility-issue-summary authorization gate.
//!
//! Canvas `AccountsController#accessibility_issue_summary`
//! (`app/controllers/accounts_controller.rb`) asks the account's
//! `:read` right (403), then `Account#can_see_accessibility_tab?` — which
//! needs `a11y_checker_account_statistics?`, a site-admin a11y feature plus
//! one account a11y feature, all default-off — and answers **401** with
//! `{"error":"Not authorized to view accessibility data"}` even for an
//! account admin on a default account. That is exactly the recorded
//! corpus's answer for account 6.
//!
//! The port has no Site Admin account, so the account's own `a11y_checker`
//! flag is the resolution (star-features' account-side lookup): a dedicated
//! account with the flag on is the authorizing counterpart.
//!
//! This file lives apart from `accounts_career_error_reports_integration.rs`
//! on purpose: that file reads the globally-first root account for the
//! environment, restore and career tests, and the test-isolation guard
//! (issue #75) rejects a file that both writes `feature_flags` rows and
//! looks up the shared root account. The flags here target this file's own
//! dedicated accounts.
//!
//! Fleet rule: dedicated users, accounts and courses per test, every seeded
//! row is cleaned up. Skipped cleanly when DATABASE_URL is unset.

use axum_test::TestServer;
use serde_json::Value;
use sqlx::PgPool;
use star_common::AppState;

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "a11y-{}-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis(),
        n
    )
}

async fn setup() -> Option<(TestServer, PgPool, String)> {
    let db_url = std::env::var("DATABASE_URL").ok()?;

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(&db_url)
        .await
        .expect("connect to Postgres");

    star_db::run_migrations(&pool)
        .await
        .expect("run migrations");

    let state = AppState {
        db: pool.clone(),
        jwt_secret: "test-jwt-secret".to_string(),
    };
    let server = TestServer::new(
        axum::Router::new()
            .merge(star_accounts::router())
            .with_state(state),
    )
    .expect("build TestServer");
    Some((server, pool, run_prefix()))
}

async fn seed_user(pool: &PgPool, prefix: &str, name: &str, role: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO users (name, email, password_hash, role, sortable_name)
        VALUES ($1, $2, $3, $4, $1)
        RETURNING id
        "#,
    )
    .bind(name)
    .bind(format!("{prefix}-{name}@test.local"))
    .bind(star_auth::hash_password("pw-test-1234").expect("hash"))
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed user")
}

async fn seed_account(pool: &PgPool, name: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO accounts (name, parent_account_id, workflow_state)
        VALUES ($1, NULL, 'active')
        RETURNING id
        "#,
    )
    .bind(name)
    .fetch_one(pool)
    .await
    .expect("seed account")
}

async fn seed_account_admin(pool: &PgPool, account_id: i64, user_id: i64) {
    sqlx::query(
        "INSERT INTO account_users (account_id, user_id, role, workflow_state) \
         VALUES ($1, $2, 'admin', 'active')",
    )
    .bind(account_id)
    .bind(user_id)
    .execute(pool)
    .await
    .expect("seed account admin");
}

/// A plain member of the account (no admin right).
async fn seed_account_member(pool: &PgPool, account_id: i64, user_id: i64) {
    sqlx::query(
        "INSERT INTO account_users (account_id, user_id, role, workflow_state) \
         VALUES ($1, $2, 'member', 'active') \
         ON CONFLICT (account_id, user_id) DO NOTHING",
    )
    .bind(account_id)
    .bind(user_id)
    .execute(pool)
    .await
    .expect("seed account member");
}

async fn seed_course(pool: &PgPool, prefix: &str, name: &str, account_id: i64) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO courses (name, course_code, account_id)
        VALUES ($1, $2, $3)
        RETURNING id
        "#,
    )
    .bind(format!("{prefix}-{name}"))
    .bind(format!("{prefix}-{name}"))
    .bind(account_id)
    .fetch_one(pool)
    .await
    .expect("seed course")
}

async fn seed_enrollment(pool: &PgPool, user_id: i64, course_id: i64, role: &str) {
    sqlx::query(
        "INSERT INTO enrollments (user_id, course_id, role, workflow_state) \
         VALUES ($1, $2, $3, 'active')",
    )
    .bind(user_id)
    .bind(course_id)
    .bind(role)
    .execute(pool)
    .await
    .expect("seed enrollment");
}

/// Turn the account's a11y checker on — the authorizing state Canvas needs
/// (`Account#a11y_checker_account_statistics?`).
async fn seed_a11y_flag(pool: &PgPool, account_id: i64) {
    sqlx::query(
        "INSERT INTO feature_flags (context_type, context_id, feature, display_name, state) \
         VALUES ('Account', $1, 'a11y_checker', 'Accessibility Checker Account EAP enabler', 'on')",
    )
    .bind(account_id)
    .execute(pool)
    .await
    .expect("seed the a11y feature flag");
}

fn auth(user_id: i64, role: &str) -> String {
    format!(
        "Bearer {}",
        star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token")
    )
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let account_ids = format!("SELECT id FROM accounts WHERE name LIKE '{prefix}%'");
    let _ = sqlx::query(&format!(
        "DELETE FROM feature_flags WHERE context_type = 'Account' AND context_id IN ({account_ids})"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM account_users WHERE account_id IN ({account_ids})"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM enrollments WHERE course_id IN \
         (SELECT id FROM courses WHERE course_code LIKE '{prefix}%')"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM accessibility_course_statistics WHERE course_id IN \
         (SELECT id FROM courses WHERE course_code LIKE '{prefix}%')"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM courses WHERE course_code LIKE '{prefix}%'"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!("DELETE FROM accounts WHERE name LIKE '{prefix}%'"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
}

#[tokio::test]
async fn the_summary_refuses_a_default_account_even_for_its_admin() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let account = seed_account(&pool, &format!("{prefix}-Account")).await;
    seed_account_admin(&pool, account, admin).await;
    let course = seed_course(&pool, &prefix, "Course", account).await;
    let _ = course;

    // The corpus's answer: an admin of a default account still gets the 401
    // with the error body — the a11y features are off.
    let resp = server
        .get(&format!("/accounts/{account}/accessibility_issue_summary"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["error"], "Not authorized to view accessibility data");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_summary_counts_for_an_account_with_the_checker_on() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let account = seed_account(&pool, &format!("{prefix}-Account")).await;
    seed_account_admin(&pool, account, admin).await;
    seed_a11y_flag(&pool, account).await;
    let course = seed_course(&pool, &prefix, "Course", account).await;
    sqlx::query(
        "INSERT INTO accessibility_course_statistics \
         (course_id, active_issue_count, resolved_issue_count) VALUES ($1, 4, 2)",
    )
    .bind(course)
    .execute(&pool)
    .await
    .expect("seed the course statistics");

    let resp = server
        .get(&format!("/accounts/{account}/accessibility_issue_summary"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["active"], 4);
    assert_eq!(body["resolved"], 2);

    // A caller without the read right on the account is a 403, before the
    // feature is ever consulted.
    let resp = server
        .get(&format!("/accounts/{account}/accessibility_issue_summary"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_summary_answers_401_for_a_member_that_may_not_see_the_tab() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let account = seed_account(&pool, &format!("{prefix}-Account")).await;
    seed_account_admin(&pool, account, admin).await;
    seed_account_member(&pool, account, student).await;
    seed_a11y_flag(&pool, account).await;
    let course = seed_course(&pool, &prefix, "Course", account).await;
    seed_enrollment(&pool, student, course, "student").await;
    sqlx::query(
        "INSERT INTO accessibility_course_statistics \
         (course_id, active_issue_count, resolved_issue_count) VALUES ($1, 4, 2)",
    )
    .bind(course)
    .execute(&pool)
    .await
    .expect("seed the course statistics");

    // Canvas answers 401 — not 403 — for a caller that may read the account
    // (an active account user passes `can_access_account`) but may not see
    // the accessibility tab (`has_account_admin_right` needs the admin
    // role). The checker is on for this account, so this is the gate the
    // corpus's 401 comes from.
    let resp = server
        .get(&format!("/accounts/{account}/accessibility_issue_summary"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["error"], "Not authorized to view accessibility data");

    cleanup(&pool, &prefix).await;
}
