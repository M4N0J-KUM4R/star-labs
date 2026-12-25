//! The three credential states of an access token.
//!
//! Canvas does not answer one "unauthorized" for a token it cannot use. It
//! raises a different error for each state of the `access_tokens` row
//! (`lib/authentication_methods.rb:155-157`) and renders a different body for
//! each one (`app/controllers/application_controller.rb:2297-2305`):
//!
//! | state   | raised                     | body                                        |
//! |---------|----------------------------|---------------------------------------------|
//! | expired | `ExpiredAccessTokenError`  | `{"errors":[{"message":"Expired access token.","expired_at":"..."}]}` |
//! | revoked | `RevokedAccessTokenError`  | `{"errors":[{"message":"Revoked access token."}]}` |
//! | unusable| `AccessTokenError`         | `{"errors":[{"message":"Invalid access token."}]}` |
//!
//! All three are a 401 (`config/application.rb:53-55`), and all three carry
//! the `WWW-Authenticate` header Canvas sets
//! (`lib/authentication_methods.rb:429-431`).
//!
//! The order matters: Canvas checks **expired before revoked**, so a token
//! that is both expired and revoked answers as *expired*. A port that checks
//! them the other way round answers the wrong body for that token, and the
//! recorded corpus would not catch it — so it is tested here.
//!
//! Conventions (mirrors the rest of the workspace):
//! - DB-backed tests are skipped cleanly when DATABASE_URL is not set;
//! - Run with: DATABASE_URL=postgres://star@127.0.0.1:5433/star_lms_test
//!   cargo test -p star-auth --test credential_state

use axum::body::to_bytes;
use axum::response::IntoResponse;
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use star_auth::access_token::{self, TokenCredential};
use star_common::ApiError;

/// The secret the port keys the access-token hash with.
const SECRET: &str = "credential-state-secret";

/// A moment in the past — the expiry of an expired credential.
fn past() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2020-01-01T00:00:00Z")
        .expect("a timestamp")
        .with_timezone(&Utc)
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

/// Connect and run the migrations. Returns None when DATABASE_URL is unset
/// so the callers can skip cleanly.
async fn db_pool() -> Option<PgPool> {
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

    Some(pool)
}

/// A unique-per-run prefix, so repeated runs against a shared database never
/// collide.
fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "credential-state-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

/// Seed a user and return its id.
async fn seed_user(pool: &PgPool, prefix: &str, role: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO users (name, email, password_hash, role) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(format!("{prefix}-user"))
    .bind(format!("{prefix}-user@test.local"))
    .bind(star_auth::hash_password("pw-test-1234").expect("hash"))
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed the user")
}

/// Seed an access token row and return its plaintext.
///
/// The row carries the state the test needs: the workflow state, the moment
/// it expires for good, and the moment its refresh expires. The plaintext is
/// unique per call — `access_tokens.token` is unique — so one test may seed
/// several rows.
async fn seed_token(
    pool: &PgPool,
    prefix: &str,
    user_id: Option<i64>,
    developer_key_id: Option<i64>,
    workflow_state: &str,
    permanent_expires_at: Option<DateTime<Utc>>,
    expires_at: Option<DateTime<Utc>>,
) -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);

    let plaintext = format!("{prefix}-token-{workflow_state}-{n}");
    sqlx::query(
        "INSERT INTO access_tokens (user_id, developer_key_id, token, crypted_token, \
            token_hint, purpose, workflow_state, expires_at, permanent_expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(user_id)
    .bind(developer_key_id)
    .bind(&plaintext)
    .bind(access_token::hashed_token(&plaintext, SECRET))
    .bind(access_token::token_hint(&plaintext))
    .bind("credential state test")
    .bind(workflow_state)
    .bind(expires_at)
    .bind(permanent_expires_at)
    .execute(pool)
    .await
    .expect("seed the access token");
    plaintext
}

/// Seed a developer key and return its id.
async fn seed_key(pool: &PgPool, prefix: &str, workflow_state: &str, auto_expire: bool) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO developer_keys (name, email, workflow_state, api_key, auto_expire_tokens) \
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(format!("{prefix}-key"))
    .bind(format!("{prefix}-key@test.local"))
    .bind(workflow_state)
    .bind(format!("{prefix}-api-key"))
    .bind(auto_expire)
    .fetch_one(pool)
    .await
    .expect("seed the developer key")
}

/// The status and the body a client sees for an error.
async fn rendered(err: ApiError) -> (u16, String) {
    let response = err.into_response();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read the body");
    (
        status,
        String::from_utf8(bytes.to_vec()).expect("the body is UTF-8"),
    )
}

// ---------------------------------------------------------------------------
// The states
// ---------------------------------------------------------------------------

/// A revoked token — `workflow_state = 'deleted'` — answers "Revoked access
/// token.".
#[tokio::test]
async fn a_revoked_token_answers_revoked() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL is not set");
        return;
    };
    let prefix = run_prefix();
    let user_id = seed_user(&pool, &prefix, "teacher").await;
    let token = seed_token(&pool, &prefix, Some(user_id), None, "deleted", None, None).await;

    let credential = access_token::credential(&pool, SECRET, &token)
        .await
        .expect("authenticate");
    assert_eq!(credential, Some(TokenCredential::Revoked));

    let (status, body) = rendered(star_auth::access_token::revoked_access_token()).await;
    assert_eq!(status, 401);
    assert_eq!(body, r#"{"errors":[{"message":"Revoked access token."}]}"#);
}

/// An expired token answers "Expired access token." and carries the moment
/// it expired.
#[tokio::test]
async fn an_expired_token_answers_expired() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL is not set");
        return;
    };
    let prefix = run_prefix();
    let user_id = seed_user(&pool, &prefix, "teacher").await;
    let token = seed_token(
        &pool,
        &prefix,
        Some(user_id),
        None,
        "active",
        Some(past()),
        None,
    )
    .await;

    let credential = access_token::credential(&pool, SECRET, &token)
        .await
        .expect("authenticate");
    assert_eq!(
        credential,
        Some(TokenCredential::Expired {
            permanent_expires_at: Some(past()),
        })
    );

    let (status, body) =
        rendered(star_auth::access_token::expired_access_token(Some(past()))).await;
    assert_eq!(status, 401);
    assert_eq!(
        body,
        r#"{"errors":[{"message":"Expired access token.","expired_at":"2020-01-01T00:00:00Z"}]}"#
    );
}

/// A token that is **both** expired and revoked answers as *expired*.
///
/// Canvas checks the expired state first (`lib/authentication_methods.rb:155`
/// before `:156`), so the order is part of the behaviour, not an
/// implementation detail.
#[tokio::test]
async fn a_token_that_is_expired_and_revoked_answers_expired() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL is not set");
        return;
    };
    let prefix = run_prefix();
    let user_id = seed_user(&pool, &prefix, "teacher").await;
    let token = seed_token(
        &pool,
        &prefix,
        Some(user_id),
        None,
        "deleted",
        Some(past()),
        None,
    )
    .await;

    let credential = access_token::credential(&pool, SECRET, &token)
        .await
        .expect("authenticate");
    assert!(
        matches!(credential, Some(TokenCredential::Expired { .. })),
        "an expired and revoked token must answer as expired, got {credential:?}"
    );
}

/// A pending token answers "Invalid access token." — it is neither expired
/// nor revoked, but it may not act.
#[tokio::test]
async fn a_pending_token_answers_invalid() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL is not set");
        return;
    };
    let prefix = run_prefix();
    let user_id = seed_user(&pool, &prefix, "teacher").await;
    let token = seed_token(&pool, &prefix, Some(user_id), None, "pending", None, None).await;

    let credential = access_token::credential(&pool, SECRET, &token)
        .await
        .expect("authenticate");
    assert_eq!(credential, Some(TokenCredential::Unusable));

    let (status, body) = rendered(star_auth::access_token::invalid_access_token()).await;
    assert_eq!(status, 401);
    assert_eq!(body, r#"{"errors":[{"message":"Invalid access token."}]}"#);
}

/// A token whose developer key is not active may not act, so it answers
/// "Invalid access token.".
#[tokio::test]
async fn a_token_under_an_unusable_developer_key_answers_invalid() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL is not set");
        return;
    };
    let prefix = run_prefix();
    let user_id = seed_user(&pool, &prefix, "teacher").await;
    let key_id = seed_key(&pool, &prefix, "deleted", false).await;
    let token = seed_token(
        &pool,
        &prefix,
        Some(user_id),
        Some(key_id),
        "active",
        None,
        None,
    )
    .await;

    let credential = access_token::credential(&pool, SECRET, &token)
        .await
        .expect("authenticate");
    assert_eq!(credential, Some(TokenCredential::Unusable));
}

/// A token that needs a refresh may not act either
/// (`AccessToken#needs_refresh?`, `app/models/access_token.rb:304-310`).
#[tokio::test]
async fn a_token_that_needs_a_refresh_answers_invalid() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL is not set");
        return;
    };
    let prefix = run_prefix();
    let user_id = seed_user(&pool, &prefix, "teacher").await;
    let key_id = seed_key(&pool, &prefix, "active", true).await;
    let token = seed_token(
        &pool,
        &prefix,
        Some(user_id),
        Some(key_id),
        "active",
        None,
        Some(past()),
    )
    .await;

    let credential = access_token::credential(&pool, SECRET, &token)
        .await
        .expect("authenticate");
    assert_eq!(credential, Some(TokenCredential::Unusable));
}

/// A working token still resolves the caller.
#[tokio::test]
async fn a_working_token_resolves_the_caller() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL is not set");
        return;
    };
    let prefix = run_prefix();
    let user_id = seed_user(&pool, &prefix, "teacher").await;
    let key_id = seed_key(&pool, &prefix, "active", false).await;
    let token = seed_token(
        &pool,
        &prefix,
        Some(user_id),
        Some(key_id),
        "active",
        None,
        None,
    )
    .await;

    let credential = access_token::credential(&pool, SECRET, &token)
        .await
        .expect("authenticate");
    match credential {
        Some(TokenCredential::Usable(auth)) => {
            assert_eq!(auth.user_id, user_id);
            assert_eq!(auth.role, "teacher");
            assert_eq!(auth.developer_key_id, Some(key_id));
        }
        other => panic!("a working token must resolve the caller, got {other:?}"),
    }
}

/// A token no row names is not a credential state at all: the port has its
/// own session token, so the lookup falls through to it.
#[tokio::test]
async fn an_unknown_token_names_no_row() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL is not set");
        return;
    };
    let credential = access_token::credential(&pool, SECRET, "no-such-token")
        .await
        .expect("authenticate");
    assert_eq!(credential, None);
}

/// `authenticate` keeps its own contract: it answers the caller a token
/// names, and nothing for a token it may not use. The identity gate in
/// `star-http` reads it that way, so an expired, revoked or unusable row
/// must not resolve to a caller.
#[tokio::test]
async fn authenticate_resolves_a_caller_only_for_a_usable_row() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL is not set");
        return;
    };
    let prefix = run_prefix();
    let user_id = seed_user(&pool, &prefix, "teacher").await;

    let revoked = seed_token(&pool, &prefix, Some(user_id), None, "deleted", None, None).await;
    assert_eq!(
        access_token::authenticate(&pool, SECRET, &revoked)
            .await
            .expect("authenticate"),
        None
    );

    let expired = seed_token(
        &pool,
        &prefix,
        Some(user_id),
        None,
        "active",
        Some(past()),
        None,
    )
    .await;
    assert_eq!(
        access_token::authenticate(&pool, SECRET, &expired)
            .await
            .expect("authenticate"),
        None
    );

    let working = seed_token(&pool, &prefix, Some(user_id), None, "active", None, None).await;
    let auth = access_token::authenticate(&pool, SECRET, &working)
        .await
        .expect("authenticate")
        .expect("a working token resolves a caller");
    assert_eq!(auth.user_id, user_id);
    assert_eq!(auth.role, "teacher");
}

/// `resolve_bearer` answers the credential state, not the generic
/// "unauthorized" the port used to answer for every unusable token.
#[tokio::test]
async fn resolve_bearer_answers_the_credential_state() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL is not set");
        return;
    };
    let prefix = run_prefix();
    let user_id = seed_user(&pool, &prefix, "teacher").await;

    let revoked = seed_token(&pool, &prefix, Some(user_id), None, "deleted", None, None).await;
    let error = star_auth::resolve_bearer(
        &pool,
        SECRET,
        &revoked,
        "/api/v1/courses/1/gradebook_history/days",
    )
    .await
    .expect_err("a revoked token is refused");
    let (status, body) = rendered(error).await;
    assert_eq!(status, 401);
    assert_eq!(body, r#"{"errors":[{"message":"Revoked access token."}]}"#);

    let expired = seed_token(
        &pool,
        &prefix,
        Some(user_id),
        None,
        "active",
        Some(past()),
        None,
    )
    .await;
    let error = star_auth::resolve_bearer(
        &pool,
        SECRET,
        &expired,
        "/api/v1/courses/1/gradebook_history/days",
    )
    .await
    .expect_err("an expired token is refused");
    let (status, body) = rendered(error).await;
    assert_eq!(status, 401);
    assert_eq!(
        body,
        r#"{"errors":[{"message":"Expired access token.","expired_at":"2020-01-01T00:00:00Z"}]}"#
    );
}

/// A bearer that names NO `access_tokens` row is an invalid credential, not
/// an absent one.
///
/// Canvas only looks at the access token when a token string was PRESENT
/// (`lib/authentication_methods.rb:152`: `if token_string`). A bearer that
/// matches no row leaves `@access_token` nil, so
/// `raise AccessTokenError unless @access_token&.usable?`
/// (`lib/authentication_methods.rb:157`) fires and Canvas answers
/// "Invalid access token."
/// (`app/controllers/application_controller.rb:2303-2305`) — not the
/// anonymous refusal it gives a request that carried no credential.
///
/// This is the fourth state, and it is the one the port used to confuse
/// with "no credential at all".
#[tokio::test]
async fn resolve_bearer_refuses_a_bearer_that_names_no_row() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL is not set");
        return;
    };
    let prefix = run_prefix();
    seed_user(&pool, &prefix, "teacher").await;

    // No row names this token — it was never minted.
    let error = star_auth::resolve_bearer(
        &pool,
        SECRET,
        &format!("{prefix}-no-such-token"),
        "/api/v1/courses/1",
    )
    .await
    .expect_err("a bearer that names no row is refused");
    let (status, body) = rendered(error).await;
    assert_eq!(status, 401);
    assert_eq!(body, r#"{"errors":[{"message":"Invalid access token."}]}"#);
}

/// The port's own signed session token is still accepted on the same API
/// path — the refusal above waits for that check to fail, so this is what
/// keeps the port's login working.
#[tokio::test]
async fn resolve_bearer_keeps_the_port_session_token_on_an_api_path() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL is not set");
        return;
    };
    let prefix = run_prefix();
    let user_id = seed_user(&pool, &prefix, "teacher").await;

    let token = star_auth::create_token(user_id, "teacher", SECRET).expect("mint a session token");
    let auth = star_auth::resolve_bearer(&pool, SECRET, &token, "/api/v1/courses/1")
        .await
        .expect("the session token resolves")
        .expect("the session token names a caller");
    assert_eq!(auth.user_id, user_id);
    assert_eq!(auth.role, "teacher");
    assert_eq!(auth.access_token_id, None);
}

/// Outside an API path Canvas never looks at the access token
/// (`lib/authentication_methods.rb:145-147`: `return unless api_request?`),
/// so an unrecognised bearer there is simply no caller.
#[tokio::test]
async fn resolve_bearer_leaves_a_non_api_path_unrefused() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL is not set");
        return;
    };
    let prefix = run_prefix();
    seed_user(&pool, &prefix, "teacher").await;

    let auth = star_auth::resolve_bearer(
        &pool,
        SECRET,
        &format!("{prefix}-no-such-token"),
        "/auth/me",
    )
    .await
    .expect("a non-API path does not refuse the bearer");
    assert!(auth.is_none(), "a non-API path has no caller to name");
}
