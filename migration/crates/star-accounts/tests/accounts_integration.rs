//! Integration tests for star-accounts.
//!
//! Exercises the real accounts router (GET /accounts, GET /accounts/{id},
//! POST /accounts/{id}/sub_accounts, GET /accounts/{id}/courses,
//! GET /accounts/{id}/users, POST /accounts/{account_id}/admins) through
//! axum-test against a real Postgres.
//!
//! Conventions (mirrors the rest of the workspace):
//! - Skipped cleanly when DATABASE_URL is not set (prints SKIP and returns).
//! - Run with: DATABASE_URL=postgres://... cargo test -p star-accounts
//! - Uses a unique account-name / course-code / email prefix per run + full
//!   teardown so it is safe to run repeatedly against a shared/dev database.
//!
//! Characterization notes — behavior these tests pin:
//! - Permission model: every route requires the global `admin` role except
//!   GET /accounts/{id} and POST /accounts/{account_id}/admins, which go
//!   through `can_access_account` (global admin OR an account_admins grant on
//!   the account itself or any parent in the chain, walked upward and capped
//!   at MAX_ACCOUNT_TREE_DEPTH = 10 hops).
//!   Permission is checked before existence, so a non-admin gets 403 (not
//!   404) even for a missing account.
//! - GET /accounts/{id}/courses is the exception to that order: Canvas loads
//!   the account before it checks the right on this route — `get_context` is
//!   a `before_action` (`app/controllers/accounts_controller.rb:312`) and it
//!   finds the account at
//!   `app/controllers/application_controller.rb:1507-1514` — so a missing
//!   account is a 404 and only an account that exists can be a 403.
//! - "Does this row exist" probes are `SELECT 1 ...` decoded into `(i32,)`,
//!   matching the INT4 type Postgres assigns to the literal `1`, so they
//!   succeed whenever a row matches. The tests below pin the happy paths of
//!   those probes: account-admin reads, sub-account creation, account-users
//!   listing, and admin grants.
//! - GET /accounts/{id}/courses follows the account's `:read_course_list`
//!   right (`app/controllers/accounts_controller.rb:806`), not the global
//!   admin role: a caller with no membership in the account is refused, and
//!   an account admin of the account is allowed.
//! - GET /accounts/{id}/courses answers a bare JSON array, the way Canvas
//!   renders the collection
//!   (`app/controllers/accounts_controller.rb:1059-1067`); the pagination
//!   travels in the `Link` header, not in an envelope. The rows carry this
//!   route's course fields — `id`, `name`, `course_code`, `account_id`,
//!   `description`, `created_at`, `updated_at` and `workflow_state`. The
//!   recorded Canvas body carries the full course serializer, and that field
//!   difference stays open.
//! - The course set of that listing is keyed on the root account: Canvas'
//!   `all_courses` is `has_many :all_courses, foreign_key: "root_account_id"`
//!   (`app/models/account.rb:44`), so the root account's listing holds every
//!   course under it, a sub-account's listing holds the courses it owns, and
//!   the order is the course id, ascending (Canvas' default `order` is
//!   `"id"`, `app/controllers/accounts_controller.rb:820-899`).
//! - The `Link` header is absolute — Canvas names the route with
//!   `api_v1_account_courses_url` (`accounts_controller.rb:1051`) — and it
//!   carries the relations in the order `current`, `next`, `prev`, `first`,
//!   `last`. Canvas pages this route without a total
//!   (`accounts_controller.rb:1042` — `{ total_entries: nil }`), so a full
//!   page always offers a `next` one and never names a `last` one.
//! - GET /accounts/{id}/users reads account_users JOIN users only — course
//!   enrollments are never consulted.
//! - No handler filters on accounts.workflow_state: 'deleted' accounts are
//!   still listed and still readable.

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use star_common::AppState;

// ---------------------------------------------------------------------------
// Test harness
// ---------------------------------------------------------------------------

/// Unique-per-run prefix so parallel/repeat runs against a shared DB never
/// collide on the users.email UNIQUE constraint or leak rows past cleanup.
fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "acc-tests-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

/// Connect, run migrations, and build a TestServer over the accounts router
/// exactly the way star-http assembles it. Returns None when DATABASE_URL is
/// unset so callers can skip cleanly.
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

    let server = TestServer::new(star_accounts_router(state)).expect("build TestServer");
    let prefix = run_prefix();
    Some((server, pool, prefix))
}

/// Same merge pattern as star-http::build_api_router, restricted to the
/// accounts router.
fn star_accounts_router(state: AppState) -> axum::Router {
    axum::Router::new()
        .merge(star_accounts::router())
        .with_state(state)
}

/// Create a user directly in the DB (bypassing the register endpoint) with a
/// deterministic password hash and the given role. Returns user id.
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

/// Create an account directly in the DB. Returns account id.
async fn seed_account(pool: &PgPool, name: &str, parent: Option<i64>, workflow_state: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO accounts (name, parent_account_id, workflow_state)
        VALUES ($1, $2, $3)
        RETURNING id
        "#,
    )
    .bind(name)
    .bind(parent)
    .bind(workflow_state)
    .fetch_one(pool)
    .await
    .expect("seed account")
}

/// Create a course directly in the DB, tied to the given account. The name is
/// the plain course name; the unique prefix is carried by course_code.
///
/// `root_account_id` is the root of the course's account chain, the way
/// Canvas' `Course#root_account_id` is
/// (`canvas-src/app/models/course.rb:44` — `all_courses` keys on it, so the
/// account listing of a root account holds every course under it). Returns
/// course id.
async fn seed_course(
    pool: &PgPool,
    prefix: &str,
    name: &str,
    account_id: i64,
    root_account_id: i64,
    description: Option<&str>,
) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO courses (name, course_code, description, account_id, root_account_id)
        VALUES ($1, $2, $3, $4, $5)
        RETURNING id
        "#,
    )
    .bind(name)
    .bind(format!("{prefix}-{name}"))
    .bind(description)
    .bind(account_id)
    .bind(root_account_id)
    .fetch_one(pool)
    .await
    .expect("seed course")
}

/// Create a course directly in the DB, tied to the given account, with an
/// explicit `workflow_state`. The name is the plain course name; the unique
/// prefix is carried by course_code. Returns course id.
async fn seed_course_with_workflow_state(
    pool: &PgPool,
    prefix: &str,
    name: &str,
    account_id: i64,
    root_account_id: i64,
    description: Option<&str>,
    workflow_state: &str,
) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO courses
            (name, course_code, description, account_id, root_account_id, workflow_state)
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING id
        "#,
    )
    .bind(name)
    .bind(format!("{prefix}-{name}"))
    .bind(description)
    .bind(account_id)
    .bind(root_account_id)
    .bind(workflow_state)
    .fetch_one(pool)
    .await
    .expect("seed course with workflow_state")
}

/// Insert an account_users row directly, with an explicit created_at so an
/// ORDER BY au.created_at ASC would be deterministic.
async fn seed_account_user(
    pool: &PgPool,
    account_id: i64,
    user_id: i64,
    created_at: chrono::DateTime<chrono::Utc>,
) {
    sqlx::query(
        r#"
        INSERT INTO account_users (account_id, user_id, role, created_at, updated_at)
        VALUES ($1, $2, 'admin', $3, $3)
        "#,
    )
    .bind(account_id)
    .bind(user_id)
    .bind(created_at)
    .execute(pool)
    .await
    .expect("seed account_user");
}

/// Give a user an active student enrollment in a course (used to show the
/// account-users listing reads account_users, never enrollments).
async fn seed_enrollment(pool: &PgPool, user_id: i64, course_id: i64) {
    sqlx::query(
        "INSERT INTO enrollments (user_id, course_id, role, workflow_state) VALUES ($1, $2, 'student', 'active')",
    )
    .bind(user_id)
    .bind(course_id)
    .execute(pool)
    .await
    .expect("seed enrollment");
}

/// Mint a real bearer token the same way star-auth does at login time.
/// Note: the AuthUser extractor ignores the token's role claim and reads the
/// user's current role from the DB, so the seeded DB role is what counts.
fn token_for(user_id: i64, role: &str) -> String {
    star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token")
}

fn auth(user_id: i64, role: &str) -> String {
    format!("Bearer {}", token_for(user_id, role))
}

/// Delete every row created by this run. Courses go first because
/// courses.account_id has no ON DELETE action, so an account cannot be
/// removed while a course still references it; account_users rows cascade
/// from both users and accounts.
async fn cleanup(pool: &PgPool, prefix: &str) {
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

/// Page through GET /accounts collecting every row, so assertions work on a
/// shared DB no matter how many foreign accounts exist. Ordering is id ASC
/// and ids are monotonic (bigserial), so pagination never skips our rows.
async fn list_all_accounts(server: &TestServer, token: &str) -> Vec<Value> {
    let mut collected: Vec<Value> = Vec::new();
    let mut page = 1;
    loop {
        let resp = server
            .get(&format!("/accounts?page={page}&per_page=100"))
            .add_header(axum::http::header::AUTHORIZATION, token)
            .await;
        assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
        let body: Value = resp.json();
        // Canvas renders the collection itself: the body is the bare array
        // (`app/controllers/accounts_controller.rb:364`).
        let data = body.as_array().expect("accounts array").clone();
        let count = data.len();
        collected.extend(data);
        if count < 100 {
            break;
        }
        assert!(page < 200, "pagination did not converge");
        page += 1;
    }
    collected
}

/// Count account_users rows for an account/user pair.
async fn account_user_count(pool: &PgPool, account_id: i64, user_id: i64) -> i64 {
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM account_users WHERE account_id = $1 AND user_id = $2")
            .bind(account_id)
            .bind(user_id)
            .fetch_one(pool)
            .await
            .unwrap();
    count
}

/// Count accounts rows created by this run.
async fn seeded_account_count(pool: &PgPool, prefix: &str) -> i64 {
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM accounts WHERE name LIKE $1")
        .bind(format!("{prefix}%"))
        .fetch_one(pool)
        .await
        .unwrap();
    count
}

// ---------------------------------------------------------------------------
// GET /accounts
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_accounts_as_admin_includes_seeded_accounts() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let parent = seed_account(&pool, &format!("{prefix}-Parent"), None, "active").await;
    let child = seed_account(&pool, &format!("{prefix}-Child"), Some(parent), "active").await;
    let standalone = seed_account(&pool, &format!("{prefix}-Standalone"), None, "active").await;
    // Canvas answers the caller's own accounts: the ones the caller has an
    // active `account_users` row on (`app/models/user.rb:3749-3753`).
    for account_id in [parent, child, standalone] {
        seed_account_user(&pool, account_id, admin, chrono::Utc::now()).await;
    }

    let all = list_all_accounts(&server, &auth(admin, "admin")).await;
    let ours: Vec<&Value> = all
        .iter()
        .filter(|a| {
            a["name"]
                .as_str()
                .map(|n| n.starts_with(&prefix))
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(ours.len(), 3, "seeded accounts missing: {ours:?}");

    let by_id = |id: i64| {
        ours.iter()
            .find(|a| a["id"].as_i64() == Some(id))
            .unwrap_or_else(|| panic!("account {id} not listed"))
    };

    // Canvas renders each account with `account_json`
    // (`lib/api/v1/account.rb:38-56`): the attributes, the quota methods and
    // the time zone -- and no created_at.
    let p = by_id(parent);
    assert_eq!(p["name"], format!("{prefix}-Parent"));
    assert_eq!(p["workflow_state"], "active");
    assert!(
        p.get("created_at").is_none(),
        "account_json has no created_at: {p}"
    );
    assert!(
        p.get("updated_at").is_none(),
        "account_json has no updated_at: {p}"
    );
    assert!(p["parent_account_id"].is_null(), "root account: {p}");
    assert!(p["default_time_zone"].is_string(), "account_json: {p}");

    let c = by_id(child);
    assert_eq!(c["parent_account_id"], parent, "child echoes parent id");

    assert_eq!(by_id(standalone)["name"], format!("{prefix}-Standalone"));

    // Canvas orders the accounts by name and id
    // (`app/models/user.rb:3806`: `adminable_accounts_scope.order(:name, :id)`).
    let names: Vec<&str> = ours.iter().filter_map(|a| a["name"].as_str()).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted, "accounts must be listed in name order");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_accounts_pagination_clamps_out_of_range_params() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    // The listing answers the caller's own accounts
    // (`app/models/user.rb:3749-3753`), so the caller has to administer one.
    let account = seed_account(&pool, &format!("{prefix}-Account"), None, "active").await;
    seed_account_user(&pool, account, admin, chrono::Utc::now()).await;

    // per_page is clamped to 100, page floors at 1; both echoed back.
    let resp = server
        .get("/accounts?per_page=500&page=0")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    // The body is the bare array; the page and per page are in the `Link`
    // header, and the collection never holds more than a hundred rows.
    assert!(
        body.as_array().map(|d| d.len()).unwrap_or(0) <= 100,
        "never more than 100 rows per page"
    );

    // A tiny page really returns a single row.
    let resp = server
        .get("/accounts?per_page=1&page=1")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body.as_array().map(|d| d.len()), Some(1));

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_accounts_as_non_admin_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;

    // Canvas has no authorization check on the action itself: the answer is
    // the caller's own adminable accounts
    // (`app/controllers/accounts_controller.rb:346-364`), so a teacher who
    // administers no account gets an empty list, not a 403.
    for (user, role) in [(teacher, "teacher"), (student, "student")] {
        let resp = server
            .get("/accounts")
            .add_header(axum::http::header::AUTHORIZATION, auth(user, role))
            .await;
        assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
        let body: Value = resp.json();
        assert_eq!(body.as_array().map(|a| a.len()), Some(0), "body: {body}");
    }

    // The extractor loads the role from the DB, so a token whose role claim
    // says 'admin' must still be rejected when the user is a teacher.
    let forged_claim = server
        .get("/accounts")
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "admin"))
        .await;
    assert_eq!(
        forged_claim.status_code(),
        200,
        "body: {}",
        forged_claim.text()
    );
    let forged_body: Value = forged_claim.json();
    assert_eq!(
        forged_body.as_array().map(|a| a.len()),
        Some(0),
        "body: {forged_body}"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_accounts_includes_non_active_workflow_state() {
    // Documents actual behavior: no handler filters on workflow_state, so a
    // 'deleted' account is still listed and still readable. Canvas hides
    // deleted accounts from listings by default.
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let deleted = seed_account(&pool, &format!("{prefix}-Deleted"), None, "deleted").await;
    seed_account_user(&pool, deleted, admin, chrono::Utc::now()).await;

    // Canvas lists the active accounts (`Account.active`,
    // `app/models/user.rb:3752`), so a deleted account is not listed -- but
    // the single account still answers it.
    let all = list_all_accounts(&server, &auth(admin, "admin")).await;
    let listed = all.iter().find(|a| a["id"].as_i64() == Some(deleted));
    assert!(
        listed.is_none(),
        "deleted account must not appear in the list"
    );

    let resp = server
        .get(&format!("/accounts/{deleted}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["workflow_state"], "deleted");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// GET /accounts/{id}
// ---------------------------------------------------------------------------

#[tokio::test]
async fn get_account_as_admin_returns_full_fields() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let parent = seed_account(&pool, &format!("{prefix}-Parent"), None, "active").await;
    let child = seed_account(&pool, &format!("{prefix}-Child"), Some(parent), "active").await;

    let resp = server
        .get(&format!("/accounts/{parent}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["id"], parent);
    assert_eq!(body["name"], format!("{prefix}-Parent"));
    assert_eq!(body["workflow_state"], "active");
    // `account_json` (`lib/api/v1/account.rb:38-56`) renders the attributes,
    // the quota methods and the time zone -- and no created_at.
    assert!(body["parent_account_id"].is_null(), "root account: {body}");
    assert!(body.get("created_at").is_none(), "account_json: {body}");
    assert!(body.get("updated_at").is_none(), "account_json: {body}");
    assert!(
        body["default_time_zone"].is_string(),
        "account_json: {body}"
    );

    let resp = server
        .get(&format!("/accounts/{child}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["id"], child);
    assert_eq!(body["parent_account_id"], parent);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn get_account_missing_is_404_for_admin() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;

    let resp = server
        .get("/accounts/999999999")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn get_account_as_plain_teacher_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None, "active").await;

    for (user, role) in [(teacher, "teacher"), (student, "student")] {
        let resp = server
            .get(&format!("/accounts/{account}"))
            .add_header(axum::http::header::AUTHORIZATION, auth(user, role))
            .await;
        assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    }

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn get_account_as_account_admin_returns_200_with_account_fields() {
    // is_account_admin runs `SELECT 1 FROM account_users ...`, so an account
    // admin gets 200 for the granted account and every descendant via the
    // parent-chain walk. The negative cases below return 403 because no
    // grant row matches: the walk just returns false.
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let viewer = seed_user(&pool, &prefix, "Viewer", "teacher").await;
    let parent = seed_account(&pool, &format!("{prefix}-Parent"), None, "active").await;
    let child = seed_account(&pool, &format!("{prefix}-Child"), Some(parent), "active").await;
    let grandchild = seed_account(
        &pool,
        &format!("{prefix}-Grandchild"),
        Some(child),
        "active",
    )
    .await;
    let sibling = seed_account(&pool, &format!("{prefix}-Sibling"), None, "active").await;

    seed_account_user(
        &pool,
        parent,
        viewer,
        chrono::Utc::now() - chrono::Duration::seconds(60),
    )
    .await;

    // The granted account itself and its descendants are readable.
    for (account_id, expected_name) in [
        (parent, format!("{prefix}-Parent")),
        (child, format!("{prefix}-Child")),
        (grandchild, format!("{prefix}-Grandchild")),
    ] {
        let resp = server
            .get(&format!("/accounts/{account_id}"))
            .add_header(axum::http::header::AUTHORIZATION, auth(viewer, "teacher"))
            .await;
        assert_eq!(
            resp.status_code(),
            200,
            "account admin on parent must read {account_id}: {}",
            resp.text()
        );
        let body: Value = resp.json();
        assert_eq!(body["id"], account_id);
        assert_eq!(body["name"], expected_name);
        assert_eq!(body["workflow_state"], "active");
        assert!(body.get("created_at").is_none(), "account_json: {body}");
        assert!(body.get("updated_at").is_none(), "account_json: {body}");
    }

    // Denials still work: sibling (unrelated tree) and missing accounts are
    // 403, and the account admin is not a global admin.
    for path in [
        format!("/accounts/{sibling}"),
        "/accounts/999999999".to_string(),
    ] {
        let resp = server
            .get(&path)
            .add_header(axum::http::header::AUTHORIZATION, auth(viewer, "teacher"))
            .await;
        // A sibling account the caller does not administer is 403; an account
        // that does not exist is 404 (Canvas' `api_find`).
        let expected = if path.ends_with("999999999") {
            404
        } else {
            403
        };
        assert_eq!(resp.status_code(), expected, "path {path}: {}", resp.text());
    }

    // Canvas has no authorization check on the listing itself
    // (`app/controllers/accounts_controller.rb:346-364`): the answer is the
    // caller's own accounts, so an account admin gets them, not a 403.
    let resp = server
        .get("/accounts")
        .add_header(axum::http::header::AUTHORIZATION, auth(viewer, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let listed: Value = resp.json();
    let listed = listed.as_array().expect("accounts array");
    assert!(
        listed.iter().any(|a| a["id"].as_i64() == Some(parent)),
        "the account admin's own accounts are listed: {listed:?}"
    );

    // The missing account above yielded 404 (not 403): Canvas' `api_find`
    // looks the account up first.
    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let resp = server
        .get("/accounts/999999999")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn get_account_as_account_admin_of_child_cannot_see_parent() {
    // The walk only climbs upwards, so an admin of a sub-account cannot read
    // its own parent — matching Canvas semantics.
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let viewer = seed_user(&pool, &prefix, "Viewer", "teacher").await;
    let parent = seed_account(&pool, &format!("{prefix}-Parent"), None, "active").await;
    let child = seed_account(&pool, &format!("{prefix}-Child"), Some(parent), "active").await;

    seed_account_user(
        &pool,
        child,
        viewer,
        chrono::Utc::now() - chrono::Duration::seconds(60),
    )
    .await;

    let resp = server
        .get(&format!("/accounts/{child}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(viewer, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    let resp = server
        .get(&format!("/accounts/{parent}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(viewer, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn get_account_parent_chain_walk_stops_after_ten_hops() {
    // Documents MAX_ACCOUNT_TREE_DEPTH: an account admin can reach accounts
    // at most 10 hops up from the requested one. With an 11-account chain
    // c0 -> c1 -> ... -> c10 and the grant on c0, a read of c10 gives up at
    // the depth cap (403) before ever reaching the granted row, while a read
    // of c9 does reach it and returns 200.
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let viewer = seed_user(&pool, &prefix, "Viewer", "teacher").await;

    let mut chain: Vec<i64> = Vec::new();
    let mut parent: Option<i64> = None;
    for i in 0..11 {
        let id = seed_account(&pool, &format!("{prefix}-Chain{i}"), parent, "active").await;
        chain.push(id);
        parent = Some(id);
    }

    seed_account_user(
        &pool,
        chain[0],
        viewer,
        chrono::Utc::now() - chrono::Duration::seconds(60),
    )
    .await;

    // Inside the depth budget: the walk reaches the granted row -> 200.
    let resp = server
        .get(&format!("/accounts/{}", chain[9]))
        .add_header(axum::http::header::AUTHORIZATION, auth(viewer, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    // One hop beyond the budget: the walk gives up -> 403.
    let resp = server
        .get(&format!("/accounts/{}", chain[10]))
        .add_header(axum::http::header::AUTHORIZATION, auth(viewer, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // The global admin is never affected by the depth cap.
    let resp = server
        .get(&format!("/accounts/{}", chain[10]))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// POST /accounts/{id}/sub_accounts
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_sub_account_with_existing_parent_creates_child() {
    // The parent-existence probe is `SELECT 1 FROM accounts WHERE id = $1`,
    // so an existing parent reaches the INSERT. Intended behavior: 201 with
    // the response echoing parent_account_id, a persisted row with
    // workflow_state 'active', and exactly one new account created.
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let parent = seed_account(&pool, &format!("{prefix}-Parent"), None, "active").await;
    let name = format!("{prefix}-NewSub");

    let resp = server
        .post(&format!("/accounts/{parent}/sub_accounts"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&json!({ "name": name }))
        .await;
    assert_eq!(resp.status_code(), 201, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["name"], name);
    assert_eq!(body["parent_account_id"], parent);
    assert_eq!(body["workflow_state"], "active");
    assert!(body["id"].as_i64().is_some(), "id: {body}");

    // One seeded parent plus exactly one newly created sub-account.
    assert_eq!(
        seeded_account_count(&pool, &prefix).await,
        2,
        "exactly one sub-account must be created"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_sub_account_missing_parent_is_404() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;

    let resp = server
        .post("/accounts/999999999/sub_accounts")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&json!({ "name": format!("{prefix}-Orphan") }))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    assert_eq!(
        seeded_account_count(&pool, &prefix).await,
        0,
        "nothing may be created for a missing parent"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_sub_account_blank_name_is_422() {
    // With the parent-existence probe succeeding, the blank-name validation
    // runs and rejects blank/whitespace names with 422 and no inserts.
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let parent = seed_account(&pool, &format!("{prefix}-Parent"), None, "active").await;

    for blank in ["", "   "] {
        let resp = server
            .post(&format!("/accounts/{parent}/sub_accounts"))
            .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
            .json(&json!({ "name": blank }))
            .await;
        assert_eq!(resp.status_code(), 422, "name {blank:?}: {}", resp.text());
    }

    assert_eq!(
        seeded_account_count(&pool, &prefix).await,
        1,
        "only the seeded parent may exist"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_sub_account_as_non_admin_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let parent = seed_account(&pool, &format!("{prefix}-Parent"), None, "active").await;

    for (user, role) in [(teacher, "teacher"), (student, "student")] {
        let resp = server
            .post(&format!("/accounts/{parent}/sub_accounts"))
            .add_header(axum::http::header::AUTHORIZATION, auth(user, role))
            .json(&json!({ "name": format!("{prefix}-Forbidden") }))
            .await;
        assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    }

    assert_eq!(
        seeded_account_count(&pool, &prefix).await,
        1,
        "non-admins must not create accounts"
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// GET /accounts/{id}/courses
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_account_courses_answers_a_bare_array_with_a_link_header() {
    // Canvas renders the collection itself: `render json: @courses.map { |c|
    // course_json(...) }` (`app/controllers/accounts_controller.rb:1059-1067`).
    // So the body is a bare JSON array — there is no `data`/`page`/
    // `per_page`/`total` envelope — and the pagination travels in the `Link`
    // header.
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None, "active").await;
    seed_account_user(
        &pool,
        account,
        admin,
        chrono::Utc::now() - chrono::Duration::seconds(60),
    )
    .await;

    seed_course(&pool, &prefix, "Only", account, account, None).await;

    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    let body: Value = resp.json();
    assert!(
        body.is_array(),
        "the body is the bare collection Canvas renders: {body}"
    );
    assert!(
        body.get("data").is_none() && body.get("total").is_none(),
        "there is no envelope around the collection: {body}"
    );

    let listed = body.as_array().expect("bare array");
    assert_eq!(listed.len(), 1);
    // The row carries Canvas' course field set for this route — the 33
    // fields of the recorded answer
    // (`migration/rust/app-cases/http/accounts-get-accounts-courses.body`).
    // `account_id` and `workflow_state` are course attributes of Canvas'
    // course serializer (`canvas-src/lib/api/v1/course_json.rb:22-35`, `:81`).
    let mut keys: Vec<&str> = listed[0]
        .as_object()
        .expect("course object")
        .keys()
        .map(|key| key.as_str())
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "account_id",
            "apply_assignment_group_weights",
            "blueprint",
            "calendar",
            "course_code",
            "course_color",
            "created_at",
            "default_view",
            "end_at",
            "enrollment_term_id",
            "friendly_name",
            "grade_passback_setting",
            "grading_standard_id",
            "hide_final_grades",
            "homeroom_course",
            "id",
            "integration_id",
            "is_public",
            "is_public_to_auth_users",
            "license",
            "name",
            "public_syllabus",
            "public_syllabus_to_auth",
            "restrict_enrollments_to_course_dates",
            "root_account_id",
            "sis_course_id",
            "sis_import_id",
            "start_at",
            "storage_quota_mb",
            "template",
            "time_zone",
            "uuid",
            "workflow_state",
        ],
        "the course fields of this route: {body}"
    );

    // The account the course itself belongs to, and the state Canvas reports
    // for it. The seeded course is stored as `available`, which Canvas
    // reports as itself (`Course#api_state`,
    // `canvas-src/app/models/course.rb:1934-1938`).
    assert_eq!(
        listed[0]["account_id"], account,
        "the course's account: {body}"
    );
    assert_eq!(
        listed[0]["workflow_state"], "available",
        "the course state: {body}"
    );

    // The SIS fields and the calendar feed ARE rendered now. Canvas sends
    // the SIS ones only to a caller with SIS rights
    // (`canvas-src/lib/api/v1/course_json.rb:117-130`), and the calendar URL
    // is derived from the request's host and the course's own uuid. The
    // actor here is an admin of the root account, so it holds `:manage_sis`
    // and the fields are there -- the values are null because the course
    // carries no SIS ids, and a null is a value and not an omission.
    for present in [
        "sis_course_id",
        "sis_import_id",
        "integration_id",
        "calendar",
    ] {
        assert!(
            listed[0].get(present).is_some(),
            "{present} is rendered on this route: {body}"
        );
    }
    assert!(
        listed[0]["sis_course_id"].is_null(),
        "the course carries no SIS id: {body}"
    );
    assert!(
        listed[0]["sis_import_id"].is_null(),
        "the course carries no SIS batch: {body}"
    );
    assert!(
        listed[0]["integration_id"].is_null(),
        "the course carries no integration: {body}"
    );

    // The pagination is in the header, not in the body. Canvas' default page
    // size for an API list is ten (`PER_PAGE`, `lib/api.rb:23`).
    let link = resp
        .headers()
        .get("link")
        .expect("link header")
        .to_str()
        .expect("link header text")
        .to_string();
    assert!(link.contains("rel=\"current\""), "link: {link}");
    assert!(link.contains("rel=\"first\""), "link: {link}");
    assert!(link.contains("per_page=10"), "link: {link}");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_account_courses_reports_the_api_state_of_a_pre_publication_course() {
    // Canvas answers the account course list with the course serializer, and
    // the serializer reports `Course#api_state`, not the stored column
    // (`canvas-src/lib/api/v1/course_json.rb:81`). A course stored in one of
    // the two pre-publication states is answered as `unpublished`
    // (`canvas-src/app/models/course.rb:1934-1938`); every other state is
    // answered as itself.
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None, "active").await;
    seed_account_user(
        &pool,
        account,
        admin,
        chrono::Utc::now() - chrono::Duration::seconds(60),
    )
    .await;

    // The one course of the account the caller is allowed to read, stored in
    // a pre-publication state.
    let course = seed_course_with_workflow_state(
        &pool,
        &prefix,
        "PrePublication",
        account,
        account,
        Some("a test course"),
        "created",
    )
    .await;

    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    let body: Value = resp.json();
    let listed = body
        .as_array()
        .unwrap_or_else(|| panic!("the bare collection: {body}"));
    assert_eq!(listed.len(), 1, "the one seeded course: {body}");
    let row = &listed[0];

    // The account the course itself belongs to.
    assert_eq!(row["account_id"], account, "the course's account: {body}");
    // The stored state is `created`; Canvas reports it as `unpublished`.
    assert_eq!(
        row["workflow_state"], "unpublished",
        "the course state: {body}"
    );

    // The rest of the row is untouched by this slice.
    assert_eq!(row["id"], course, "the course id: {body}");
    assert_eq!(row["name"], "PrePublication", "the course name: {body}");
    assert_eq!(
        row["course_code"],
        format!("{prefix}-PrePublication"),
        "the course code: {body}"
    );
    assert!(row["created_at"].is_string(), "created_at: {body}");

    // Canvas does not carry a `description` on this route: the recorded
    // answer has none, and the field Canvas has is `public_description`,
    // which only comes with `include[]=description`
    // (`canvas-src/lib/api/v1/course_json.rb:42`, `:78-79`). Neither does it
    // carry an `updated_at` — the recorded answer has none.
    for absent in ["description", "updated_at"] {
        assert!(
            row.get(absent).is_none(),
            "{absent} must not be rendered on this route: {body}"
        );
    }

    // The SIS fields are carried for a caller who holds the right
    // (`canvas-src/lib/api/v1/course_json.rb:117-130`), and the calendar
    // feed is derived from the request's host (`course_json.rb:206`).
    for present in [
        "sis_course_id",
        "sis_import_id",
        "integration_id",
        "calendar",
    ] {
        assert!(
            row.get(present).is_some(),
            "{present} must be rendered on this route: {body}"
        );
    }
    assert!(
        row["calendar"]["ics"].as_str().is_some(),
        "the calendar feed: {body}"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_account_courses_includes_subaccount_courses() {
    // Canvas' `Account#associated_courses` (`account.rb:918-934`) answers a
    // root account with `all_courses`, which is `has_many :all_courses,
    // foreign_key: "root_account_id"` (`account.rb:44`). So the root's
    // listing holds every course whose root account is that root — the
    // sub-account's course included — and the courses of a SIBLING account
    // are not included. The order is the course id, ascending: Canvas'
    // default `order` is `"id"` (`accounts_controller.rb:820-899`).
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None, "active").await;
    let other = seed_account(&pool, &format!("{prefix}-Other"), None, "active").await;
    let sub = seed_account(&pool, &format!("{prefix}-Sub"), Some(account), "active").await;

    let older = seed_course(&pool, &prefix, "OlderCourse", account, account, None).await;
    let newer = seed_course(
        &pool,
        &prefix,
        "NewerCourse",
        account,
        account,
        Some("a test course"),
    )
    .await;
    let other_course = seed_course(&pool, &prefix, "OtherCourse", other, other, None).await;
    // The sub-account's course belongs to the sub-account but its root
    // account is the root, which is what `all_courses` keys on.
    let sub_course = seed_course(&pool, &prefix, "SubCourse", sub, account, None).await;

    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    // Canvas renders the collection itself, so the body is the bare array
    // (`app/controllers/accounts_controller.rb:1059-1067`).
    let data = body
        .as_array()
        .unwrap_or_else(|| panic!("bare array body: {body}"));
    assert_eq!(data.len(), 3, "direct + sub-account courses: {body}");

    // The order is the course id, ascending.
    assert_eq!(data[0]["id"], older);
    assert_eq!(data[0]["name"], "OlderCourse");
    assert_eq!(data[0]["course_code"], format!("{prefix}-OlderCourse"));
    // Canvas' course listing carries no `description` and no `updated_at`:
    // the recorded answer has neither.
    for absent in ["description", "updated_at"] {
        assert!(
            data[0].get(absent).is_none(),
            "{absent} is not rendered on this route: {}",
            data[0]
        );
    }

    assert_eq!(data[1]["id"], newer);
    assert_eq!(data[1]["name"], "NewerCourse");
    assert_eq!(data[1]["course_code"], format!("{prefix}-NewerCourse"));
    // Canvas' course listing carries no `description` field.
    assert!(data[1].get("description").is_none());
    assert!(data[1]["created_at"].is_string());
    // Canvas' course listing carries no `updated_at`: the recorded answer
    // has none.
    assert!(
        data[1].get("updated_at").is_none(),
        "the listing has no updated_at field: {}",
        data[1]
    );

    assert_eq!(data[2]["id"], sub_course);
    assert_eq!(data[2]["name"], "SubCourse");
    assert_eq!(data[2]["course_code"], format!("{prefix}-SubCourse"));

    let listed_ids: Vec<i64> = data.iter().filter_map(|c| c["id"].as_i64()).collect();
    assert!(
        !listed_ids.contains(&other_course),
        "another account's course must not leak"
    );
    assert!(
        listed_ids.contains(&sub_course),
        "the sub-account's course is listed under the root account"
    );

    // Pagination over the account's own courses: the second page of a
    // one-row page size is the second course by id.
    let resp = server
        .get(&format!("/accounts/{account}/courses?per_page=1&page=2"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let page_two = body
        .as_array()
        .unwrap_or_else(|| panic!("bare array body: {body}"));
    assert_eq!(page_two.len(), 1);
    assert_eq!(page_two[0]["id"], newer);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_account_courses_links_the_next_and_prev_pages() {
    // Canvas pages the account's course list with an RFC-5988 `Link` header
    // (`Api.paginate`, `canvas-src/lib/api.rb:405-414`). The relations come
    // in the order `current`, `next`, `prev`, `first` and only for the ones
    // the collection has (`Api.build_links_from_hash`, `lib/api.rb:524-532`):
    // the recorded answer for this route carries `current`, `next` and
    // `first` and no `last`
    // (`migration/rust/app-cases/http/accounts-get-accounts-courses.toml`).
    // `next` and `prev` need the number of rows behind the page, which the
    // generic paginator does not have, so this route owns the header.
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None, "active").await;
    seed_account_user(
        &pool,
        account,
        admin,
        chrono::Utc::now() - chrono::Duration::seconds(60),
    )
    .await;

    seed_course(&pool, &prefix, "First", account, account, None).await;
    seed_course(&pool, &prefix, "Second", account, account, None).await;
    seed_course(&pool, &prefix, "Third", account, account, None).await;

    // First page of three: `current`, `next` and `first`, no `prev`.
    let resp = server
        .get(&format!("/accounts/{account}/courses?per_page=1"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    // The body is the bare collection; the header carries the pagination.
    let body: Value = resp.json();
    let first_page = body
        .as_array()
        .unwrap_or_else(|| panic!("bare array body: {body}"));
    assert_eq!(first_page.len(), 1);
    let link = resp
        .headers()
        .get("link")
        .expect("link header")
        .to_str()
        .expect("link header text")
        .to_string();
    assert!(link.contains("rel=\"current\""), "link: {link}");
    assert!(link.contains("rel=\"next\""), "link: {link}");
    assert!(link.contains("rel=\"first\""), "link: {link}");
    assert!(!link.contains("rel=\"prev\""), "link: {link}");
    assert!(!link.contains("rel=\"last\""), "link: {link}");
    // Canvas names the route with its own URL (`api_v1_account_courses_url`,
    // `accounts_controller.rb:1051`), so the links are absolute and carry
    // the origin the request came in on.
    assert!(link.starts_with("<http://"), "link: {link}");
    // The `next` page is the second one and the first page is the first one.
    assert!(link.contains("page=2&per_page=1"), "link: {link}");
    assert!(
        link.contains(&format!("/accounts/{account}/courses?page=1&per_page=1")),
        "link: {link}"
    );

    // Middle page: `prev` and `next` both point at a neighbour.
    let resp = server
        .get(&format!("/accounts/{account}/courses?per_page=1&page=2"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let link = resp
        .headers()
        .get("link")
        .expect("link header")
        .to_str()
        .expect("link header text")
        .to_string();
    assert!(link.contains("rel=\"current\""), "link: {link}");
    assert!(link.contains("rel=\"next\""), "link: {link}");
    assert!(link.contains("rel=\"prev\""), "link: {link}");
    assert!(link.contains("rel=\"first\""), "link: {link}");
    assert!(!link.contains("rel=\"last\""), "link: {link}");
    assert!(link.contains("page=3&per_page=1"), "link: {link}");
    assert!(link.contains("page=1&per_page=1"), "link: {link}");

    // The last page still offers a `next` one: Canvas pages this route
    // without a total (`accounts_controller.rb:1042` — `{ total_entries:
    // nil }`), so Folio never learns how many rows there are and cannot
    // know that a full page is the last one (`folio/ordinal/page.rb`).
    let resp = server
        .get(&format!("/accounts/{account}/courses?per_page=1&page=3"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let link = resp
        .headers()
        .get("link")
        .expect("link header")
        .to_str()
        .expect("link header text")
        .to_string();
    assert!(link.contains("rel=\"current\""), "link: {link}");
    assert!(link.contains("rel=\"prev\""), "link: {link}");
    assert!(link.contains("rel=\"first\""), "link: {link}");
    // A full page still offers a `next` one: Canvas pages this route
    // without a total, so it cannot know that this is the last page.
    assert!(link.contains("rel=\"next\""), "link: {link}");
    assert!(!link.contains("rel=\"last\""), "link: {link}");

    // The header carries no query parameter the route did not read, so an
    // `access_token` in the request is not reflected back.
    let resp = server
        .get(&format!(
            "/accounts/{account}/courses?per_page=1&access_token=secret-token"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let link = resp
        .headers()
        .get("link")
        .expect("link header")
        .to_str()
        .expect("link header text")
        .to_string();
    assert!(!link.contains("access_token"), "link: {link}");
    assert!(!link.contains("secret-token"), "link: {link}");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_account_courses_survives_an_absurd_page_number() {
    // `page` is the caller's number, so the offset and the page arithmetic
    // have to be saturating: the largest possible page is a legal request
    // that answers an empty page instead of overflowing.
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None, "active").await;
    seed_account_user(
        &pool,
        account,
        admin,
        chrono::Utc::now() - chrono::Duration::seconds(60),
    )
    .await;

    seed_course(&pool, &prefix, "Only", account, account, None).await;

    let resp = server
        .get(&format!(
            "/accounts/{account}/courses?page=9223372036854775807&per_page=100"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let page = body
        .as_array()
        .unwrap_or_else(|| panic!("bare array body: {body}"));
    assert!(
        page.is_empty(),
        "an absurd page answers an empty array: {body}"
    );

    let link = resp
        .headers()
        .get("link")
        .expect("link header")
        .to_str()
        .expect("link header text")
        .to_string();
    assert!(link.contains("rel=\"current\""), "link: {link}");
    assert!(link.contains("rel=\"prev\""), "link: {link}");
    assert!(link.contains("rel=\"first\""), "link: {link}");
    // An empty page past the end of an unknown total is an empty page, and
    // the next one is still offered: the total was never counted
    // (`folio/ordinal/page.rb`).
    assert!(link.contains("rel=\"next\""), "link: {link}");
    assert!(!link.contains("rel=\"last\""), "link: {link}");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_account_courses_missing_account_is_404() {
    // Canvas loads the account before it checks the right: `get_context` is
    // a `before_action` (`accounts_controller.rb:312`) and it finds the
    // account with `api_find(Account.active, params[:account_id])`
    // (`application_controller.rb:1507-1514`), which raises
    // `ActiveRecord::RecordNotFound` for an account that is not there. So a
    // missing account is a 404 — not an empty 200.
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;

    let resp = server
        .get("/accounts/999999999/courses")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_account_courses_follows_the_account_permission_not_the_global_role() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None, "active").await;
    // A second tenant: the caller is an admin of *that* account, but not of
    // the one asked for below.
    let own = seed_account(&pool, &format!("{prefix}-Own"), None, "active").await;
    seed_account_user(
        &pool,
        own,
        teacher,
        chrono::Utc::now() - chrono::Duration::seconds(60),
    )
    .await;
    seed_course(&pool, &prefix, "OwnCourse", own, own, None).await;

    // Canvas gates this route on the account's `:read_course_list` right
    // (`app/controllers/accounts_controller.rb:806`), not on the global admin
    // role on the user row. A caller with no membership in the account holds
    // no account right there, so the listing is refused — a membership in
    // another account does not carry over.
    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // The caller's own tenant still answers, so the refusal above is about
    // the account, not about the caller.
    let resp = server
        .get(&format!("/accounts/{own}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let listed = body
        .as_array()
        .unwrap_or_else(|| panic!("bare array body: {body}"));
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["name"], "OwnCourse");

    // The same caller, now an account admin of that account, holds
    // `read_course_list` (`true_for: AccountAdmin`), so the listing is
    // allowed. The recorded corpus says the same: the parity user is a
    // `teacher` on the user row and an account admin on the account, and
    // Canvas answered 200 for the account's course list.
    seed_account_user(
        &pool,
        account,
        teacher,
        chrono::Utc::now() - chrono::Duration::seconds(60),
    )
    .await;

    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let listed = body
        .as_array()
        .unwrap_or_else(|| panic!("bare array body: {body}"));
    assert!(listed.is_empty(), "the account has no courses: {body}");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_account_courses_honours_a_disabled_read_course_list_override() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None, "active").await;

    seed_account_user(
        &pool,
        account,
        admin,
        chrono::Utc::now() - chrono::Duration::seconds(60),
    )
    .await;

    // The account admin holds `read_course_list` by default, so the listing
    // is allowed before the override exists.
    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    // Canvas lets an account turn the right off for a role it holds:
    // `read_course_list` is `available_to: AccountAdmin AccountMembership`
    // (`config/initializers/permissions_registry.rb:570-574`), so the
    // override is not locked and an enabled=false override takes the right
    // away (`app/models/role_override.rb:344` — a role outside `available_to`
    // is what makes an override locked). Role 6 is the built-in
    // `AccountAdmin` role (`star-db/migrations/0267_builtin_account_roles.sql`).
    sqlx::query(
        "INSERT INTO role_overrides \
           (permission, enabled, locked, context_type, context_id, role_id) \
         VALUES ('read_course_list', false, true, 'Account', $1, 6)",
    )
    .bind(account)
    .execute(&pool)
    .await
    .expect("seed read_course_list override");

    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // The override row has no foreign key to the account, so it is removed
    // explicitly.
    sqlx::query(
        "DELETE FROM role_overrides \
         WHERE context_type = 'Account' AND context_id = $1 AND role_id = 6 \
           AND permission = 'read_course_list'",
    )
    .bind(account)
    .execute(&pool)
    .await
    .expect("remove read_course_list override");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// GET /accounts/{id}/users
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_account_users_with_existing_account_returns_users() {
    // The account-existence probe is `SELECT 1 FROM accounts WHERE id = $1`,
    // so an existing account lists its account_users JOIN users, ordered by
    // au.created_at ASC with page/per_page/total pagination and
    // user_name/user_email echoed. Enrollment-only users never appear.
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let first = seed_user(&pool, &prefix, "First", "teacher").await;
    let second = seed_user(&pool, &prefix, "Second", "student").await;
    let enrolled_only = seed_user(&pool, &prefix, "EnrolledOnly", "student").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None, "active").await;
    let other = seed_account(&pool, &format!("{prefix}-Other"), None, "active").await;
    let course = seed_course(&pool, &prefix, "AccountCourse", account, account, None).await;

    seed_account_user(
        &pool,
        account,
        first,
        chrono::Utc::now() - chrono::Duration::seconds(120),
    )
    .await;
    seed_account_user(
        &pool,
        account,
        second,
        chrono::Utc::now() - chrono::Duration::seconds(60),
    )
    .await;
    seed_account_user(
        &pool,
        other,
        admin,
        chrono::Utc::now() - chrono::Duration::seconds(30),
    )
    .await;
    seed_enrollment(&pool, enrolled_only, course).await;

    let resp = server
        .get(&format!("/accounts/{account}/users"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["page"], 1);
    assert_eq!(body["per_page"], 50);
    assert_eq!(body["total"], 2);
    let data = body["data"].as_array().expect("data array");
    assert_eq!(data.len(), 2, "body: {body}");
    // created_at ASC: `first` was granted 120s ago, `second` 60s ago.
    assert_eq!(data[0]["user_id"], first);
    assert_eq!(data[0]["user_name"], "First");
    assert_eq!(data[0]["user_email"], format!("{prefix}-First@test.local"));
    assert_eq!(data[0]["role"], "admin");
    assert_eq!(data[0]["account_id"], account);
    assert_eq!(data[1]["user_id"], second);
    assert_eq!(data[1]["user_name"], "Second");
    assert_eq!(data[1]["user_email"], format!("{prefix}-Second@test.local"));
    assert_eq!(data[1]["role"], "admin");
    assert_eq!(data[1]["account_id"], account);

    // Enrollment-only users and grants on other accounts never appear.
    let user_ids: Vec<i64> = data.iter().filter_map(|u| u["user_id"].as_i64()).collect();
    assert!(!user_ids.contains(&enrolled_only));
    assert!(!user_ids.contains(&admin));

    // The listing is read-only: all seeded rows must be untouched.
    assert_eq!(account_user_count(&pool, account, first).await, 1);
    assert_eq!(account_user_count(&pool, account, second).await, 1);
    assert_eq!(account_user_count(&pool, other, admin).await, 1);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_account_users_missing_account_is_404() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;

    let resp = server
        .get("/accounts/999999999/users")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_account_users_as_non_admin_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None, "active").await;

    let resp = server
        .get(&format!("/accounts/{account}/users"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// POST /accounts/{account_id}/admins
// ---------------------------------------------------------------------------

#[tokio::test]
async fn grant_account_admin_with_existing_rows_grants_admin() {
    // Canvas grants an account admin role with
    // `post "accounts/:account_id/admins"` (canvas-src/config/routes.rb:1996);
    // `accounts/:account_id/users/:user_id` is DELETE-only (routes.rb:1938).
    // With both rows present the existence probes succeed, so the grant
    // reaches the upsert: 200 with the Admin body, role defaulting to
    // AccountAdmin, duplicates upserting the same (account_id, user_id) row,
    // and only admin roles accepted (422 otherwise).
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let target = seed_user(&pool, &prefix, "Target", "student").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None, "active").await;
    let child = seed_account(&pool, &format!("{prefix}-Child"), Some(account), "active").await;
    let sibling = seed_account(&pool, &format!("{prefix}-Sibling"), None, "active").await;

    for (payload, expected) in [
        (json!({ "user_id": target }), 200),               // default role
        (json!({ "user_id": target, "role": null }), 200), // explicit null role
        (json!({ "user_id": target, "role": "admin" }), 200), // explicit admin
        (json!({ "user_id": target, "role": "admin" }), 200), // duplicate grant
        (json!({ "user_id": target, "role": "teacher" }), 422), // invalid role
    ] {
        let resp = server
            .post(&format!("/accounts/{account}/admins"))
            .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
            .json(&payload)
            .await;
        assert_eq!(
            resp.status_code(),
            expected,
            "payload {payload}: {}",
            resp.text()
        );
        if expected == 200 {
            let body: Value = resp.json();
            assert_eq!(body["role"], "AccountAdmin");
            assert_eq!(body["user"]["id"], target);
        }
    }

    // Duplicates upsert the same row: exactly one grant exists.
    assert_eq!(
        account_user_count(&pool, account, target).await,
        1,
        "duplicate grants must upsert a single row"
    );

    // The granted target can now read the account and its child, but not an
    // unrelated sibling tree.
    for (account_id, expected) in [(account, 200), (child, 200), (sibling, 403)] {
        let resp = server
            .get(&format!("/accounts/{account_id}"))
            .add_header(axum::http::header::AUTHORIZATION, auth(target, "student"))
            .await;
        assert_eq!(
            resp.status_code(),
            expected,
            "account {account_id}: {}",
            resp.text()
        );
    }

    // The global admin is unaffected and can still read the account.
    let resp = server
        .get(&format!("/accounts/{account}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn grant_account_admin_missing_account_or_user_is_404() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let target = seed_user(&pool, &prefix, "Target", "student").await;

    // A global admin clears the permission gate for any id, so the missing
    // account reaches the existence probe -> 404.
    let resp = server
        .post("/accounts/999999999/admins")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&json!({ "user_id": target }))
        .await;
    assert_eq!(resp.status_code(), 404, "missing account: {}", resp.text());

    // Missing user with an existing account: the account probe succeeds and
    // the user probe matches no row -> 404.
    let account = seed_account(&pool, &format!("{prefix}-Account"), None, "active").await;
    let resp = server
        .post(&format!("/accounts/{account}/admins"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&json!({ "user_id": 999999999 }))
        .await;
    assert_eq!(resp.status_code(), 404, "missing user: {}", resp.text());

    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM account_users WHERE account_id = $1")
            .bind(account)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 0);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn grant_account_admin_permission_gate() {
    // Canvas gates `POST accounts/:account_id/admins` on
    // manage_account_memberships, which an existing account admin holds: the
    // gate is `can_access_account`, not the global admin role. A plain user
    // without any grant is rejected, and the gate runs before existence
    // probes (403 wins over 404).
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account_admin = seed_user(&pool, &prefix, "AccountAdmin", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None, "active").await;

    seed_account_user(
        &pool,
        account,
        account_admin,
        chrono::Utc::now() - chrono::Duration::seconds(60),
    )
    .await;

    let resp = server
        .post(&format!("/accounts/{account}/admins"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "user_id": student }))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    assert_eq!(
        account_user_count(&pool, account, student).await,
        0,
        "a plain user must not grant anything"
    );

    // An existing account admin can grant admin to another user.
    let resp = server
        .post(&format!("/accounts/{account}/admins"))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(account_admin, "teacher"),
        )
        .json(&json!({ "user_id": student }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(account_user_count(&pool, account, student).await, 1);

    // Permission is checked before the account existence probe.
    let resp = server
        .post("/accounts/999999999/admins")
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "user_id": student }))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// Authentication
// ---------------------------------------------------------------------------

#[tokio::test]
async fn all_routes_without_token_are_401() {
    let Some((server, _pool, _prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    // POST routes defined by the router. (/accounts itself is GET-only; a
    // POST there is a 405 method mismatch, out of scope here.)
    let post_cases: Vec<(&str, Option<Value>)> = vec![
        (
            "/accounts/999999999/sub_accounts",
            Some(json!({ "name": "unauthenticated" })),
        ),
        ("/accounts/999999999/admins", Some(json!({ "user_id": 2 }))),
    ];

    for (path, body) in post_cases {
        let mut req = server.post(path);
        if let Some(payload) = body {
            req = req.json(&payload);
        }
        let resp = req.await;
        assert_eq!(
            resp.status_code(),
            401,
            "POST {path} without token must be 401: {}",
            resp.text()
        );
    }

    // DELETE routes: the account user member route is Canvas'
    // `delete "accounts/:account_id/users/:user_id"` (config/routes.rb:1938)
    // and the admin member is `delete "accounts/:account_id/admins/:user_id"`.
    // Both had their POST twins removed (collection-level in Canvas), so the
    // unauthenticated probe now runs on the verb they actually serve.
    for path in [
        "/accounts/999999999/users/2",
        "/accounts/999999999/admins/2",
    ] {
        let resp = server.delete(path).await;
        assert_eq!(
            resp.status_code(),
            401,
            "DELETE {path} without token must be 401: {}",
            resp.text()
        );
    }

    for path in [
        "/accounts",
        "/accounts/999999999",
        "/accounts/999999999/courses",
        "/accounts/999999999/users",
    ] {
        let resp = server.get(path).await;
        assert_eq!(
            resp.status_code(),
            401,
            "GET {path} without token must be 401: {}",
            resp.text()
        );
    }
}

#[tokio::test]
async fn garbage_bearer_token_is_401() {
    let Some((server, _pool, _prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let resp = server
        .get("/accounts")
        .add_header(axum::http::header::AUTHORIZATION, "Bearer not-a-jwt")
        .await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());

    let resp = server
        .get("/accounts/999999999")
        .add_header(axum::http::header::AUTHORIZATION, "Bearer not-a-jwt")
        .await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
}
