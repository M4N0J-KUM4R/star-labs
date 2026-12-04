//! Integration tests for the account-admin rule on the user endpoints.
//!
//! Canvas grants `:read` on a user to the user themself and to everybody who
//! holds `manage_user_logins` on one of the user's accounts
//! (`app/models/user.rb:1470-1497`, `:1528-1529`); `:manage_user_details`
//! follows the same account rule (`app/models/user.rb:1546-1550`). The port
//! answers a denied read with a 403 — except `api_show`, which raises
//! `RecordNotFound` and so answers a 404
//! (`app/controllers/users_controller.rb:1507-1509`).
//!
//! Skipped cleanly when DATABASE_URL is unset. Unique per-run prefix + full
//! teardown so repeat runs against a shared database are safe.

use axum_test::TestServer;
use serde_json::Value;
use sqlx::PgPool;
use star_common::AppState;

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "user-acl-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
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
            .merge(star_users::router())
            .with_state(state),
    )
    .expect("build TestServer");

    Some((server, pool, run_prefix()))
}

/// A server whose paths carry the `/api` prefix the front door mounts the API
/// under.
///
/// `star_auth` only resolves an *access token* for an API path
/// (`crates/star-auth/src/access_token.rs:63-65`), so a test that acts with an
/// access token has to ask for the path the front door would.
async fn setup_api() -> Option<(TestServer, PgPool, String)> {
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
            .nest("/api", star_users::router())
            .with_state(state),
    )
    .expect("build TestServer");

    Some((server, pool, run_prefix()))
}

fn auth(user_id: i64, role: &str) -> String {
    format!(
        "Bearer {}",
        star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token")
    )
}

async fn seed_user(pool: &PgPool, prefix: &str, name: &str, role: &str) -> i64 {
    let sortable_name = match name.rsplit_once(' ') {
        Some((first, last)) => format!("{last}, {first}"),
        None => name.to_string(),
    };
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO users (name, sortable_name, email, password_hash, role) \
         VALUES ($1, $2, $3, 'not-a-real-hash', $4) RETURNING id",
    )
    .bind(name)
    .bind(&sortable_name)
    .bind(format!("{prefix}-{}@test.local", name.replace(' ', "-")))
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed user");
    id
}

/// An account, a course that belongs to it, and the members the tests need.
struct Fixture {
    account_id: i64,
    course_id: i64,
    admin_id: i64,
    target_id: i64,
    stranger_id: i64,
}

async fn seed_fixture(pool: &PgPool, prefix: &str) -> Fixture {
    let (account_id,): (i64,) =
        sqlx::query_as("INSERT INTO accounts (name) VALUES ($1) RETURNING id")
            .bind(format!("{prefix} account"))
            .fetch_one(pool)
            .await
            .expect("seed account");
    let (course_id,): (i64,) = sqlx::query_as(
        "INSERT INTO courses (name, course_code, account_id) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(format!("{prefix} course"))
    .bind(format!("{prefix}-COURSE"))
    .bind(account_id)
    .fetch_one(pool)
    .await
    .expect("seed course");

    let admin_id = seed_user(pool, prefix, "Account Admin", "teacher").await;
    let target_id = seed_user(pool, prefix, "Course Student", "student").await;
    let stranger_id = seed_user(pool, prefix, "Stranger", "student").await;

    // The account admin (`account_users` with `role = 'admin'`).
    sqlx::query("INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'admin')")
        .bind(account_id)
        .bind(admin_id)
        .execute(pool)
        .await
        .expect("seed account admin");

    // The target is associated with the account through its course enrollment
    // — Canvas' `User#associated_accounts` counts it
    // (`app/models/user.rb:153`).
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student')")
        .bind(target_id)
        .bind(course_id)
        .execute(pool)
        .await
        .expect("seed enrollment");

    Fixture {
        account_id,
        course_id,
        admin_id,
        target_id,
        stranger_id,
    }
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM accounts WHERE name LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
}

#[tokio::test]
async fn an_account_admin_may_read_another_user() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let fx = seed_fixture(&pool, &prefix).await;

    // Canvas `users_controller#settings` asks for `:read`
    // (`app/controllers/users_controller.rb:1834-1835`).
    let res = server
        .get(&format!("/users/{}/settings", fx.target_id))
        .add_header("Authorization", auth(fx.admin_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 200);

    // `api_show` asks for `:api_show_user`
    // (`app/controllers/users_controller.rb:1487`).
    let res = server
        .get(&format!("/users/{}", fx.target_id))
        .add_header("Authorization", auth(fx.admin_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 200);

    // `get_custom_colors` asks for `:read` as well
    // (`app/controllers/users_controller.rb:1935-1939`).
    let res = server
        .get(&format!("/users/{}/colors", fx.target_id))
        .add_header("Authorization", auth(fx.admin_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 200);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn a_stranger_may_not_read_another_user() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let fx = seed_fixture(&pool, &prefix).await;

    // A denied read is a 403 — `render_unauthorized_action`.
    let res = server
        .get(&format!("/users/{}/settings", fx.target_id))
        .add_header("Authorization", auth(fx.stranger_id, "student"))
        .await;
    assert_eq!(res.status_code(), 403);

    let res = server
        .get(&format!("/users/{}/colors", fx.target_id))
        .add_header("Authorization", auth(fx.stranger_id, "student"))
        .await;
    assert_eq!(res.status_code(), 403);

    // `api_show` is the one that answers a 404: Canvas raises
    // `RecordNotFound` when the caller does not hold `:api_show_user`
    // (`app/controllers/users_controller.rb:1507-1509`).
    let res = server
        .get(&format!("/users/{}", fx.target_id))
        .add_header("Authorization", auth(fx.stranger_id, "student"))
        .await;
    assert_eq!(res.status_code(), 404);

    // `update` collects the attributes the caller may manage and answers a 403
    // when that set is empty
    // (`app/controllers/users_controller.rb:2323-2325`).
    let res = server
        .put(&format!("/users/{}", fx.target_id))
        .add_header("Authorization", auth(fx.stranger_id, "student"))
        .await;
    assert_eq!(res.status_code(), 403);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn a_user_may_always_read_itself() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let fx = seed_fixture(&pool, &prefix).await;

    let res = server
        .get(&format!("/users/{}/settings", fx.target_id))
        .add_header("Authorization", auth(fx.target_id, "student"))
        .await;
    assert_eq!(res.status_code(), 200);

    let res = server
        .get(&format!("/users/{}", fx.target_id))
        .add_header("Authorization", auth(fx.target_id, "student"))
        .await;
    assert_eq!(res.status_code(), 200);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn terminate_sessions_needs_the_account_admin() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let fx = seed_fixture(&pool, &prefix).await;

    // Canvas does not put `terminate_sessions` in the "yourself" block
    // (`app/models/user.rb:1470-1497`), so acting on yourself is not enough.
    let res = server
        .delete(&format!("/users/{}/sessions", fx.target_id))
        .add_header("Authorization", auth(fx.target_id, "student"))
        .await;
    assert_eq!(res.status_code(), 403);

    // A stranger has no account right over the target.
    let res = server
        .delete(&format!("/users/{}/sessions", fx.target_id))
        .add_header("Authorization", auth(fx.stranger_id, "student"))
        .await;
    assert_eq!(res.status_code(), 403);

    // The account admin of an account the target belongs to may terminate the
    // target's sessions: `check_accounts_right?(user, :manage_user_logins)`
    // (`app/models/user.rb:1528-1529`) walks the target's accounts, which
    // include the account of the course the target is enrolled in.
    let res = server
        .delete(&format!("/users/{}/sessions", fx.target_id))
        .add_header("Authorization", auth(fx.admin_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 200);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_tutorial_statuses_answer_canvas_own_401_body() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let fx = seed_fixture(&pool, &prefix).await;

    // Canvas renders this failure with a single `message` key of its own
    // (`app/controllers/users_controller.rb:1869`).
    let res = server
        .get(&format!(
            "/users/{}/new_user_tutorial_statuses",
            fx.target_id
        ))
        .add_header("Authorization", auth(fx.admin_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 401);
    let body: Value = res.json();
    assert_eq!(
        body["message"],
        Value::from("This endpoint only works against the current user")
    );
    assert!(body.get("status").is_none());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn a_missing_text_editor_preference_answers_canvas_422() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let fx = seed_fixture(&pool, &prefix).await;

    // Canvas raises `ActiveRecord::RecordInvalid` for a value outside
    // rce/block_editor/"" — and for a value that is absent
    // (`app/controllers/users_controller.rb:2050`). The exception is an
    // expected error type (`app/controllers/application_controller.rb:2143`),
    // so Canvas answers a 422.
    let res = server
        .put(&format!("/users/{}/text_editor_preference", fx.target_id))
        .add_header("Authorization", auth(fx.admin_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 422);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_pandata_token_needs_an_access_token() {
    let Some((server, pool, prefix)) = setup_api().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let fx = seed_fixture(&pool, &prefix).await;

    // A session token is not an access token, so Canvas' first guard fires:
    // 400 `{"message": "Access token required"}`
    // (`app/controllers/users_controller.rb:2953`).
    let res = server
        .post("/api/users/self/pandata_events_token")
        .add_header("Authorization", auth(fx.admin_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 400);
    let body: Value = res.json();
    assert_eq!(body["message"], Value::from("Access token required"));

    // An access token passes the first guard and fails the second: the allow
    // list is empty in a stock install, so Canvas answers a 403
    // (`app/controllers/users_controller.rb:2955`).
    let plaintext = format!("{prefix}-pandata-token");
    let crypted = star_auth::hashed_token(&plaintext, "test-jwt-secret");
    sqlx::query(
        "INSERT INTO access_tokens (user_id, token, crypted_token, workflow_state) \
         VALUES ($1, $2, $3, 'active')",
    )
    .bind(fx.admin_id)
    .bind(&plaintext)
    .bind(&crypted)
    .execute(&pool)
    .await
    .expect("seed access token");

    let res = server
        .post("/api/users/self/pandata_events_token")
        .add_header("Authorization", format!("Bearer {plaintext}"))
        .await;
    assert_eq!(res.status_code(), 403);
    let body: Value = res.json();
    assert_eq!(body["message"], Value::from("Developer key not authorized"));

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn a_user_creation_without_a_login_answers_canvas_error_object() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let fx = seed_fixture(&pool, &prefix).await;

    // Canvas answers a 400 whose body is an `errors` *object* with one entry
    // per record (`app/controllers/users_controller.rb:3481-3491`).
    let res = server
        .post(&format!("/accounts/{}/users", fx.account_id))
        .add_header("Authorization", auth(fx.admin_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 400);
    let body: Value = res.json();
    assert_eq!(
        body["errors"]["user"]["pseudonyms"][0]["attribute"],
        Value::from("pseudonyms")
    );
    assert_eq!(
        body["errors"]["pseudonym"]["unique_id"][0]["message"],
        Value::from("is invalid")
    );
    assert_eq!(
        body["errors"]["pseudonym"]["unique_id"][1]["message"],
        Value::from("is too short (minimum is 1 character)")
    );
    assert_eq!(
        body["errors"]["observee"],
        Value::from(serde_json::json!({}))
    );
    assert_eq!(body["errors"]["recaptcha"], Value::Null);

    cleanup(&pool, &prefix).await;
}
