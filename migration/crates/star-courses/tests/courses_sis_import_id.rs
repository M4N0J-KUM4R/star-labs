//! Focused GET-only diagnostic fixture for the `sis_import_id` contract.
//!
//! Canvas `Api::V1::CourseJson#set_sis_course_id`
//! (`canvas-src/lib/api/v1/course_json.rb:117-124`) writes the SIS keys
//! under the caller's rights:
//!
//! ```text
//! if has_permission?(:read_sis, :manage_sis)
//!   hash["sis_course_id"] = @course.sis_source_id
//! end
//! if has_permission?(:manage_sis)
//!   hash["sis_import_id"] = @course.sis_batch_id
//! end
//! ```
//!
//! `clear_unneeded_fields` (`:99-101`) only drops nil values of
//! `OPTIONAL_FIELDS`, so `sis_import_id` survives as `null` when the
//! caller holds `manage_sis` and the course has no SIS batch. When the
//! caller does not hold `manage_sis` the key is never written at all.
//!
//! The recorded corpus proves the allowed half: the answer Canvas gave
//! for `GET /api/v1/courses` carries `"sis_import_id":null`
//! (`migration/rust/app-cases/http/courses-get-courses.body`).
//!
//! The port's field placement already matches Canvas
//! (`migration/crates/star-courses/src/lib.rs`, the `list_courses`
//! handler). What the release fixture stopped reproducing is the
//! *permission context* of the recording: the shared replay seed nests
//! account 6 under account 5 (`migration/tools/parity/replay-seed.json`),
//! and the port resolves `manage_sis` only in the root account
//! (`migration/crates/star-permissions/src/registry.rs`, `manage_sis` is
//! `AccountOnly::Root`). The corpus was captured with account 6 as the
//! root account, so the recorded caller held `manage_sis` there.
//!
//! This fixture isolates that one variable: its account is the root of
//! its own account chain, exactly as the recording had it, so the
//! port's answer can be compared with the recorded body. It creates its
//! own rows and touches nothing of the shared mixed replay fixture.
//!
//! Conventions (mirrors courses_integration.rs):
//! - Skipped cleanly when DATABASE_URL is not set (prints SKIP and returns).
//! - Unique prefix per run + full teardown, so it is safe to run
//!   repeatedly against a shared/dev database.

use axum_test::TestServer;
use serde_json::Value;
use sqlx::PgPool;
use star_common::AppState;

// ---------------------------------------------------------------------------
// Test harness
// ---------------------------------------------------------------------------

/// Unique-per-run prefix so parallel/repeat runs against a shared DB
/// never collide on the users.email / courses.course_code UNIQUE
/// constraints.
fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "crs-sis-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

/// Connect, run migrations, and build a TestServer over the courses
/// router exactly the way star-http assembles it. Returns None when
/// DATABASE_URL is unset so callers can skip cleanly.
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

    let server = TestServer::new(star_courses_router(state)).expect("build TestServer");
    let prefix = run_prefix();
    Some((server, pool, prefix))
}

/// Same merge pattern as star-http::build_api_router, restricted to the
/// courses router (it defines all routes under test).
fn star_courses_router(state: AppState) -> axum::Router {
    axum::Router::new()
        .merge(star_courses::router())
        .with_state(state)
}

/// Create a user with the given global role. The global role is
/// deliberately NOT `admin`: the port decides "site admin" from
/// `users.role = 'admin'`
/// (`migration/crates/star-permissions/src/check.rs`, `is_site_admin`),
/// and a site admin holds `manage_sis` in every account. The recording's
/// caller was an ordinary user whose account-admin rights came from the
/// `account_users` row, so the fixture reproduces that shape.
async fn seed_user(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO users (name, email, password_hash, role)
        VALUES ($1, $2, $3, 'teacher')
        RETURNING id
        "#,
    )
    .bind(name)
    .bind(format!("{prefix}-{name}@test.local"))
    .bind(star_auth::hash_password("pw-test-1234").expect("hash"))
    .fetch_one(pool)
    .await
    .expect("seed user")
}

/// Create a root account: `parent_account_id` stays NULL, so this
/// account is the root of its own chain, which is the account context
/// the recorded corpus was captured with.
async fn seed_root_account(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO accounts (name)
        VALUES ($1)
        RETURNING id
        "#,
    )
    .bind(format!("{prefix}-{name}"))
    .fetch_one(pool)
    .await
    .expect("seed root account")
}

/// Create a course inside the given account.
async fn seed_course_in_account(pool: &PgPool, prefix: &str, name: &str, account_id: i64) -> i64 {
    let id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO courses (name, course_code)
        VALUES ($1, $2)
        RETURNING id
        "#,
    )
    .bind(name)
    .bind(format!("{prefix}-{name}"))
    .fetch_one(pool)
    .await
    .expect("seed course");
    sqlx::query("UPDATE courses SET account_id = $1, workflow_state = 'available' WHERE id = $2")
        .bind(account_id)
        .bind(id)
        .execute(pool)
        .await
        .expect("put the course in its account");
    id
}

/// Give a user a teacher enrollment in a course, so the course shows up
/// in the caller's own course list.
async fn seed_course_teacher(pool: &PgPool, user_id: i64, course_id: i64) {
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'teacher')")
        .bind(user_id)
        .bind(course_id)
        .execute(pool)
        .await
        .expect("seed teacher course enrollment");
}

/// Make the user an admin of the account. Canvas' `manage_sis` belongs
/// to the account-admin role; the port resolves it from the same
/// `account_users` row.
async fn seed_account_admin(pool: &PgPool, account_id: i64, user_id: i64) {
    sqlx::query("INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'admin')")
        .bind(account_id)
        .bind(user_id)
        .execute(pool)
        .await
        .expect("seed account admin");
}

/// Mint a real bearer token the same way star-auth does at login time.
/// The token role claim is advisory; star-auth reloads the role from the
/// users table, so seeded roles are what the handlers actually see.
fn auth(user_id: i64) -> String {
    format!(
        "Bearer {}",
        star_auth::create_token(user_id, "teacher", "test-jwt-secret").expect("mint token")
    )
}

/// Delete every row created by this run.
async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query("DELETE FROM enrollments WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM account_users WHERE account_id IN (SELECT id FROM accounts WHERE name LIKE $1)")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM accounts WHERE name LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
}

/// GET /courses with the given bearer token. Asserts 200 and returns the
/// parsed JSON body.
async fn list_courses(server: &TestServer, token: &str) -> Value {
    let resp = server
        .get("/courses")
        .add_header(axum::http::header::AUTHORIZATION, token)
        .await;
    assert_eq!(
        resp.status_code(),
        200,
        "list should succeed; body: {}",
        resp.text()
    );
    resp.json()
}

/// The one course of this run inside the returned array.
fn our_course(body: &Value, prefix: &str, name: &str) -> Value {
    body.as_array()
        .expect("Canvas renders the courses index as a bare array")
        .iter()
        .find(|course| course["course_code"] == format!("{prefix}-{name}"))
        .unwrap_or_else(|| panic!("course {name} of this run is missing from the list"))
        .clone()
}

// ---------------------------------------------------------------------------
// The contract
// ---------------------------------------------------------------------------

/// ALLOWED: a caller who holds `manage_sis` gets the `sis_import_id`
/// key, with a null value when the course has no SIS batch.
///
/// This is the shape the recorded Canvas answer carries
/// (`"sis_import_id":null` in
/// `migration/rust/app-cases/http/courses-get-courses.body`), and the
/// shape the release fixture stopped reproducing because its account is
/// not the root account of the chain any more.
#[tokio::test]
async fn a_caller_with_manage_sis_gets_the_sis_import_id_key() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let root_account = seed_root_account(&pool, &prefix, "Root").await;
    let course = seed_course_in_account(&pool, &prefix, "Managed", root_account).await;
    let admin = seed_user(&pool, &prefix, "Admin").await;
    seed_account_admin(&pool, root_account, admin).await;
    seed_course_teacher(&pool, admin, course).await;

    let body = list_courses(&server, &auth(admin)).await;
    let listed = our_course(&body, &prefix, "Managed");

    // Canvas writes the key whenever the caller holds `manage_sis`, even
    // when the value is nil: `clear_unneeded_fields` only strips nil
    // values of `OPTIONAL_FIELDS`, and `sis_import_id` is not one of them
    // (`canvas-src/lib/api/v1/course_json.rb:99-101`, `:121-123`).
    assert!(
        listed.get("sis_import_id").is_some(),
        "a caller with manage_sis must get the sis_import_id key: {listed:?}"
    );
    assert!(
        listed["sis_import_id"].is_null(),
        "the course has no SIS batch, so the value is null: {listed:?}"
    );

    // The two keys Canvas writes under `read_sis`/`manage_sis` come with
    // it, and they are null for the same reason.
    assert!(listed.get("sis_course_id").is_some(), "{listed:?}");
    assert!(listed.get("integration_id").is_some(), "{listed:?}");

    cleanup(&pool, &prefix).await;
}

/// DENIED: a caller without `manage_sis` must not get the key at all.
///
/// Canvas never writes `sis_import_id` for such a caller, so the port
/// must not invent it — and must not leak the course's SIS batch either.
#[tokio::test]
async fn a_caller_without_manage_sis_gets_no_sis_import_id_key() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let root_account = seed_root_account(&pool, &prefix, "Root").await;
    let course = seed_course_in_account(&pool, &prefix, "Plain", root_account).await;
    let teacher = seed_user(&pool, &prefix, "Teacher").await;
    seed_course_teacher(&pool, teacher, course).await;

    let body = list_courses(&server, &auth(teacher)).await;
    let listed = our_course(&body, &prefix, "Plain");

    assert!(
        listed.get("sis_import_id").is_none(),
        "Canvas leaves sis_import_id out for a caller without manage_sis: {listed:?}"
    );

    cleanup(&pool, &prefix).await;
}
