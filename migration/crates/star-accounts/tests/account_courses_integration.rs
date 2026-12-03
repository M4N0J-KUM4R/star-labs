//! Integration tests for the account-scoped course listing
//! — `GET /api/v1/accounts/{id}/courses`.
//!
//! Exercises the real accounts router through axum-test against a real
//! Postgres.
//!
//! Conventions (mirrors the rest of the workspace):
//! - Skipped cleanly when DATABASE_URL is not set (prints SKIP and returns).
//! - Run with: DATABASE_URL=postgres://... cargo test -p star-accounts
//! - Uses a unique account-name / course-code / email prefix per run + full
//!   teardown so it is safe to run repeatedly against a shared/dev database.
//!
//! Characterization notes — behavior these tests pin:
//! - The checks run in Canvas' order, and the order decides the status
//!   codes. `get_context` loads the account before the action runs
//!   (`canvas-src/app/controllers/application_controller.rb:1507-1514`), so a
//!   missing account is a **404**, and only an account that exists can be a
//!   **403** (`accounts_controller.rb:806`).
//! - The course set is keyed on the root account. Canvas' `all_courses` is
//!   `has_many :all_courses, foreign_key: "root_account_id"`
//!   (`canvas-src/app/models/account.rb:44`), so a course of a sub-account
//!   is listed under the **root** account's listing and not under the
//!   sub-account's.
//! - The order is the course id, ascending: Canvas' default `order` is
//!   `"id"` (`accounts_controller.rb:820-899`).
//! - The default states are `created`, `claimed`, `available` and
//!   `completed` (`accounts_controller.rb:811`), so a deleted course is not
//!   listed unless `state=all` asks for it.
//! - The body is a bare JSON array and the pagination travels in the `Link`
//!   header. The header is absolute and carries `current`, `next` and
//!   `first` on a full page — never `last`, because Canvas pages this route
//!   without a total (`accounts_controller.rb:1042`).

use axum_test::TestServer;
use serde_json::Value;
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
        "acc-courses-{}-{}",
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

fn token_for(user_id: i64, role: &str) -> String {
    star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token")
}

fn auth(user_id: i64, role: &str) -> String {
    format!("Bearer {}", token_for(user_id, role))
}

/// Create a user directly in the DB. Returns user id.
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
async fn seed_account(pool: &PgPool, name: &str, parent: Option<i64>) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO accounts (name, parent_account_id, workflow_state)
        VALUES ($1, $2, 'active')
        RETURNING id
        "#,
    )
    .bind(name)
    .bind(parent)
    .fetch_one(pool)
    .await
    .expect("seed account")
}

/// Make the user an admin of the account.
async fn seed_account_user(pool: &PgPool, account_id: i64, user_id: i64) {
    sqlx::query(
        r#"
        INSERT INTO account_users (account_id, user_id, role, created_at, updated_at)
        VALUES ($1, $2, 'admin', NOW(), NOW())
        "#,
    )
    .bind(account_id)
    .bind(user_id)
    .execute(pool)
    .await
    .expect("seed account_user");
}

/// Create a course owned by `account_id`, with the `root_account_id` Canvas
/// keys `all_courses` on. Returns course id.
async fn seed_course(
    pool: &PgPool,
    prefix: &str,
    name: &str,
    account_id: i64,
    root_account_id: i64,
    workflow_state: &str,
) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO courses
            (name, course_code, account_id, root_account_id, workflow_state, created_at)
        VALUES ($1, $2, $3, $4, $5, NOW())
        RETURNING id
        "#,
    )
    .bind(name)
    .bind(format!("{prefix}-{name}"))
    .bind(account_id)
    .bind(root_account_id)
    .bind(workflow_state)
    .fetch_one(pool)
    .await
    .expect("seed course")
}

/// The stored values of a seeded course.
///
/// The port's derived fields — `storage_quota_mb`, `blueprint`,
/// `friendly_name`, `calendar` — have to be computed from rows like these,
/// so the values are given explicitly instead of left to the defaults.
#[derive(Clone)]
struct CourseValues {
    name: String,
    course_code: String,
    uuid: String,
    created_at: String,
    workflow_state: String,
    storage_quota: i64,
    time_zone: String,
    default_view: String,
    license: Option<String>,
    is_public: Option<bool>,
    enrollment_term_id: Option<i64>,
    grading_standard_id: Option<i64>,
    start_at: Option<String>,
    end_at: Option<String>,
    course_color: Option<String>,
    alt_name: Option<String>,
    sis_source_id: Option<String>,
    sis_batch_id: Option<i64>,
    integration_id: Option<String>,
    hide_final_grades: Option<bool>,
    is_public_to_auth_users: bool,
    template: bool,
    apply_assignment_group_weights: bool,
    homeroom_course: bool,
    restrict_enrollments_to_course_dates: bool,
    public_syllabus: bool,
    public_syllabus_to_auth: bool,
}

impl Default for CourseValues {
    fn default() -> Self {
        CourseValues {
            name: "Course".to_string(),
            course_code: "CODE".to_string(),
            uuid: "uuid-course".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            workflow_state: "available".to_string(),
            storage_quota: 500_000_000,
            time_zone: "UTC".to_string(),
            default_view: "modules".to_string(),
            license: None,
            is_public: None,
            enrollment_term_id: None,
            grading_standard_id: None,
            start_at: None,
            end_at: None,
            course_color: None,
            alt_name: None,
            sis_source_id: None,
            sis_batch_id: None,
            integration_id: None,
            hide_final_grades: None,
            is_public_to_auth_users: false,
            template: false,
            apply_assignment_group_weights: false,
            homeroom_course: false,
            restrict_enrollments_to_course_dates: false,
            public_syllabus: false,
            public_syllabus_to_auth: false,
        }
    }
}

/// Create a course with the given stored values. Returns course id.
async fn seed_course_with_values(
    pool: &PgPool,
    prefix: &str,
    values: &CourseValues,
    account_id: i64,
    root_account_id: i64,
) -> i64 {
    // The course settings hold the two fields Canvas keeps there and the
    // port's schema has no column for: the colour and the alternate name.
    let settings = serde_json::json!({
        "course_color": values.course_color,
        "alt_name": values.alt_name,
    });

    sqlx::query_scalar(
        r#"
        INSERT INTO courses
            (name, course_code, account_id, root_account_id, workflow_state, created_at,
             uuid, storage_quota, time_zone, default_view, license, is_public,
             enrollment_term_id, grading_standard_id, start_at, end_at, settings,
             sis_source_id, sis_batch_id, integration_id, hide_final_grades,
             is_public_to_auth_users, template, apply_assignment_group_weights,
             homeroom_course, restrict_enrollments_to_course_dates,
             public_syllabus, public_syllabus_to_auth)
        VALUES ($1, $2, $3, $4, $5, $6::timestamptz,
                $7, $8, $9, $10, $11, $12,
                $13, $14, $15::timestamptz, $16::timestamptz, $17,
                $18, $19, $20, $21,
                $22, $23, $24,
                $25, $26,
                $27, $28)
        RETURNING id
        "#,
    )
    .bind(&values.name)
    .bind(format!("{prefix}-{}", values.course_code))
    .bind(account_id)
    .bind(root_account_id)
    .bind(&values.workflow_state)
    .bind(&values.created_at)
    .bind(&values.uuid)
    .bind(values.storage_quota)
    .bind(&values.time_zone)
    .bind(&values.default_view)
    .bind(&values.license)
    .bind(values.is_public)
    .bind(values.enrollment_term_id)
    .bind(values.grading_standard_id)
    .bind(&values.start_at)
    .bind(&values.end_at)
    .bind(settings)
    .bind(&values.sis_source_id)
    .bind(values.sis_batch_id)
    .bind(&values.integration_id)
    .bind(values.hide_final_grades)
    .bind(values.is_public_to_auth_users)
    .bind(values.template)
    .bind(values.apply_assignment_group_weights)
    .bind(values.homeroom_course)
    .bind(values.restrict_enrollments_to_course_dates)
    .bind(values.public_syllabus)
    .bind(values.public_syllabus_to_auth)
    .fetch_one(pool)
    .await
    .expect("seed course")
}

/// Delete every row created by this run.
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

/// One `(rel, url)` pair of a `Link` header.
#[derive(Debug)]
struct Link {
    rel: String,
    url: String,
}

/// Parse a `Link` header into its pairs, in written order.
///
/// The header is `<url>; rel="name",<url>; rel="name"`.
fn parse_link(header: &str) -> Vec<Link> {
    header
        .split(',')
        .filter_map(|part| {
            let part = part.trim();
            let rest = part.strip_prefix('<')?;
            let (url, tail) = rest.split_once('>')?;
            let rel = tail
                .split(';')
                .filter_map(|parameter| parameter.trim().strip_prefix("rel="))
                .next()?
                .trim()
                .trim_matches('"')
                .to_string();
            Some(Link {
                rel,
                url: url.to_string(),
            })
        })
        .collect()
}

/// The keys of the first course of a raw body, in the order the body carries
/// them.
///
/// The order has to be read from the raw text: `serde_json::Value` sorts its
/// keys, so parsing the body into a `Value` would lose it.
fn first_course_keys(raw: &str) -> Vec<String> {
    let bytes = raw.as_bytes();
    let start = raw.find('{').expect("the first course object");
    let mut keys: Vec<String> = Vec::new();
    let mut depth = 0usize;
    let mut index = start;
    let mut in_string = false;
    let mut escaped = false;
    let mut is_key = false;
    let mut key_start = 0usize;
    let mut expect_key = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
                if is_key {
                    keys.push(raw[key_start..index].to_string());
                }
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' => {
                in_string = true;
                is_key = expect_key;
                key_start = index + 1;
                expect_key = false;
            }
            b'{' | b'[' => {
                depth += 1;
                if depth == 1 {
                    expect_key = true;
                }
            }
            b'}' | b']' => {
                if depth == 1 {
                    // The first course object ends here.
                    break;
                }
                depth -= 1;
            }
            b',' => {
                if depth == 1 {
                    expect_key = true;
                }
            }
            b':' => {
                expect_key = false;
            }
            _ => {}
        }
        index += 1;
    }
    keys
}

/// The page and page size a link URL carries.
fn link_page(url: &str) -> (i64, i64) {
    let query = url.split_once('?').map(|(_, query)| query).unwrap_or("");
    let mut page = 0;
    let mut per_page = 0;
    for pair in query.split('&') {
        match pair.split_once('=') {
            Some(("page", value)) => page = value.parse().unwrap_or(0),
            Some(("per_page", value)) => per_page = value.parse().unwrap_or(0),
            _ => {}
        }
    }
    (page, per_page)
}

/// The course ids of a listing body, in the order the body carries them.
fn course_ids(body: &Value) -> Vec<i64> {
    body.as_array()
        .expect("bare array body")
        .iter()
        .map(|course| course["id"].as_i64().expect("course id"))
        .collect()
}

// ---------------------------------------------------------------------------
// The recorded Canvas answer
// ---------------------------------------------------------------------------

/// The path of the recorded answer for this route.
fn recorded_body_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../rust/app-cases/http/accounts-get-accounts-courses.body")
}

/// The field order of the first course of the recorded Canvas answer.
///
/// The recorded body is the authority for the field set and the order
/// (`migration/rust/app-cases/http/accounts-get-accounts-courses.body`), so
/// the test reads it instead of repeating it. `None` when the recording is
/// not next to the crate.
fn recorded_course_keys() -> Option<Vec<String>> {
    let raw = std::fs::read_to_string(recorded_body_path()).ok()?;
    Some(first_course_keys(&raw))
}

/// The fields the recorded Canvas answer carries as `null`.
///
/// A field the recording carries as `null` is a field the port has to carry
/// as `null` too — it is a value, not an omission.
fn recorded_null_keys() -> Option<Vec<String>> {
    let raw = std::fs::read_to_string(recorded_body_path()).ok()?;
    let body: Value = serde_json::from_str(&raw).ok()?;
    let first = body.as_array()?.first()?;
    let object = first.as_object()?;
    Some(
        object
            .iter()
            .filter(|(_, value)| value.is_null())
            .map(|(key, _)| key.clone())
            .collect(),
    )
}

#[tokio::test]
async fn the_field_set_and_its_order_are_the_recorded_ones() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let Some(recorded_keys) = recorded_course_keys() else {
        println!("SKIP: the recorded body is not next to the crate");
        return;
    };
    let Some(recorded_nulls) = recorded_null_keys() else {
        println!("SKIP: the recorded body is not next to the crate");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let root = seed_account(&pool, &format!("{prefix}-Root"), None).await;
    seed_account_user(&pool, root, admin).await;
    seed_course_with_values(
        &pool,
        &prefix,
        &CourseValues {
            name: "Recorded Shape".to_string(),
            course_code: "SHAPE".to_string(),
            uuid: "uuid-recorded-shape-000000000000000".to_string(),
            ..Default::default()
        },
        root,
        root,
    )
    .await;

    let resp = server
        .get(&format!("/accounts/{root}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    // The field set and the order are the recorded ones — the recorded body
    // is the authority, so the test reads it rather than repeating it.
    let raw = resp.text();
    assert_eq!(
        first_course_keys(&raw),
        recorded_keys,
        "the field set and its order are the recorded ones"
    );

    // Every field the recording carries as `null` is carried as `null`: a
    // null is a value, not an omission.
    let body: Value = serde_json::from_str(&raw).expect("a JSON body");
    let first = body.as_array().expect("bare array body")[0]
        .as_object()
        .expect("a course object");
    for key in &recorded_nulls {
        assert!(first.contains_key(key), "the field {key} is there");
        assert!(first[key].is_null(), "the field {key} is null");
    }

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_values_are_computed_from_the_rows() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let root = seed_account(&pool, &format!("{prefix}-Root"), None).await;
    seed_account_user(&pool, root, admin).await;

    // A K5 account: Canvas only answers a course's friendly name on one
    // (`canvas-src/app/models/course.rb:4174`, `:4226-4228`).
    sqlx::query(
        "UPDATE accounts SET settings = jsonb_set(settings, '{enable_as_k5_account}', '{\"value\": true}'::jsonb) \
         WHERE id = $1",
    )
    .bind(root)
    .execute(&pool)
    .await
    .expect("make the account a K5 account");

    // Two courses whose rows differ everywhere the answer can differ.
    let first = seed_course_with_values(
        &pool,
        &prefix,
        &CourseValues {
            name: "Alpha".to_string(),
            course_code: "ALPHA".to_string(),
            uuid: "uuid-alpha-000000000000000000000".to_string(),
            created_at: "2026-01-02T03:04:05Z".to_string(),
            workflow_state: "available".to_string(),
            storage_quota: 250_000_000,
            time_zone: "America/Denver".to_string(),
            default_view: "modules".to_string(),
            alt_name: Some("Alpha the First".to_string()),
            ..Default::default()
        },
        root,
        root,
    )
    .await;

    let second = seed_course_with_values(
        &pool,
        &prefix,
        &CourseValues {
            name: "Bravo".to_string(),
            course_code: "BRAVO".to_string(),
            uuid: "uuid-bravo-000000000000000000000".to_string(),
            created_at: "2026-02-03T04:05:06Z".to_string(),
            workflow_state: "created".to_string(),
            storage_quota: 1_500_000_000,
            time_zone: "Europe/Berlin".to_string(),
            default_view: "assignments".to_string(),
            license: Some("private".to_string()),
            is_public: Some(true),
            enrollment_term_id: Some(42),
            grading_standard_id: Some(7),
            start_at: Some("2026-03-01T00:00:00Z".to_string()),
            end_at: Some("2026-04-01T00:00:00Z".to_string()),
            course_color: Some("red".to_string()),
            sis_source_id: Some("SIS-BRAVO".to_string()),
            sis_batch_id: Some(11),
            integration_id: Some("integration-bravo".to_string()),
            hide_final_grades: Some(true),
            is_public_to_auth_users: true,
            template: true,
            apply_assignment_group_weights: true,
            homeroom_course: true,
            restrict_enrollments_to_course_dates: true,
            public_syllabus: true,
            public_syllabus_to_auth: true,
            ..Default::default()
        },
        root,
        root,
    )
    .await;

    // The first course is a blueprint course: it has an ACTIVE master
    // template (`canvas-src/app/models/master_courses/master_template.rb:152-161`
    // and `canvas-src/lib/canvas/soft_deletable.rb:34`).
    sqlx::query(
        "INSERT INTO master_courses_master_templates \
         (course_id, full_course, workflow_state, root_account_id) \
         VALUES ($1, true, 'active', $2)",
    )
    .bind(first)
    .bind(root)
    .execute(&pool)
    .await
    .expect("seed the master template");

    let resp = server
        .get(&format!("/accounts/{root}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let listed = body.as_array().expect("bare array body");
    assert_eq!(listed.len(), 2, "the listing holds both courses");
    let alpha = &listed[0];
    let bravo = &listed[1];

    // The stored values come back as they are.
    assert_eq!(alpha["id"].as_i64(), Some(first));
    assert_eq!(bravo["id"].as_i64(), Some(second));
    assert_eq!(alpha["name"], "Alpha");
    assert_eq!(bravo["name"], "Bravo");
    assert_eq!(alpha["course_code"], format!("{prefix}-ALPHA"));
    assert_eq!(bravo["course_code"], format!("{prefix}-BRAVO"));
    assert_eq!(alpha["created_at"], "2026-01-02T03:04:05Z");
    assert_eq!(bravo["created_at"], "2026-02-03T04:05:06Z");
    assert_eq!(alpha["uuid"], "uuid-alpha-000000000000000000000");
    assert_eq!(bravo["uuid"], "uuid-bravo-000000000000000000000");
    assert_eq!(alpha["default_view"], "modules");
    assert_eq!(bravo["default_view"], "assignments");
    assert_eq!(alpha["time_zone"], "America/Denver");
    assert_eq!(bravo["time_zone"], "Europe/Berlin");
    assert_eq!(alpha["license"], Value::Null);
    assert_eq!(bravo["license"], "private");
    assert_eq!(alpha["is_public"], Value::Null);
    assert_eq!(bravo["is_public"], true);
    assert_eq!(alpha["enrollment_term_id"], Value::Null);
    assert_eq!(bravo["enrollment_term_id"], 42);
    assert_eq!(alpha["grading_standard_id"], Value::Null);
    assert_eq!(bravo["grading_standard_id"], 7);
    assert_eq!(alpha["start_at"], Value::Null);
    assert_eq!(bravo["start_at"], "2026-03-01T00:00:00Z");
    assert_eq!(alpha["end_at"], Value::Null);
    assert_eq!(bravo["end_at"], "2026-04-01T00:00:00Z");
    assert_eq!(alpha["course_color"], Value::Null);
    assert_eq!(bravo["course_color"], "red");
    assert_eq!(alpha["sis_course_id"], Value::Null);
    assert_eq!(bravo["sis_course_id"], "SIS-BRAVO");
    assert_eq!(alpha["sis_import_id"], Value::Null);
    assert_eq!(bravo["sis_import_id"], 11);
    assert_eq!(alpha["integration_id"], Value::Null);
    assert_eq!(bravo["integration_id"], "integration-bravo");
    assert_eq!(alpha["hide_final_grades"], false);
    assert_eq!(bravo["hide_final_grades"], true);
    assert_eq!(alpha["is_public_to_auth_users"], false);
    assert_eq!(bravo["is_public_to_auth_users"], true);
    assert_eq!(alpha["template"], false);
    assert_eq!(bravo["template"], true);
    assert_eq!(alpha["apply_assignment_group_weights"], false);
    assert_eq!(bravo["apply_assignment_group_weights"], true);
    assert_eq!(alpha["homeroom_course"], false);
    assert_eq!(bravo["homeroom_course"], true);
    assert_eq!(alpha["restrict_enrollments_to_course_dates"], false);
    assert_eq!(bravo["restrict_enrollments_to_course_dates"], true);
    assert_eq!(alpha["public_syllabus"], false);
    assert_eq!(bravo["public_syllabus"], true);
    assert_eq!(alpha["public_syllabus_to_auth"], false);
    assert_eq!(bravo["public_syllabus_to_auth"], true);

    // The derived values are computed, not copied.
    //
    // `storage_quota_mb` is the quota in **decimal** megabytes
    // (`canvas-src/config/initializers/decimal_megabyte.rb:20-23`), and the
    // division truncates.
    assert_eq!(alpha["storage_quota_mb"], 250);
    assert_eq!(bravo["storage_quota_mb"], 1500);
    // `workflow_state` is `Course#api_state`: a course stored as `created` is
    // reported as `unpublished` (`canvas-src/app/models/course.rb:1934-1938`).
    assert_eq!(alpha["workflow_state"], "available");
    assert_eq!(bravo["workflow_state"], "unpublished");
    // `blueprint` is the course's ACTIVE master template.
    assert_eq!(alpha["blueprint"], true);
    assert_eq!(bravo["blueprint"], false);
    // `friendly_name` is the `alt_name` setting, and only on a K5 account.
    assert_eq!(alpha["friendly_name"], "Alpha the First");
    assert_eq!(bravo["friendly_name"], Value::Null);
    // The calendar feed carries the course's own uuid.
    assert!(
        alpha["calendar"]["ics"]
            .as_str()
            .expect("the ics url")
            .ends_with("/feeds/calendars/course_uuid-alpha-000000000000000000000.ics"),
        "the ics url of the first course: {}",
        alpha["calendar"]
    );
    assert!(
        bravo["calendar"]["ics"]
            .as_str()
            .expect("the ics url")
            .ends_with("/feeds/calendars/course_uuid-bravo-000000000000000000000.ics"),
        "the ics url of the second course: {}",
        bravo["calendar"]
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The listing
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_listing_answers_the_recorded_shape() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let root = seed_account(&pool, &format!("{prefix}-Root"), None).await;
    let sub = seed_account(&pool, &format!("{prefix}-Sub"), Some(root)).await;
    seed_account_user(&pool, root, admin).await;

    // Ten courses of the root account and one of the sub-account: the root's
    // listing holds all eleven, because Canvas keys `all_courses` on the
    // course's `root_account_id` (`account.rb:44`).
    let mut root_courses = Vec::new();
    for index in 0..10 {
        let id = seed_course(
            &pool,
            &prefix,
            &format!("Root{index:02}"),
            root,
            root,
            "available",
        )
        .await;
        root_courses.push(id);
    }
    let sub_course = seed_course(&pool, &prefix, "SubCourse", sub, root, "available").await;

    // The first page holds ten courses, the eleventh is on the second page.
    let resp = server
        .get(&format!("/accounts/{root}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    // The body is a bare array, not an envelope.
    let raw = resp.text();
    let body: Value = serde_json::from_str(&raw).expect("a JSON body");
    let listed = body.as_array().expect("bare array body");
    assert_eq!(listed.len(), 10, "the first page holds ten courses");

    // The course id is the order, ascending (`accounts_controller.rb:820`).
    let ids = course_ids(&body);
    let mut expected = root_courses.clone();
    expected.push(sub_course);
    expected.sort_unstable();
    assert_eq!(ids, expected[..10]);

    // The field set and its order: Canvas' full course field set for this
    // route, in Canvas' order.
    assert_eq!(
        first_course_keys(&raw),
        vec![
            "id",
            "name",
            "course_code",
            "account_id",
            "created_at",
            "start_at",
            "default_view",
            "enrollment_term_id",
            "is_public",
            "grading_standard_id",
            "root_account_id",
            "uuid",
            "license",
            "grade_passback_setting",
            "end_at",
            "public_syllabus",
            "public_syllabus_to_auth",
            "storage_quota_mb",
            "is_public_to_auth_users",
            "homeroom_course",
            "course_color",
            "friendly_name",
            "apply_assignment_group_weights",
            "calendar",
            "time_zone",
            "blueprint",
            "template",
            "sis_course_id",
            "sis_import_id",
            "integration_id",
            "hide_final_grades",
            "workflow_state",
            "restrict_enrollments_to_course_dates"
        ],
        "the field set and its order"
    );

    // The `Link` header: absolute, and carrying `current`, `next` and
    // `first` — but no `last`, because the page is full and Canvas never
    // counted the rows (`accounts_controller.rb:1042`).
    let link_header = resp
        .headers()
        .get(axum::http::header::LINK)
        .expect("a Link header")
        .to_str()
        .expect("a text Link header")
        .to_string();
    let links = parse_link(&link_header);
    let rels: Vec<&str> = links.iter().map(|link| link.rel.as_str()).collect();
    assert_eq!(rels, vec!["current", "next", "first"], "{link_header}");
    for link in &links {
        assert!(
            link.url.starts_with("http://"),
            "the link names the origin: {link:?}"
        );
        assert!(
            link.url.contains(&format!("/accounts/{root}/courses")),
            "the link names the route: {link:?}"
        );
        assert_eq!(link_page(&link.url).1, 10, "the page size: {link:?}");
    }
    assert_eq!(link_page(&links[0].url).0, 1, "the current page");
    assert_eq!(link_page(&links[1].url).0, 2, "the next page");
    assert_eq!(link_page(&links[2].url).0, 1, "the first page");

    // The second page holds the eleventh course, and now the total is known,
    // so the header names the last page and drops `next`.
    let resp = server
        .get(&format!("/accounts/{root}/courses?page=2"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let listed = body.as_array().expect("bare array body");
    assert_eq!(listed.len(), 1, "the second page holds one course");
    assert_eq!(listed[0]["id"].as_i64(), Some(expected[10]));

    let link_header = resp
        .headers()
        .get(axum::http::header::LINK)
        .expect("a Link header")
        .to_str()
        .expect("a text Link header")
        .to_string();
    let links = parse_link(&link_header);
    let rels: Vec<&str> = links.iter().map(|link| link.rel.as_str()).collect();
    assert_eq!(
        rels,
        vec!["current", "prev", "first", "last"],
        "{link_header}"
    );
    assert_eq!(link_page(&links[3].url).0, 2, "the last page");

    // The sub-account's listing holds the course it owns — and none of the
    // root account's.
    let resp = server
        .get(&format!("/accounts/{sub}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let listed = body.as_array().expect("bare array body");
    assert_eq!(listed.len(), 1, "the sub-account's own course");
    assert_eq!(listed[0]["id"].as_i64(), Some(sub_course));

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_denied_actor_gets_canvas_denial() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let stranger = seed_user(&pool, &prefix, "Stranger", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;
    seed_course(&pool, &prefix, "Course", account, account, "available").await;

    // The account exists, but the caller holds no right on it: Canvas
    // answers 403 with this exact body
    // (`lib/authentication_methods.rb:413-426`).
    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(stranger, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert_eq!(
        resp.text(),
        r#"{"status":"unauthorized","errors":[{"message":"user not authorized to perform that action"}]}"#
    );

    // The account admin holds `read_course_list` (`true_for: AccountAdmin`),
    // so the same route answers for them.
    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn a_missing_account_is_a_404() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;

    // Canvas loads the account before it checks the right
    // (`application_controller.rb:1507-1514`), so a missing account is a
    // 404 — not a 403.
    let resp = server
        .get("/accounts/99999999/courses")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_tenant_boundary_holds() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let own = seed_account(&pool, &format!("{prefix}-Own"), None).await;
    let other = seed_account(&pool, &format!("{prefix}-Other"), None).await;
    seed_account_user(&pool, own, admin).await;
    seed_account_user(&pool, other, admin).await;

    let own_course = seed_course(&pool, &prefix, "OwnCourse", own, own, "available").await;
    let other_course = seed_course(&pool, &prefix, "OtherCourse", other, other, "available").await;

    let resp = server
        .get(&format!("/accounts/{own}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let text = resp.text();
    let body: Value = serde_json::from_str(&text).expect("a JSON body");
    let ids = course_ids(&body);
    assert_eq!(ids, vec![own_course]);
    // The other tenant's course is neither listed nor inferable: neither its
    // id nor its name appears anywhere in the answer.
    assert!(
        !ids.contains(&other_course),
        "the other tenant's course is not listed"
    );
    assert!(!text.contains("OtherCourse"), "the name is not leaked");
    assert!(
        !text.contains(&format!("\"id\":{other_course}")),
        "the id is not leaked"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_default_states_exclude_the_deleted_courses() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;

    let live = seed_course(&pool, &prefix, "Live", account, account, "available").await;
    let deleted = seed_course(&pool, &prefix, "Deleted", account, account, "deleted").await;
    let created = seed_course(&pool, &prefix, "Created", account, account, "created").await;

    // The default states are `created`, `claimed`, `available` and
    // `completed` (`accounts_controller.rb:811`), so the deleted course is
    // not listed.
    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let mut ids = course_ids(&body);
    ids.sort_unstable();
    let mut expected = vec![live, created];
    expected.sort_unstable();
    assert_eq!(ids, expected);

    // A course stored as `created` is answered as `unpublished`
    // (`app/models/course.rb:1934-1938`).
    let listed = body.as_array().expect("bare array body");
    let unpublished = listed
        .iter()
        .find(|course| course["id"].as_i64() == Some(created))
        .expect("the created course");
    assert_eq!(unpublished["workflow_state"], "unpublished");

    // `state=all` adds the deleted courses (`accounts_controller.rb:812`).
    let resp = server
        .get(&format!("/accounts/{account}/courses?state=all"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let mut ids = course_ids(&body);
    ids.sort_unstable();
    let mut expected = vec![live, created, deleted];
    expected.sort_unstable();
    assert_eq!(ids, expected);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_search_term_finds_the_courses() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;

    let wanted = seed_course(&pool, &prefix, "Wanted", account, account, "available").await;
    let other = seed_course(&pool, &prefix, "Other", account, account, "available").await;

    let resp = server
        .get(&format!("/accounts/{account}/courses?search_term=Want"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(course_ids(&body), vec![wanted]);
    assert!(!course_ids(&body).contains(&other));

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_sis_fields_are_absent_without_the_sis_rights() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;
    seed_course_with_values(
        &pool,
        &prefix,
        &CourseValues {
            name: "Sis".to_string(),
            course_code: "SIS".to_string(),
            uuid: "uuid-sis-00000000000000000000000".to_string(),
            sis_source_id: Some("SIS-42".to_string()),
            sis_batch_id: Some(11),
            integration_id: Some("integration-42".to_string()),
            ..Default::default()
        },
        account,
        account,
    )
    .await;

    // The account admin holds the SIS rights, so the three SIS fields are
    // carried (`canvas-src/lib/api/v1/course_json.rb:117-130`).
    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let raw = resp.text();
    let body: Value = serde_json::from_str(&raw).expect("a JSON body");
    let row = body.as_array().expect("bare array body")[0]
        .as_object()
        .expect("a course object");
    assert_eq!(row["sis_course_id"], "SIS-42", "the SIS id: {body}");
    assert_eq!(row["sis_import_id"], 11, "the SIS batch: {body}");
    assert_eq!(
        row["integration_id"], "integration-42",
        "the integration: {body}"
    );

    // Take the rights away. Role 6 is the built-in `AccountAdmin` role
    // (`star-db/migrations/0267_builtin_account_roles.sql`); `read_sis` and
    // `manage_sis` are `available_to: AccountAdmin`
    // (`star-permissions/src/registry.rs`), so an `enabled = false` override
    // takes them away.
    for permission in ["read_sis", "manage_sis"] {
        sqlx::query(
            "INSERT INTO role_overrides \
               (permission, enabled, locked, context_type, context_id, role_id) \
             VALUES ($1, false, true, 'Account', $2, 6)",
        )
        .bind(permission)
        .bind(account)
        .execute(&pool)
        .await
        .expect("seed the SIS override");
    }

    // Canvas leaves the key out entirely when the right is not held — the
    // field is not rendered with a null in it.
    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let raw = resp.text();
    let body: Value = serde_json::from_str(&raw).expect("a JSON body");
    let row = body.as_array().expect("bare array body")[0]
        .as_object()
        .expect("a course object");
    for absent in ["sis_course_id", "sis_import_id", "integration_id"] {
        assert!(
            row.get(absent).is_none(),
            "{absent} must not be rendered without the right: {body}"
        );
    }
    // The rest of the field set is unchanged: the row still carries the
    // thirty fields that do not need the right.
    assert_eq!(
        first_course_keys(&raw).len(),
        30,
        "the field set without the SIS rights: {body}"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_sis_course_id_is_searchable_only_with_sis_rights() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;

    // A course whose SIS course id is the search term. The course itself is
    // named something else, so only the SIS id can find it.
    let course: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO courses
            (name, course_code, account_id, root_account_id, workflow_state, sis_source_id)
        VALUES ($1, $2, $3, $3, 'available', 'SIS-42')
        RETURNING id
        "#,
    )
    .bind("SisCourse")
    .bind(format!("{prefix}-SisCourse"))
    .bind(account)
    .fetch_one(&pool)
    .await
    .expect("seed course with a SIS id");

    // The account admin holds `read_sis` (`true_for: AccountAdmin`,
    // `star-permissions/src/registry.rs`), so Canvas searches the SIS course
    // id as well (`accounts_controller.rb:1019-1022`).
    let resp = server
        .get(&format!("/accounts/{account}/courses?search_term=SIS-42"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = serde_json::from_str(&resp.text()).expect("a JSON body");
    assert_eq!(course_ids(&body), vec![course]);

    // Canvas only adds the SIS course id to the search when the account
    // grants the caller `:read_sis` or `:manage_sis`. Both are turned off
    // for the account admin here, so the SIS id is no longer searchable.
    // `read_sis` and `manage_sis` are `available_to: AccountAdmin`
    // (`config/initializers/permissions_registry.rb`), so an override for
    // that role is not locked and an `enabled = false` one takes the right
    // away. Role 6 is the built-in `AccountAdmin` role
    // (`star-db/migrations/0267_builtin_account_roles.sql`).
    for permission in ["read_sis", "manage_sis"] {
        sqlx::query(
            "INSERT INTO role_overrides \
               (permission, enabled, locked, context_type, context_id, role_id) \
             VALUES ($1, false, true, 'Account', $2, 6)",
        )
        .bind(permission)
        .bind(account)
        .execute(&pool)
        .await
        .expect("seed the SIS override");
    }

    let resp = server
        .get(&format!("/accounts/{account}/courses?search_term=SIS-42"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = serde_json::from_str(&resp.text()).expect("a JSON body");
    assert!(
        course_ids(&body).is_empty(),
        "the SIS course id is not searchable without the right: {body}"
    );

    // The course is still there under its own name.
    let resp = server
        .get(&format!(
            "/accounts/{account}/courses?search_term=SisCourse"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = serde_json::from_str(&resp.text()).expect("a JSON body");
    assert_eq!(course_ids(&body), vec![course]);

    for permission in ["read_sis", "manage_sis"] {
        sqlx::query(
            "DELETE FROM role_overrides \
             WHERE context_type = 'Account' AND context_id = $1 AND role_id = 6 \
               AND permission = $2",
        )
        .bind(account)
        .bind(permission)
        .execute(&pool)
        .await
        .expect("remove the SIS override");
    }

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn an_unknown_enrollment_type_is_a_bad_request() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;

    // Canvas answers a 400 for a value it does not know
    // (`accounts_controller.rb:917`).
    let resp = server
        .get(&format!(
            "/accounts/{account}/courses?enrollment_type[]=wizard"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 400, "body: {}", resp.text());
    assert_eq!(
        resp.text(),
        r#"{"message":"Invalid value provided to 'enrollment_type'"}"#
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_page_size_is_clamped_like_canvas() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;

    // `Api.per_page_for` (`lib/api.rb:399-403`) caps the page size at a
    // hundred and never lets it fall below one.
    let resp = server
        .get(&format!("/accounts/{account}/courses?per_page=1000"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let link_header = resp
        .headers()
        .get(axum::http::header::LINK)
        .expect("a Link header")
        .to_str()
        .expect("a text Link header")
        .to_string();
    let links = parse_link(&link_header);
    assert_eq!(link_page(&links[0].url).1, 100, "{link_header}");

    let resp = server
        .get(&format!("/accounts/{account}/courses?per_page=0"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let link_header = resp
        .headers()
        .get(axum::http::header::LINK)
        .expect("a Link header")
        .to_str()
        .expect("a text Link header")
        .to_string();
    let links = parse_link(&link_header);
    assert_eq!(link_page(&links[0].url).1, 1, "{link_header}");

    cleanup(&pool, &prefix).await;
}
