//! Integration tests for star-courses.
//!
//! Exercises the real courses router (GET/POST /courses, POST
//! /accounts/{id}/courses, GET/PUT/DELETE /courses/{id}, POST/GET
//! /courses/{id}/enrollments, DELETE /courses/{id}/enrollments/{userId})
//! through axum-test against a real Postgres.
//!
//! Conventions (mirrors star-enrollments/tests/enrollments_integration.rs):
//! - Skipped cleanly when DATABASE_URL is not set (prints SKIP and returns).
//! - Run with: DATABASE_URL=postgres://... cargo test -p star-courses
//! - Uses a unique email/course_code prefix per run + full teardown so it is
//!   safe to run repeatedly against a shared/dev database.
//!
//! Parity notes recorded while writing these tests (not fixed here):
//! - Canvas uses workflow states created/unpublished/available/completed/
//!   deleted; this crate accepts only available|unpublished|completed|deleted
//!   and defaults to 'available' (a new course is immediately published).
//! - PUT cannot clear nullable fields: None means "keep existing value".
//! - DELETE /courses/{id}/enrollments/{userId} hard-deletes ALL role rows
//!   (student AND teacher) for that user, and hard-deletes rows whose
//!   workflow_state is 'deleted'.
//!
//! Former INT4 bug fixed in star-courses/src/lib.rs:477 and :487:
//! POST /courses/{id}/enrollments used to decode `SELECT 1` (Postgres INT4)
//! into (i64,), so whenever the course existed the handler failed with a
//! database decode error and returned 500 — before role validation,
//! duplicate handling, or the insert. The probes now decode (i32,) like the
//! rest of the workspace, and `create_enrollment_for_existing_course_*`
//! guards against the regression.

use axum_test::TestServer;
use serde_json::{json, Value};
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
        "crs-tests-{}-{}",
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

/// Create a course directly in the DB. Returns course id.
async fn seed_course(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar(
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
    .expect("seed course")
}

/// Create an account directly in the DB. Returns account id.
async fn seed_account(pool: &PgPool, prefix: &str, name: &str) -> i64 {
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
    .expect("seed account")
}

/// Make a user an admin of an account, the way Canvas' `account_users` does.
///
/// `create_courses` is an ACCOUNT permission
/// (`canvas-src/app/models/account.rb:1741-1742`), so a course can only be
/// created by somebody the account admits as an admin.
async fn seed_account_admin(pool: &PgPool, user_id: i64, account_id: i64) {
    sqlx::query("INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'admin')")
        .bind(account_id)
        .bind(user_id)
        .execute(pool)
        .await
        .expect("seed account admin");
}

/// Give a user a teacher enrollment in a course. Course-scoped teacher
/// permissions (update course, manage enrollments) require an actual
/// teacher enrollment, not only a global users.role value.
async fn seed_course_teacher(pool: &PgPool, user_id: i64, course_id: i64) {
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'teacher')")
        .bind(user_id)
        .bind(course_id)
        .execute(pool)
        .await
        .expect("seed teacher course enrollment");
}

/// Give a user an enrollment in a course with the given role. Used to seed
/// state for read/delete tests: POST /courses/{id}/enrollments is currently
/// unusable end-to-end (INT4 decode bug, see the regression test).
async fn seed_enrollment(pool: &PgPool, user_id: i64, course_id: i64, role: &str) {
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, $3)")
        .bind(user_id)
        .bind(course_id)
        .bind(role)
        .execute(pool)
        .await
        .expect("seed enrollment");
}

/// Mint a real bearer token the same way star-auth does at login time.
/// The token role claim is advisory; star-auth reloads the role from the
/// users table, so seeded roles are what the handlers actually see.
fn token_for(user_id: i64, role: &str) -> String {
    star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token")
}

fn auth(user_id: i64, role: &str) -> String {
    format!("Bearer {}", token_for(user_id, role))
}

/// Delete every row created by this run (users cascade to enrollments;
/// courses are hard-deleted by code prefix, then accounts by name prefix).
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

/// GET /courses with the given bearer token and query string. Asserts 200
/// and returns the parsed JSON body.
async fn list_courses(server: &TestServer, token: &str, query: &str) -> Value {
    let mut path = "/courses".to_string();
    if !query.is_empty() {
        path.push('?');
        path.push_str(query);
    }
    let resp = server
        .get(&path)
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

/// GET /courses/{id}/enrollments with the given bearer token and query
/// string. Asserts 200 and returns the parsed JSON body.
async fn list_course_enrollments(
    server: &TestServer,
    token: &str,
    course_id: i64,
    query: &str,
) -> Value {
    let mut path = format!("/courses/{course_id}/enrollments");
    if !query.is_empty() {
        path.push('?');
        path.push_str(query);
    }
    let resp = server
        .get(&path)
        .add_header(axum::http::header::AUTHORIZATION, token)
        .await;
    assert_eq!(
        resp.status_code(),
        200,
        "list enrollments should succeed; body: {}",
        resp.text()
    );
    resp.json()
}

/// Extract this run's course rows from the `GET /courses` array by
/// course_code prefix (the DB is shared and may contain unrelated courses).
///
/// Canvas' index actions render the serializer's array directly --
/// `courses_json` is `courses.map { |course| course_json(...) }`
/// (canvas-src/lib/api/v1/course.rb:73-75) -- so there is no `data` envelope
/// to index into.
fn our_courses<'a>(page: &'a Value, prefix: &str) -> Vec<&'a Value> {
    page.as_array()
        .expect("GET /courses returns a JSON array")
        .iter()
        .filter(|c| {
            c["course_code"]
                .as_str()
                .is_some_and(|code| code.starts_with(prefix))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// POST /accounts/{id}/courses — Canvas' only API course-creation route
// (canvas-src/config/routes.rb:1231; there is no bare `post "courses"` in the
// ApiRouteSet::V1 block, so every create here is account-scoped)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_course_by_an_account_admin_returns_200_with_canvas_json_and_persists() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let account = seed_account(&pool, &prefix, "NewCourseAccount").await;
    let code = format!("{prefix}-NewCourse");
    seed_account_admin(&pool, teacher, account).await;

    let resp = server
        .post(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({
            "name": "Rust 101",
            "course_code": code,
            "description": "Intro to Rust",
            "start_at": "2026-01-10T09:00:00Z",
            "end_at": "2026-05-01T17:00:00Z",
            "syllabus_body": "<p>read the book</p>"
        }))
        .await;

    // Canvas renders the created course with `render json: course_json(...)`
    // and NO status (`canvas-src/app/controllers/courses_controller.rb:1052`),
    // so the answer is a plain 200.
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let id = body["id"].as_i64().expect("course id");

    // Response is the Canvas course JSON, not a table echo: `name`,
    // `course_code`, `workflow_state` and the dates are in
    // `Api::V1::CourseJson::BASE_ATTRIBUTES`
    // (canvas-src/lib/api/v1/course_json.rb:22-35), while `description`,
    // `syllabus_body` and `updated_at` are not course_json keys at all
    // (`syllabus_body` arrives only with `include[]=syllabus_body`).
    assert_eq!(body["name"], "Rust 101");
    assert_eq!(body["course_code"], code);
    // A new course is born in the workflow state `created`
    // (`canvas-src/app/models/course.rb:1898-1899`) and the API reports that
    // as `unpublished` (`api_state`, `course.rb:1934-1938`).
    assert_eq!(body["workflow_state"], "unpublished", "default state");
    assert_eq!(body["start_at"], "2026-01-10T09:00:00Z");
    assert_eq!(body["end_at"], "2026-05-01T17:00:00Z");
    assert!(
        body["created_at"].is_string(),
        "created_at must be present: {body}"
    );
    assert!(
        body["uuid"].is_string(),
        "Course#assign_uuid runs before_save, so uuid is never null: {body}"
    );
    assert!(
        body["calendar"]["ics"]
            .as_str()
            .is_some_and(|url| url.ends_with(".ics")),
        "calendar.ics is an unconditional course_json key: {body}"
    );
    for absent in ["description", "syllabus_body", "updated_at"] {
        assert!(
            body.get(absent).is_none(),
            "{absent} is not a Canvas course_json key: {body}"
        );
    }

    // Row actually persisted in the DB.
    let row: Option<(String, String, Option<String>, String)> = sqlx::query_as(
        "SELECT name, course_code, description, workflow_state FROM courses WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&pool)
    .await
    .unwrap();
    let (name, ccode, desc, ws) = row.expect("course row");
    assert_eq!(
        (name.as_str(), ccode.as_str(), ws.as_str()),
        ("Rust 101", code.as_str(), "created")
    );
    assert_eq!(desc.as_deref(), Some("Intro to Rust"));

    // Creating a course auto-creates a teacher enrollment for the creator.
    let teacher_rows: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM enrollments WHERE course_id = $1 AND user_id = $2 AND role = 'teacher'",
    )
    .bind(id)
    .bind(teacher)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(teacher_rows.0, 1, "creator must get a teacher enrollment");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_course_as_admin_succeeds() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let account = seed_account(&pool, &prefix, "AdminAccount").await;

    let resp = server
        .post(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&json!({ "name": "Admin Course", "course_code": format!("{prefix}-AdminCourse") }))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["name"], "Admin Course");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_course_by_a_teacher_who_is_not_an_account_admin_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    // `create_courses` is an ACCOUNT permission
    // (`canvas-src/app/models/account.rb:1741-1742`), so being a teacher
    // somewhere is not enough: the account must admit the caller as an admin.
    let teacher = seed_user(&pool, &prefix, "CourseTeacher", "teacher").await;
    let account = seed_account(&pool, &prefix, "TeacherTargetAccount").await;

    let resp = server
        .post(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "name": "Hack 101", "course_code": format!("{prefix}-Hack101") }))
        .await;

    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // Nothing was created.
    let rows: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM courses WHERE account_id = $1")
        .bind(account)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows.0, 0, "a refused create writes nothing");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_course_as_student_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let account = seed_account(&pool, &prefix, "StudentTargetAccount").await;

    let resp = server
        .post(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "name": "Hack 101", "course_code": format!("{prefix}-Hack101") }))
        .await;

    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // Nothing was created.
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count.0, 0);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_course_blank_name_becomes_the_unnamed_course() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let account = seed_account(&pool, &prefix, "NoNameAccount").await;
    seed_account_admin(&pool, teacher, account).await;

    // Canvas fills the blanks itself (`Course#assert_defaults`,
    // `canvas-src/app/models/course.rb:1527-1538`): a blank name becomes
    // "Unnamed Course" and the course code is derived from it.
    let resp = server
        .post(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "name": "   ", "course_code": format!("{prefix}-NoName") }))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["name"], "Unnamed Course");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_course_blank_course_code_is_derived_from_the_name() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let account = seed_account(&pool, &prefix, "BlankCodeAccount").await;
    seed_account_admin(&pool, teacher, account).await;

    // `Course#assert_defaults`: an empty course code is derived from the
    // name — the first word, plus the first following word that carries a
    // digit (`canvas-src/app/models/course.rb:1531-1537`).
    let resp = server
        .post(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "name": "Some Course", "course_code": "" }))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["course_code"], "Some");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_course_invalid_workflow_state_is_422() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let account = seed_account(&pool, &prefix, "StateAccount").await;
    seed_account_admin(&pool, teacher, account).await;

    let resp = server
        .post(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({
            "name": "State Course",
            "course_code": format!("{prefix}-StateCourse"),
            "workflow_state": "not-a-state"
        }))
        .await;

    assert_eq!(resp.status_code(), 422, "body: {}", resp.text());
    assert!(
        resp.text().contains("workflow_state"),
        "message should name the field: {}",
        resp.text()
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_course_with_no_body_is_the_unnamed_course() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let account = seed_account(&pool, &prefix, "EmptyBodyAccount").await;

    // The recorded corpus sends NO body and NO content type at all
    // (`migration/rust/app-cases/http/courses-post-accounts-courses.toml`).
    // Canvas answers that with the course "Unnamed Course" and the course
    // code "Unnamed" — `Course#assert_defaults`,
    // `canvas-src/app/models/course.rb:1527-1538`.
    let resp = server
        .post(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["name"], "Unnamed Course");
    assert_eq!(body["course_code"], "Unnamed");
    assert_eq!(body["workflow_state"], "unpublished");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// POST /accounts/{id}/courses — the account must exist (Canvas answers 404)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_course_via_account_alias_returns_200_and_sets_account_id() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let account = seed_account(&pool, &prefix, "AliasAccount").await;
    seed_account_admin(&pool, teacher, account).await;
    let code = format!("{prefix}-AliasCourse");

    let resp = server
        .post(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({
            "name": "Alias 101",
            "course_code": code,
            "description": "created through the account alias"
        }))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let id = body["id"].as_i64().expect("course id");
    assert_eq!(body["name"], "Alias 101");
    assert_eq!(body["course_code"], code);
    assert_eq!(body["workflow_state"], "unpublished", "default state");

    // The row is owned by the requested account.
    let row: (Option<i64>,) = sqlx::query_as("SELECT account_id FROM courses WHERE id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row.0, Some(account));

    // Side effect of every Canvas course create: creator gets a teacher
    // enrollment.
    let teacher_rows: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM enrollments WHERE course_id = $1 AND user_id = $2 AND role = 'teacher'",
    )
    .bind(id)
    .bind(teacher)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(teacher_rows.0, 1, "creator must get a teacher enrollment");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_course_via_account_alias_missing_account_is_404() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let code = format!("{prefix}-NoSuchAccountCourse");

    let resp = server
        .post(&format!("/accounts/{}/courses", i64::MAX))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "name": "No Account Course", "course_code": code }))
        .await;

    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    // Nothing was created.
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM courses WHERE course_code = $1")
        .bind(&code)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count.0, 0);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_course_via_account_alias_as_student_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let account = seed_account(&pool, &prefix, "AliasStudentAccount").await;
    let code = format!("{prefix}-StudentAliasCourse");

    let resp = server
        .post(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "name": "Student Alias Course", "course_code": code }))
        .await;

    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // Nothing was created.
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM courses WHERE course_code = $1")
        .bind(&code)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count.0, 0);

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// GET /courses (list)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_as_enrolled_teacher_sees_only_their_non_deleted_courses() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;

    // Seed six live enrollments plus one deleted course with an enrollment.
    // Course-creation authorization is independent of listing visibility.
    for name in ["ListA", "ListB", "ListC", "ListD", "ListE", "ListF"] {
        let course = seed_course(&pool, &prefix, name).await;
        seed_course_teacher(&pool, teacher, course).await;
    }
    let deleted_course = seed_course(&pool, &prefix, "ListDeleted").await;
    seed_course_teacher(&pool, teacher, deleted_course).await;
    sqlx::query("UPDATE courses SET workflow_state = 'deleted' WHERE id = $1")
        .bind(deleted_course)
        .execute(&pool)
        .await
        .unwrap();

    let unrelated_admin = list_courses(&server, &auth(admin, "admin"), "").await;
    assert!(our_courses(&unrelated_admin, &prefix).is_empty());

    let body = list_courses(&server, &auth(teacher, "teacher"), "").await;
    let all = body.as_array().expect(
        "Canvas renders the courses index as a bare array, not a {data, page, total} envelope",
    );

    // Only this run's courses are counted (shared DB may hold others).
    let ours = our_courses(&body, &prefix);
    assert_eq!(
        ours.len(),
        6,
        "6 live courses, soft-deleted excluded: {ours:?}"
    );
    let list_a = ours
        .iter()
        .find(|course| course["course_code"] == format!("{prefix}-ListA"))
        .expect("ListA is visible to its teacher enrollment");
    assert_eq!(list_a["enrollments"][0]["type"], "teacher");
    assert_eq!(list_a["enrollments"][0]["role"], "TeacherEnrollment");
    assert!(list_a.get("sis_course_id").is_some());
    assert!(list_a.get("integration_id").is_some());
    assert!(list_a.get("sis_import_id").is_none());
    assert!(
        ours.iter().all(|c| c["workflow_state"] != "deleted"),
        "soft-deleted course must not be listed"
    );
    assert!(
        all.len() >= ours.len(),
        "the array must include this run's visible courses"
    );

    // `page`/`per_page` still limit the rows; Canvas pages the array itself.
    let page2 = list_courses(&server, &auth(teacher, "teacher"), "page=2&per_page=2").await;
    assert_eq!(page2.as_array().expect("array").len(), 2);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_as_non_admin_sees_only_enrolled_courses() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let enrolled = seed_course(&pool, &prefix, "EnrolledIn").await;
    let not_enrolled = seed_course(&pool, &prefix, "NotEnrolledIn").await;
    let unpublished = seed_course(&pool, &prefix, "UnpublishedIn").await;
    sqlx::query("UPDATE courses SET workflow_state = 'unpublished' WHERE id = $1")
        .bind(unpublished)
        .execute(&pool)
        .await
        .unwrap();

    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student')")
        .bind(student)
        .bind(enrolled)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student')")
        .bind(student)
        .bind(unpublished)
        .execute(&pool)
        .await
        .unwrap();

    let body = list_courses(&server, &auth(student, "student"), "").await;
    let ours = our_courses(&body, &prefix);
    assert_eq!(ours.len(), 1, "only the enrolled course: {ours:?}");
    assert_eq!(ours[0]["course_code"], format!("{prefix}-EnrolledIn"));
    assert_eq!(
        body.as_array().expect("array").len(),
        1,
        "a student sees only available courses by default"
    );
    assert_eq!(ours[0]["enrollments"][0]["type"], "student");
    assert_eq!(ours[0]["enrollments"][0]["role"], "StudentEnrollment");
    assert_eq!(ours[0]["id"], enrolled);
    assert_ne!(ours[0]["id"], unpublished);
    assert_ne!(ours[0]["id"], not_enrolled);

    // Observer defaults follow the same available-only visibility rule.
    let observer = seed_user(&pool, &prefix, "Observer", "observer").await;
    for course in [enrolled, unpublished] {
        sqlx::query(
            "INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'observer')",
        )
        .bind(observer)
        .bind(course)
        .execute(&pool)
        .await
        .unwrap();
    }
    let observer_body = list_courses(&server, &auth(observer, "observer"), "").await;
    let observer_ours = our_courses(&observer_body, &prefix);
    assert_eq!(observer_ours.len(), 1);
    assert_eq!(observer_ours[0]["id"], enrolled);

    // A teacher who is not enrolled anywhere sees nothing (scoping is by
    // enrollment, not by global role).
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let body = list_courses(&server, &auth(teacher, "teacher"), "").await;
    let ours = our_courses(&body, &prefix);
    assert_eq!(
        ours.len(),
        0,
        "un-enrolled teacher sees no courses: {ours:?}"
    );

    let admin_body = list_courses(&server, &auth(admin, "admin"), "").await;
    assert_eq!(
        our_courses(&admin_body, &prefix).len(),
        0,
        "site-wide admin with no enrollments does not get a global course dump"
    );
    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn course_list_emits_sis_fields_only_for_canvas_sis_permissions() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account_admin = seed_user(&pool, &prefix, "SisAccountAdmin", "teacher").await;
    let student = seed_user(&pool, &prefix, "SisStudent", "student").await;
    let account = seed_account(&pool, &prefix, "SisRoot").await;
    let course = seed_course(&pool, &prefix, "SisFields").await;
    sqlx::query("UPDATE courses SET account_id = $1, root_account_id = $1 WHERE id = $2")
        .bind(account)
        .bind(course)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'admin')")
        .bind(account)
        .bind(account_admin)
        .execute(&pool)
        .await
        .unwrap();
    seed_course_teacher(&pool, account_admin, course).await;
    seed_enrollment(&pool, student, course, "student").await;
    sqlx::query(
        "UPDATE courses SET sis_source_id = 'SIS-COURSE', sis_batch_id = 42, integration_id = 'INT-COURSE' WHERE id = $1",
    )
    .bind(course)
    .execute(&pool)
    .await
    .unwrap();

    let admin_body = list_courses(&server, &auth(account_admin, "teacher"), "").await;
    let admin_course = our_courses(&admin_body, &prefix)
        .into_iter()
        .next()
        .expect("root-account admin's enrolled course");
    assert_eq!(admin_course["sis_course_id"], "SIS-COURSE");
    assert_eq!(admin_course["sis_import_id"], 42);
    assert_eq!(admin_course["integration_id"], "INT-COURSE");

    let student_body = list_courses(&server, &auth(student, "student"), "").await;
    let student_course = our_courses(&student_body, &prefix)
        .into_iter()
        .next()
        .expect("student's enrolled course");
    assert!(student_course.get("sis_course_id").is_none());
    assert!(student_course.get("sis_import_id").is_none());
    assert!(student_course.get("integration_id").is_none());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_without_token_is_401() {
    let Some((server, _pool, _prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let resp = server.get("/courses").await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
}

#[tokio::test]
async fn list_with_garbage_token_is_401() {
    let Some((server, _pool, _prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let resp = server
        .get("/courses")
        .add_header(axum::http::header::AUTHORIZATION, "Bearer not-a-jwt")
        .await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
}

// ---------------------------------------------------------------------------
// GET /courses/{id}
// ---------------------------------------------------------------------------

#[tokio::test]
async fn get_course_by_id_for_enrolled_student() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "GetMe").await;
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student')")
        .bind(student)
        .bind(course)
        .execute(&pool)
        .await
        .unwrap();

    let resp = server
        .get(&format!("/courses/{course}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["id"], course);
    assert_eq!(body["name"], "GetMe");
    assert_eq!(body["course_code"], format!("{prefix}-GetMe"));
    assert_eq!(body["workflow_state"], "available", "seed default");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn get_course_by_admin_without_enrollment_succeeds() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let course = seed_course(&pool, &prefix, "AdminGet").await;

    let resp = server
        .get(&format!("/courses/{course}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["id"], course);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn get_course_missing_id_is_404() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;

    let resp = server
        .get("/courses/999999999")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;

    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn get_course_as_unenrolled_user_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Private").await;

    let resp = server
        .get(&format!("/courses/{course}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;

    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn get_course_without_token_is_401() {
    let Some((server, _pool, _prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let resp = server.get("/courses/1").await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
}

// ---------------------------------------------------------------------------
// PUT /courses/{id}
// ---------------------------------------------------------------------------

#[tokio::test]
async fn update_course_by_course_teacher_changes_fields() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "UpdMe").await;
    seed_course_teacher(&pool, teacher, course).await;

    let resp = server
        .put(&format!("/courses/{course}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({
            "name": "Rust 201",
            "course_code": format!("{prefix}-UpdMe-2"),
            "description": "now with more generics",
            "workflow_state": "completed"
        }))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["id"], course);
    assert_eq!(body["name"], "Rust 201");
    assert_eq!(body["course_code"], format!("{prefix}-UpdMe-2"));
    assert_eq!(body["workflow_state"], "completed");
    assert!(
        body.get("description").is_none(),
        "PUT returns the Canvas course_json body, which has no description key: {body}"
    );

    // Row actually updated in the DB.
    let (name, desc, ws): (String, Option<String>, String) =
        sqlx::query_as("SELECT name, description, workflow_state FROM courses WHERE id = $1")
            .bind(course)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (name.as_str(), desc.as_deref(), ws.as_str()),
        ("Rust 201", Some("now with more generics"), "completed")
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn update_course_partial_patch_keeps_other_fields() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "PatchMe").await;
    seed_course_teacher(&pool, teacher, course).await;
    sqlx::query("UPDATE courses SET description = 'original desc', syllabus_body = 'orig syllabus' WHERE id = $1")
        .bind(course)
        .execute(&pool)
        .await
        .unwrap();

    // Send only one field; everything else must keep its current value.
    let resp = server
        .put(&format!("/courses/{course}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "name": "Only Name Changed" }))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["name"], "Only Name Changed");
    assert_eq!(body["course_code"], format!("{prefix}-PatchMe"));
    assert_eq!(body["workflow_state"], "available");

    // The untouched columns keep their values. They are checked in the DB
    // rather than the response because neither is a Canvas course_json key
    // (`syllabus_body` only appears with `include[]=syllabus_body`).
    let (desc, syllabus): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT description, syllabus_body FROM courses WHERE id = $1")
            .bind(course)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(desc.as_deref(), Some("original desc"));
    assert_eq!(syllabus.as_deref(), Some("orig syllabus"));

    // updated_at is bumped by the UPDATE.
    let (bumped,): (bool,) =
        sqlx::query_as("SELECT updated_at > created_at FROM courses WHERE id = $1")
            .bind(course)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(bumped, "updated_at should move after PUT");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn update_course_by_admin_succeeds() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let course = seed_course(&pool, &prefix, "AdminUpd").await;

    let resp = server
        .put(&format!("/courses/{course}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&json!({ "workflow_state": "unpublished" }))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["workflow_state"], "unpublished");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn update_course_by_global_teacher_without_enrollment_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "NotYours").await;

    let resp = server
        .put(&format!("/courses/{course}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "name": "Hostile Takeover" }))
        .await;

    // Course-scoped permission: a teachers.role alone is not enough.
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn update_course_by_enrolled_student_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "StudentUpd").await;
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student')")
        .bind(student)
        .bind(course)
        .execute(&pool)
        .await
        .unwrap();

    let resp = server
        .put(&format!("/courses/{course}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "name": "Student Edit" }))
        .await;

    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn update_course_missing_id_is_404() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;

    let resp = server
        .put("/courses/999999999")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&json!({ "name": "Ghost" }))
        .await;

    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn update_course_invalid_workflow_state_is_422() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let course = seed_course(&pool, &prefix, "BadState").await;

    let resp = server
        .put(&format!("/courses/{course}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&json!({ "workflow_state": "not-a-state" }))
        .await;

    assert_eq!(resp.status_code(), 422, "body: {}", resp.text());

    // State was not written.
    let (ws,): (String,) = sqlx::query_as("SELECT workflow_state FROM courses WHERE id = $1")
        .bind(course)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(ws, "available");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// DELETE /courses/{id}
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delete_course_by_admin_is_soft_delete() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "SoftDel").await;
    seed_course_teacher(&pool, teacher, course).await;
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student')")
        .bind(student)
        .bind(course)
        .execute(&pool)
        .await
        .unwrap();

    let resp = server
        .delete(&format!("/courses/{course}?event=delete"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;

    assert_eq!(resp.status_code(), 204, "body: {}", resp.text());

    // Soft delete: the row stays, flagged workflow_state='deleted'.
    let (ws,): (String,) = sqlx::query_as("SELECT workflow_state FROM courses WHERE id = $1")
        .bind(course)
        .fetch_one(&pool)
        .await
        .expect("course row must survive soft delete");
    assert_eq!(ws, "deleted");

    // Enrollments are untouched (no cascade on soft delete).
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM enrollments WHERE course_id = $1")
        .bind(course)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count.0, 2, "teacher + student enrollment survive");

    // Deleted course disappears from the teacher's enrollment-backed list.
    let page = list_courses(&server, &auth(teacher, "teacher"), "").await;
    let ours = our_courses(&page, &prefix);
    assert!(
        ours.iter().all(|c| c["id"] != course),
        "soft-deleted course must not be listed"
    );

    // Deleting again is 404 (the WHERE excludes already-deleted rows).
    let again = server
        .delete(&format!("/courses/{course}?event=delete"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(again.status_code(), 404, "body: {}", again.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn delete_course_by_teacher_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "TeacherDel").await;
    seed_course_teacher(&pool, teacher, course).await;

    let resp = server
        .delete(&format!("/courses/{course}?event=delete"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;

    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    let (ws,): (String,) = sqlx::query_as("SELECT workflow_state FROM courses WHERE id = $1")
        .bind(course)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(ws, "available", "course must be untouched");

    cleanup(&pool, &prefix).await;
}

/// Canvas answers 400 for an API delete whose `event` is neither `delete` nor
/// `conclude` — and it answers it BEFORE it looks the caller up
/// (`app/controllers/courses_controller.rb:4084-4090`), so the refusal does
/// not depend on the caller's rights.
#[tokio::test]
async fn delete_course_without_an_event_is_400() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let course = seed_course(&pool, &prefix, "NoEvent").await;

    let resp = server
        .delete(&format!("/courses/{course}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;

    assert_eq!(resp.status_code(), 400, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(
        body["message"].as_str(),
        Some("Only \"delete\" and \"conclude\" events are allowed."),
        "body: {body}"
    );

    // The course is untouched: the refusal leaves no write behind.
    let (ws,): (String,) = sqlx::query_as("SELECT workflow_state FROM courses WHERE id = $1")
        .bind(course)
        .fetch_one(&pool)
        .await
        .expect("course row");
    assert_eq!(ws, "available", "course must be untouched");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn delete_course_missing_id_is_404() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;

    let resp = server
        .delete("/courses/999999999")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;

    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn delete_course_without_token_is_401() {
    let Some((server, _pool, _prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let resp = server.delete("/courses/1").await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
}

// ---------------------------------------------------------------------------
// POST /courses/{id}/enrollments
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_enrollment_for_existing_course_returns_201_and_persists() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Regression").await;
    seed_course_teacher(&pool, teacher, course).await;

    let resp = server
        .post(&format!("/courses/{course}/enrollments"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "user_id": student, "role": "student" }))
        .await;

    // REGRESSION: the course-exists probe used to decode `SELECT 1`
    // (Postgres INT4) into (i64,) at star-courses/src/lib.rs:477, so a
    // decodable row made the handler fail with a database decode error ->
    // 500 before role validation, duplicate handling, or INSERT. The probe
    // now decodes (i32,), so an existing course enrolls normally.
    assert_eq!(resp.status_code(), 201, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["role"], "student");
    assert_eq!(body["user"]["id"], student);

    // The created row was persisted.
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM enrollments WHERE course_id = $1")
        .bind(course)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        count.0, 2,
        "the seeded teacher row plus the new student row"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_enrollment_by_course_teacher_returns_201_with_user_info() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "EnrollCourse").await;
    seed_course_teacher(&pool, teacher, course).await;

    let resp = server
        .post(&format!("/courses/{course}/enrollments"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "user_id": student, "role": "student" }))
        .await;

    assert_eq!(resp.status_code(), 201, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["role"], "student");
    // Nested user object (Canvas-style enrollment payload).
    assert_eq!(body["user"]["id"], student);
    assert_eq!(body["user"]["name"], "Student");
    assert_eq!(
        body["user"]["email"],
        format!("{prefix}-Student@test.local")
    );

    // Row actually persisted.
    let count: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM enrollments WHERE user_id = $1 AND course_id = $2 AND role = 'student'",
    )
    .bind(student)
    .bind(course)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count.0, 1);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_enrollment_role_defaults_to_student() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "DefaultRole").await;

    let resp = server
        .post(&format!("/courses/{course}/enrollments"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&json!({ "user_id": student }))
        .await;

    assert_eq!(resp.status_code(), 201, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["role"], "student");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_enrollment_invalid_role_is_422() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "BadRole").await;

    // Only 'student' and 'teacher' are accepted (no TaEnrollment etc.).
    let resp = server
        .post(&format!("/courses/{course}/enrollments"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&json!({ "user_id": student, "role": "TaEnrollment" }))
        .await;

    assert_eq!(resp.status_code(), 422, "body: {}", resp.text());

    // Nothing inserted.
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM enrollments WHERE course_id = $1")
        .bind(course)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count.0, 0);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_enrollment_same_role_duplicate_is_409() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "DupEnroll").await;

    let payload = json!({ "user_id": student, "role": "student" });
    let first = server
        .post(&format!("/courses/{course}/enrollments"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&payload)
        .await;
    assert_eq!(first.status_code(), 201, "first insert: {}", first.text());

    // Same user + course + role hits the UNIQUE constraint -> 409.
    let second = server
        .post(&format!("/courses/{course}/enrollments"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&payload)
        .await;
    assert_eq!(second.status_code(), 409, "body: {}", second.text());

    // Same user + course with a different role is a distinct row — allowed.
    let other_role = server
        .post(&format!("/courses/{course}/enrollments"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&json!({ "user_id": student, "role": "teacher" }))
        .await;
    assert_eq!(other_role.status_code(), 201, "body: {}", other_role.text());

    let count: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM enrollments WHERE course_id = $1 AND user_id = $2")
            .bind(course)
            .bind(student)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count.0, 2, "one student row + one teacher row");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_enrollment_missing_course_is_404() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;

    let resp = server
        .post("/courses/999999999/enrollments")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&json!({ "user_id": student, "role": "student" }))
        .await;

    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_enrollment_missing_user_is_404() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let course = seed_course(&pool, &prefix, "NoUser").await;

    let resp = server
        .post(&format!("/courses/{course}/enrollments"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .json(&json!({ "user_id": 999999999, "role": "student" }))
        .await;

    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_enrollment_by_global_teacher_of_other_course_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let other_course = seed_course(&pool, &prefix, "OtherCourse").await;
    let target = seed_course(&pool, &prefix, "TargetCourse").await;
    seed_course_teacher(&pool, teacher, other_course).await;

    let resp = server
        .post(&format!("/courses/{target}/enrollments"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "user_id": student, "role": "student" }))
        .await;

    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM enrollments WHERE course_id = $1")
        .bind(target)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count.0, 0);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_enrollment_by_enrolled_student_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let other = seed_user(&pool, &prefix, "Other", "student").await;
    let course = seed_course(&pool, &prefix, "SelfEnroll").await;
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student')")
        .bind(student)
        .bind(course)
        .execute(&pool)
        .await
        .unwrap();

    let resp = server
        .post(&format!("/courses/{course}/enrollments"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "user_id": other, "role": "student" }))
        .await;

    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_enrollment_without_token_is_401() {
    let Some((server, _pool, _prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let resp = server
        .post("/courses/1/enrollments")
        .json(&json!({ "user_id": 1, "role": "student" }))
        .await;

    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
}

// ---------------------------------------------------------------------------
// GET /courses/{id}/enrollments
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_enrollments_by_course_teacher_shows_all_with_pagination() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "ListEnroll").await;
    seed_course_teacher(&pool, teacher, course).await;

    for name in ["S1", "S2", "S3"] {
        let s = seed_user(&pool, &prefix, name, "student").await;
        seed_enrollment(&pool, s, course, "student").await;
    }

    let page = list_course_enrollments(&server, &auth(teacher, "teacher"), course, "").await;
    assert_eq!(page["total"], 4, "teacher + 3 students");
    assert_eq!(page["page"], 1);
    assert_eq!(page["per_page"], 50);
    let data = page["data"].as_array().expect("data array");
    assert_eq!(data.len(), 4);
    let student_rows: Vec<&Value> = data.iter().filter(|e| e["role"] == "student").collect();
    assert_eq!(student_rows.len(), 3);
    for e in data {
        assert!(e["user"]["id"].is_i64(), "nested user shape: {e}");
        assert!(
            e["user"]["email"]
                .as_str()
                .unwrap_or("")
                .starts_with(&prefix),
            "only this run's users: {e}"
        );
    }

    // Page 2 with per_page=3 holds the last row.
    let page2 = list_course_enrollments(
        &server,
        &auth(teacher, "teacher"),
        course,
        "page=2&per_page=3",
    )
    .await;
    assert_eq!(page2["page"], 2);
    assert_eq!(page2["per_page"], 3);
    assert_eq!(page2["data"].as_array().expect("data array").len(), 1);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_enrollments_by_admin_succeeds() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "AdminListEnroll").await;
    seed_enrollment(&pool, student, course, "student").await;

    let page = list_course_enrollments(&server, &auth(admin, "admin"), course, "").await;
    assert_eq!(page["total"], 1);
    assert_eq!(page["data"][0]["user"]["id"], student);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_enrollments_by_enrolled_student_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "StudentListEnroll").await;
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student')")
        .bind(student)
        .bind(course)
        .execute(&pool)
        .await
        .unwrap();

    let resp = server
        .get(&format!("/courses/{course}/enrollments"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;

    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn list_enrollments_without_token_is_401() {
    let Some((server, _pool, _prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let resp = server.get("/courses/1/enrollments").await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
}

// ---------------------------------------------------------------------------
// DELETE /courses/{id}/enrollments/{userId}
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delete_enrollment_by_course_teacher_hard_deletes_row() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Unenroll").await;
    seed_course_teacher(&pool, teacher, course).await;
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student')")
        .bind(student)
        .bind(course)
        .execute(&pool)
        .await
        .unwrap();

    let resp = server
        .delete(&format!("/courses/{course}/enrollments/{student}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;

    assert_eq!(resp.status_code(), 204, "body: {}", resp.text());

    // Hard delete: the row is gone from the table entirely (no
    // workflow_state='deleted' tombstone — unlike star-enrollments).
    let count: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM enrollments WHERE course_id = $1 AND user_id = $2")
            .bind(course)
            .bind(student)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count.0, 0, "enrollment row must be physically removed");

    // Listing reflects the deletion.
    let page = list_course_enrollments(&server, &auth(teacher, "teacher"), course, "").await;
    assert_eq!(page["total"], 1, "only the teacher enrollment remains");
    assert!(!page["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["user"]["id"] == student));

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn delete_enrollment_by_admin_succeeds() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "AdminUnenroll").await;
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student')")
        .bind(student)
        .bind(course)
        .execute(&pool)
        .await
        .unwrap();

    let resp = server
        .delete(&format!("/courses/{course}/enrollments/{student}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;

    assert_eq!(resp.status_code(), 204, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn delete_enrollment_removes_all_role_rows_for_user() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "MultiRoleUnenroll").await;
    for role in ["student", "teacher"] {
        sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, $3)")
            .bind(student)
            .bind(course)
            .bind(role)
            .execute(&pool)
            .await
            .unwrap();
    }

    // One DELETE removes every (user, course) row regardless of role.
    let resp = server
        .delete(&format!("/courses/{course}/enrollments/{student}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;

    assert_eq!(resp.status_code(), 204, "body: {}", resp.text());
    let count: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM enrollments WHERE course_id = $1 AND user_id = $2")
            .bind(course)
            .bind(student)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count.0, 0, "both role rows must be removed");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn delete_enrollment_by_enrolled_student_is_403() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "SelfUnenroll").await;
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student')")
        .bind(student)
        .bind(course)
        .execute(&pool)
        .await
        .unwrap();

    let resp = server
        .delete(&format!("/courses/{course}/enrollments/{student}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;

    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // Row untouched.
    let count: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM enrollments WHERE course_id = $1 AND user_id = $2")
            .bind(course)
            .bind(student)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count.0, 1);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn delete_enrollment_missing_user_is_404() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let course = seed_course(&pool, &prefix, "NoEnrollRow").await;

    let resp = server
        .delete(&format!("/courses/{course}/enrollments/999999999"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;

    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn delete_enrollment_without_token_is_401() {
    let Some((server, _pool, _prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let resp = server.delete("/courses/1/enrollments/1").await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
}

// ---------------------------------------------------------------------------
// Cross-cutting / lifecycle
// ---------------------------------------------------------------------------

#[tokio::test]
async fn full_lifecycle_create_update_enroll_unenroll_delete() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;

    // 1. An account admin creates a course in an account (auto teacher
    //    enrollment). `create_courses` is an ACCOUNT permission
    //    (`canvas-src/app/models/account.rb:1741-1742`).
    let code = format!("{prefix}-Lifecycle");
    let lifecycle_account = seed_account(&pool, &prefix, "LifecycleAccount").await;
    seed_account_admin(&pool, teacher, lifecycle_account).await;
    let resp = server
        .post(&format!("/accounts/{lifecycle_account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "name": "Lifecycle 101", "course_code": code, "workflow_state": "unpublished" }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let course: Value = resp.json();
    let course_id = course["id"].as_i64().expect("course id");
    assert_eq!(course["workflow_state"], "unpublished");

    // 2. Teacher publishes it via PUT.
    let resp = server
        .put(&format!("/courses/{course_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "workflow_state": "available" }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let updated: Value = resp.json();
    assert_eq!(updated["workflow_state"], "available");

    // 3. Student cannot see it yet, then the student gets enrolled (direct
    //    SQL: this test pins listing/visibility, not the enroll endpoint).
    let resp = server
        .get(&format!("/courses/{course_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    seed_enrollment(&pool, student, course_id, "student").await;

    // 4. Now the student can read the course and sees it in their list.
    let resp = server
        .get(&format!("/courses/{course_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    let page = list_courses(&server, &auth(student, "student"), "").await;
    let ours = our_courses(&page, &prefix);
    assert_eq!(ours.len(), 1);
    assert_eq!(ours[0]["id"], course_id);

    // 5. Teacher lists enrollments: teacher + student.
    let page = list_course_enrollments(&server, &auth(teacher, "teacher"), course_id, "").await;
    assert_eq!(page["total"], 2);

    // 6. Teacher unenrolls the student; enrollment listing shrinks.
    let resp = server
        .delete(&format!("/courses/{course_id}/enrollments/{student}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 204, "body: {}", resp.text());

    let page = list_course_enrollments(&server, &auth(teacher, "teacher"), course_id, "").await;
    assert_eq!(page["total"], 1, "only the teacher enrollment remains");
    assert!(!page["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["user"]["id"] == student));

    // 7. Admin soft-deletes the course; it vanishes from lists.
    // Canvas requires the event: a delete whose `event` is neither `delete`
    // nor `conclude` is a 400 (`app/controllers/courses_controller.rb:1544`).
    let resp = server
        .delete(&format!("/courses/{course_id}?event=delete"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 204, "body: {}", resp.text());

    let page = list_courses(&server, &auth(teacher, "teacher"), "").await;
    let ours = our_courses(&page, &prefix);
    assert!(
        ours.iter().all(|c| c["id"] != course_id),
        "deleted course must not be listed"
    );

    // The teacher (creator) still sees it gone from their own list too.
    let page = list_courses(&server, &auth(teacher, "teacher"), "").await;
    let ours = our_courses(&page, &prefix);
    assert!(ours.iter().all(|c| c["id"] != course_id));

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn teardown_removes_all_seeded_rows() {
    let Some((_server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Tear").await;
    seed_course_teacher(&pool, teacher, course).await;
    seed_enrollment(&pool, student, course, "student").await;

    cleanup(&pool, &prefix).await;

    let users: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(users.0, 0);
    let courses: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(courses.0, 0);
    let enrollments: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM enrollments WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)")
            .bind(format!("{prefix}%"))
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(enrollments.0, 0);
}

// ---------------------------------------------------------------------------
// Course settings, roster and navigation tabs (Canvas API v1 parity)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn course_settings_defaults_teacher_update_and_student_forbidden() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;
    let course = seed_course(&pool, &prefix, "Settings").await;
    seed_course_teacher(&pool, teacher, course).await;
    seed_enrollment(&pool, student, course, "student").await;

    // 1. Canvas course_settings_json defaults, readable by any enrolled user.
    let resp = server
        .get(&format!("/courses/{course}/settings"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["allow_student_discussion_topics"], true);
    assert_eq!(body["allow_student_forum_attachments"], true);
    assert_eq!(body["hide_final_grades"], false);
    assert_eq!(body["default_due_time"], "23:59:59");
    assert_eq!(body["default_discussion_settings"], json!({}));
    assert_eq!(body["grading_standard_id"], Value::Null);

    // 2. Students cannot write settings (Canvas update_course_details).
    let resp = server
        .put(&format!("/courses/{course}/settings"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "hide_final_grades": true }))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // 3. Teacher partial update returns the merged settings document.
    let resp = server
        .put(&format!("/courses/{course}/settings"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({
            "hide_final_grades": true,
            "allow_student_discussion_topics": false,
            "default_due_time": "22:15:00",
            "default_discussion_settings": { "sort_order": "desc", "bogus": true }
        }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["hide_final_grades"], true);
    assert_eq!(body["allow_student_discussion_topics"], false);
    assert_eq!(body["default_due_time"], "22:15:00");
    assert_eq!(
        body["default_discussion_settings"],
        json!({ "sort_order": "desc" })
    );
    assert_eq!(
        body["allow_student_organized_groups"], true,
        "fields absent from the update keep their value"
    );

    // 4. The update is persisted and visible to other course members.
    let resp = server
        .get(&format!("/courses/{course}/settings"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["hide_final_grades"], true);
    assert_eq!(body["default_due_time"], "22:15:00");

    // 5. Missing course is 404 before the permission check.
    let resp = server
        .get("/courses/999999999/settings")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn course_users_lists_and_shows_enrolled_users_only() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let outsider = seed_user(&pool, &prefix, "Outsider", "student").await;
    let course = seed_course(&pool, &prefix, "Roster").await;
    seed_course_teacher(&pool, teacher, course).await;
    seed_enrollment(&pool, student, course, "student").await;

    // Roster lists enrolled users with Canvas user fields.
    let resp = server
        .get(&format!("/courses/{course}/users"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["total"], 2);
    let data = body["data"].as_array().expect("data array");
    let student_row = data
        .iter()
        .find(|row| row["id"] == student)
        .expect("student in roster");
    assert_eq!(student_row["role"], "student");
    assert_eq!(student_row["short_name"], "Student");
    assert_eq!(student_row["email"], format!("{prefix}-Student@test.local"));

    // search_term filters by name/email.
    let resp = server
        .get(&format!("/courses/{course}/users?search_term=Student"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let data = body["data"].as_array().expect("data array");
    assert_eq!(data.len(), 1);
    assert_eq!(data[0]["id"], student);

    // Single user: enrolled peer is visible.
    let resp = server
        .get(&format!("/courses/{course}/users/{student}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["id"], student);
    assert_eq!(body["name"], "Student");

    // A user outside the course is 404 (Canvas visible-users lookup).
    let resp = server
        .get(&format!("/courses/{course}/users/{outsider}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    // A non-enrolled user cannot read the roster.
    let resp = server
        .get(&format!("/courses/{course}/users"))
        .add_header(axum::http::header::AUTHORIZATION, auth(outsider, "student"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn course_tabs_teacher_settings_last_and_config_applies() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Tabs").await;
    seed_course_teacher(&pool, teacher, course).await;
    seed_enrollment(&pool, student, course, "student").await;

    // Teacher view: home pinned first, settings pinned last, positions 1..n.
    let resp = server
        .get(&format!("/courses/{course}/tabs"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let tabs: Value = resp.json();
    let tabs = tabs.as_array().expect("tabs array");
    assert_eq!(tabs[0]["id"], "home");
    assert_eq!(tabs[0]["html_url"], format!("/courses/{course}"));
    assert_eq!(tabs[0]["visibility"], "public");
    assert_eq!(tabs.last().unwrap()["id"], "settings");
    assert_eq!(tabs.last().unwrap()["visibility"], "admins");
    let positions: Vec<i64> = tabs
        .iter()
        .map(|tab| tab["position"].as_i64().unwrap())
        .collect();
    assert_eq!(positions, (1..=tabs.len() as i64).collect::<Vec<_>>());

    // Students do not get the settings tab.
    let resp = server
        .get(&format!("/courses/{course}/tabs"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let student_tabs: Value = resp.json();
    assert!(student_tabs
        .as_array()
        .unwrap()
        .iter()
        .all(|tab| tab["id"] != "settings"));

    // Persisted tab configuration orders and hides manageable tabs.
    sqlx::query(
        "INSERT INTO course_tabs (course_id, tab_id, position, hidden) VALUES ($1, 'modules', 1, true)",
    )
    .bind(course)
    .execute(&pool)
    .await
    .expect("seed tab config");

    let resp = server
        .get(&format!("/courses/{course}/tabs"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let tabs: Value = resp.json();
    let tabs = tabs.as_array().expect("tabs array");
    assert_eq!(tabs[0]["id"], "home", "home stays pinned first");
    assert_eq!(tabs[1]["id"], "modules", "configured position 1");
    assert_eq!(tabs[1]["hidden"], true);
    assert_eq!(tabs[1]["visibility"], "admins");

    cleanup(&pool, &prefix).await;
}
