//! Integration tests for `DELETE /api/v1/users/{id}`.
//!
//! Canvas `users#destroy` (`app/controllers/users_controller.rb:3032-3041`):
//!
//! ```ruby
//! def destroy
//!   @user = api_find(User, params[:id])
//!   if @user && authorized_action(@domain_root_account, @current_user, :manage_site_settings)
//!     if @user.destroy
//!       render json: { deleted: true, status: "ok" }
//!     else
//!       render json: { deleted: false, status: :bad_request }
//!     end
//!   end
//! end
//! ```
//!
//! Two things follow, and the port had both of them wrong: the user is found
//! **globally** (`api_find`), so a missing user is a 404; and the right is
//! checked on the **domain root account** -- `Account.default`
//! (`app/middleware/load_account.rb:46`, `:55-57`), the same account for
//! every caller -- not on the caller's role.
//!
//! Skipped cleanly when DATABASE_URL is unset. Unique per-run prefix + full
//! teardown so repeat runs against a shared database are safe.

use axum_test::TestServer;
use serde_json::Value;
use sqlx::PgPool;
use star_common::AppState;

const JWT_SECRET: &str = "test-jwt-secret";

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "user-destroy-{}-{}-{}",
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
        jwt_secret: JWT_SECRET.to_string(),
    };
    let server = TestServer::new(
        axum::Router::new()
            .merge(star_users::router())
            .with_state(state.clone())
            // The middleware is what turns the no-store marker into the
            // headers Canvas sends (`migration/crates/star-canvas-response`).
            .layer(axum::middleware::from_fn_with_state(
                state,
                star_canvas_response::canvas_response,
            )),
    )
    .expect("build TestServer");
    Some((server, pool, run_prefix()))
}

fn auth(user_id: i64, role: &str) -> String {
    format!(
        "Bearer {}",
        star_auth::create_token(user_id, role, JWT_SECRET).expect("mint token")
    )
}

async fn seed_user(pool: &PgPool, prefix: &str, name: &str, role: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO users (name, email, password_hash, role)
        VALUES ($1, $2, $3, $4)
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

/// The domain root account: the lowest-id account without a parent, which is
/// the port's stand-in for `Account.default`.
///
/// The test asks for the account the port will use rather than assuming the
/// one it seeds is it -- the test database is shared.
async fn domain_root_account(pool: &PgPool) -> Option<i64> {
    sqlx::query_scalar(
        "SELECT id FROM accounts \
         WHERE parent_account_id IS NULL AND workflow_state <> 'deleted' \
         ORDER BY id ASC LIMIT 1",
    )
    .fetch_optional(pool)
    .await
    .expect("query the domain root account")
}

async fn seed_account_admin(pool: &PgPool, account_id: i64, user_id: i64) {
    sqlx::query("INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'admin')")
        .bind(account_id)
        .bind(user_id)
        .execute(pool)
        .await
        .expect("seed account admin");
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM accounts WHERE name LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
}

#[tokio::test]
async fn the_caller_needs_manage_site_settings_on_the_domain_root_account() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let other_account = sqlx::query_scalar("INSERT INTO accounts (name) VALUES ($1) RETURNING id")
        .bind(format!("{prefix}-other"))
        .fetch_one(&pool)
        .await
        .expect("seed account");
    let admin_of_other = seed_user(&pool, &prefix, "Other Admin", "teacher").await;
    let target_id = seed_user(&pool, &prefix, "Target", "student").await;
    seed_account_admin(&pool, other_account, admin_of_other).await;

    // The premise: the account the port checks is not the one the caller
    // administers.
    assert_ne!(
        domain_root_account(&pool).await,
        Some(other_account),
        "the test's other account must not be the domain root account"
    );

    // The caller administers an account, but not the domain root account, so
    // `manage_site_settings` is absent and Canvas renders nothing: the 403
    // carries the unauthorized envelope and the no-store / pragma headers.
    let res = server
        .delete(&format!("/users/{target_id}"))
        .add_header("Authorization", auth(admin_of_other, "teacher"))
        .await;
    assert_eq!(res.status_code(), 403, "body: {}", res.text());
    let body: Value = res.json();
    assert_eq!(body["status"], "unauthorized");
    assert_eq!(
        body["errors"][0]["message"],
        "user not authorized to perform that action"
    );
    assert_eq!(res.headers()["cache-control"], "no-store");
    assert_eq!(res.headers()["pragma"], "no-cache");

    // The user survived.
    let still_there: Option<(i64,)> = sqlx::query_as("SELECT id FROM users WHERE id = $1")
        .bind(target_id)
        .fetch_optional(&pool)
        .await
        .expect("count users");
    assert!(still_there.is_some(), "the user must survive");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_domain_root_admin_may_delete_and_answers_canvas_body() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin_id = seed_user(&pool, &prefix, "Root Admin", "admin").await;
    let target_id = seed_user(&pool, &prefix, "Target", "student").await;

    let res = server
        .delete(&format!("/users/{target_id}"))
        .add_header("Authorization", auth(admin_id, "admin"))
        .await;
    assert_eq!(res.status_code(), 200, "body: {}", res.text());
    let body: Value = res.json();
    assert_eq!(body["deleted"], true);
    assert_eq!(body["status"], "ok");

    let gone: Option<(i64,)> = sqlx::query_as("SELECT id FROM users WHERE id = $1")
        .bind(target_id)
        .fetch_optional(&pool)
        .await
        .expect("count users");
    assert!(gone.is_none(), "the user must be gone");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn a_missing_user_is_canvas_404() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin_id = seed_user(&pool, &prefix, "Root Admin", "admin").await;

    // `api_find(User, params[:id])` raises `RecordNotFound` before the right
    // is even asked about.
    let res = server
        .delete("/users/99999999")
        .add_header("Authorization", auth(admin_id, "admin"))
        .await;
    assert_eq!(res.status_code(), 404, "body: {}", res.text());

    cleanup(&pool, &prefix).await;
}
