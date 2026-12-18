//! Integration tests for `DELETE /api/v1/accounts/{account_id}/users/{user_id}`.
//!
//! Canvas `AccountsController#remove_user`
//! (`app/controllers/accounts_controller.rb:1848-1864`) is four gates in a
//! fixed order:
//!
//! 1. the account in the path must be a root account (line 1849) -- else 404;
//! 2. the user is looked up **globally** (line 1851) -- else 404;
//! 3. the user must be associated with the account (line 1852) -- else 404;
//! 4. the caller must be allowed to remove that user from that account
//!    (`@user.allows_user_to_remove_from_account?`,
//!    `app/models/user.rb:1661-1668`) -- else `render_unauthorized_action`
//!    (line 1862): a 403 with the unauthorized envelope and the `no-store` /
//!    `pragma: no-cache` headers.
//!
//! The port used to answer a 404 for gate 4 -- a wrong-tenant removal
//! presented as a not-found -- and then delete the user anyway.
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
        "acc-user-rm-{}-{}-{}",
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
            .merge(star_accounts::router())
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

/// An account without a parent -- a root account, the way the oracle's parity
/// account is (`parent_account_id IS NULL`).
async fn seed_root_account(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar("INSERT INTO accounts (name) VALUES ($1) RETURNING id")
        .bind(format!("{prefix}-{name}"))
        .fetch_one(pool)
        .await
        .expect("seed account")
}

/// An account under a parent -- not a root account.
async fn seed_child_account(pool: &PgPool, prefix: &str, name: &str, parent: i64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO accounts (name, parent_account_id) VALUES ($1, $2) RETURNING id",
    )
    .bind(format!("{prefix}-{name}"))
    .bind(parent)
    .fetch_one(pool)
    .await
    .expect("seed account")
}

async fn seed_account_admin(pool: &PgPool, account_id: i64, user_id: i64) {
    sqlx::query("INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'admin')")
        .bind(account_id)
        .bind(user_id)
        .execute(pool)
        .await
        .expect("seed account admin");
}

/// A plain member of the account -- the association Canvas' gate 3 asks about.
async fn seed_account_member(pool: &PgPool, account_id: i64, user_id: i64) {
    sqlx::query("INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(account_id)
        .bind(user_id)
        .execute(pool)
        .await
        .expect("seed account membership");
}

/// A login (pseudonym) for the user in the account -- the thing the caller
/// must be able to delete.
async fn seed_pseudonym(pool: &PgPool, user_id: i64, account_id: i64, unique_id: &str) {
    sqlx::query(
        r#"
        INSERT INTO pseudonyms
            (user_id, account_id, workflow_state, unique_id, unique_id_normalized,
             crypted_password, password_salt, persistence_token, single_access_token,
             perishable_token, unique_ids)
        VALUES ($1, $2, 'active', $3, $3, 'not-a-real-hash', 'salt', 'persistence',
                'single', 'perishable', '{}'::jsonb)
        "#,
    )
    .bind(user_id)
    .bind(account_id)
    .bind(unique_id)
    .execute(pool)
    .await
    .expect("seed pseudonym");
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
async fn the_caller_must_be_able_to_delete_the_users_login() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    // The parity shape: a root account, its admin, and a student whose login
    // lives in the *default* account rather than in the account in the path.
    let account_id = seed_root_account(&pool, &prefix, "parity").await;
    let default_id = seed_root_account(&pool, &prefix, "default").await;
    let admin_id = seed_user(&pool, &prefix, "Account Admin", "teacher").await;
    let student_id = seed_user(&pool, &prefix, "Student", "student").await;
    seed_account_admin(&pool, account_id, admin_id).await;
    seed_pseudonym(&pool, student_id, default_id, &format!("{prefix}-student")).await;

    // The student is associated with the account in the path (gate 3 passes)
    // but the caller cannot delete the student's login (gate 4 fails): the
    // login lives in the default account, which the caller does not
    // administer.
    sqlx::query("INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(account_id)
        .bind(student_id)
        .execute(&pool)
        .await
        .expect("seed account membership");

    let res = server
        .delete(&format!("/accounts/{account_id}/users/{student_id}"))
        .add_header("Authorization", auth(admin_id, "teacher"))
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
        .bind(student_id)
        .fetch_optional(&pool)
        .await
        .expect("count users");
    assert!(
        still_there.is_some(),
        "the user must survive a removal the caller was not allowed to make"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_caller_who_owns_the_login_may_remove_the_user() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account_id = seed_root_account(&pool, &prefix, "parity").await;
    let admin_id = seed_user(&pool, &prefix, "Account Admin", "teacher").await;
    let student_id = seed_user(&pool, &prefix, "Student", "student").await;
    seed_account_admin(&pool, account_id, admin_id).await;
    // The student is associated with the account (gate 3) and its login is in
    // the account too, so the caller may delete it (gate 4).
    seed_account_member(&pool, account_id, student_id).await;
    seed_pseudonym(&pool, student_id, account_id, &format!("{prefix}-owned")).await;

    let res = server
        .delete(&format!("/accounts/{account_id}/users/{student_id}"))
        .add_header("Authorization", auth(admin_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 200, "body: {}", res.text());
    let body: Value = res.json();
    assert_eq!(body["id"], student_id);

    // Canvas removes the user FROM THE ACCOUNT, not the user
    // (`app/models/user.rb:1275-1328`), so the user row stays and its login
    // and membership in the account are gone.
    let still_there: Option<(i64,)> = sqlx::query_as("SELECT id FROM users WHERE id = $1")
        .bind(student_id)
        .fetch_optional(&pool)
        .await
        .expect("count users");
    assert!(still_there.is_some(), "the user itself must survive");

    let logins: Option<(i64,)> = sqlx::query_as("SELECT id FROM pseudonyms WHERE user_id = $1")
        .bind(student_id)
        .fetch_optional(&pool)
        .await
        .expect("count logins");
    assert!(logins.is_none(), "the login must be gone");

    let members: Option<(i64,)> = sqlx::query_as("SELECT id FROM account_users WHERE user_id = $1")
        .bind(student_id)
        .fetch_optional(&pool)
        .await
        .expect("count members");
    assert!(members.is_none(), "the membership must be gone");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn a_missing_user_and_a_child_account_are_404() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account_id = seed_root_account(&pool, &prefix, "parity").await;
    let child_id = seed_child_account(&pool, &prefix, "child", account_id).await;
    let admin_id = seed_user(&pool, &prefix, "Account Admin", "teacher").await;
    seed_account_admin(&pool, account_id, admin_id).await;

    // A user that does not exist is Canvas' `api_find` 404.
    let res = server
        .delete(&format!("/accounts/{account_id}/users/99999999"))
        .add_header("Authorization", auth(admin_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 404, "body: {}", res.text());

    // An account that is not a root account is Canvas' 404 as well
    // (`raise ActiveRecord::RecordNotFound unless @account.root_account?`).
    let res = server
        .delete(&format!("/accounts/{child_id}/users/99999999"))
        .add_header("Authorization", auth(admin_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 404, "body: {}", res.text());

    cleanup(&pool, &prefix).await;
}
