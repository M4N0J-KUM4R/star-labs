//! The grading workflow, the way Canvas answers it.
//!
//! The workflow is: gradeable students → submission summary → submissions →
//! read → grade (write). Every answer here is compared against the behaviour
//! of the pinned Rails source (`/Users/manojkumar/lms-migration/canvas-src`,
//! `instructure/canvas-lms@1c9f0bb8013ed69c4f2efe11fd483025469b7e6c`) and
//! against the recorded corpus
//! (`migration/rust/app-cases/http/submissions-api-*`).
//!
//! Two things about a submission body are part of the contract, and both of
//! them are easy to lose:
//!
//! * the ORDER of the keys — Canvas writes them in the order its
//!   `submission_json` builds them
//!   (`canvas-src/lib/api/v1/submission.rb:32`), and the replay compares a
//!   body as text, so a body with the same keys in another order is a
//!   different answer;
//! * the HTML ENTITIES — Canvas escapes `>`, `<` and `&`
//!   (`canvas-src/config/application.rb:182`), and a `preview_url` carries a
//!   `&`.
//!
//! Skipped cleanly when DATABASE_URL is not set, like the other integration
//! tests in this crate.

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use star_common::AppState;

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "grading-parity-{}-{}",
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

    let server = TestServer::new(submissions_router(state)).expect("build TestServer");
    Some((server, pool, run_prefix()))
}

fn submissions_router(state: AppState) -> axum::Router {
    axum::Router::new()
        .merge(star_assignments::router())
        .with_state(state)
}

async fn seed_user(pool: &PgPool, prefix: &str, name: &str, role: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO users (name, email, password_hash, role)
        VALUES ($1, $2, 'x', $3)
        RETURNING id
        "#,
    )
    .bind(name)
    .bind(format!("{prefix}-{name}@test.local"))
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed user")
}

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

async fn seed_enrollment(pool: &PgPool, user_id: i64, course_id: i64, role: &str) {
    sqlx::query(
        "INSERT INTO enrollments (user_id, course_id, role, workflow_state) VALUES ($1, $2, $3, 'active')",
    )
    .bind(user_id)
    .bind(course_id)
    .bind(role)
    .execute(pool)
    .await
    .expect("seed enrollment");
}

async fn seed_assignment(pool: &PgPool, course_id: i64, title: &str, points: f64) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO assignments (course_id, title, points_possible)
        VALUES ($1, $2, $3)
        RETURNING id
        "#,
    )
    .bind(course_id)
    .bind(title)
    .bind(points)
    .fetch_one(pool)
    .await
    .expect("seed assignment")
}

/// A submission that counts as "submitted": Canvas' `needs_grading` scope
/// needs a `submission_type` and no score
/// (`canvas-src/app/models/submission.rb:399-409`).
async fn seed_submission(
    pool: &PgPool,
    assignment_id: i64,
    user_id: i64,
    anonymous_id: Option<&str>,
) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO submissions (assignment_id, user_id, body, submission_type, workflow_state, anonymous_id)
        VALUES ($1, $2, 'Parity submission body.', 'online_text_entry', 'submitted', $3)
        RETURNING id
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .bind(anonymous_id)
    .fetch_one(pool)
    .await
    .expect("seed submission")
}

fn auth(user_id: i64, role: &str) -> String {
    format!(
        "Bearer {}",
        star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token")
    )
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let user_ids = "SELECT id FROM users WHERE email LIKE $1";
    let course_ids = "SELECT id FROM courses WHERE course_code LIKE $1";
    let _ = sqlx::query(&format!(
        "DELETE FROM submissions WHERE user_id IN ({user_ids}) \
         OR assignment_id IN (SELECT id FROM assignments WHERE course_id IN ({course_ids}))",
    ))
    .bind(format!("{prefix}%@test.local"))
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM assignments WHERE course_id IN ({course_ids})",
    ))
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM enrollments WHERE user_id IN ({user_ids})",
    ))
    .bind(format!("{prefix}%@test.local"))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
}

/// Assert that the keys of a body appear in the order given.
///
/// The body is compared as TEXT, so the order of the keys is part of the
/// answer: this is the check that catches a body built with `serde_json::to_value`
/// (a `serde_json::Map` is a `BTreeMap` here, so its keys come out sorted).
fn assert_keys_in_order(body: &str, keys: &[&str]) {
    let mut last = 0usize;
    for key in keys {
        let at = body
            .find(key)
            .unwrap_or_else(|| panic!("the key {key} is missing from the body: {body}"));
        assert!(
            at >= last,
            "the key {key} is out of order in the body: {body}"
        );
        last = at;
    }
}

/// The persisted state of a graded submission: the score, the grade text
/// next to it, the grader, the workflow state, the excuse and the late
/// policy status.
///
/// The score is read as a `float8`: the column is a `numeric`
/// (`migration/crates/star-db/migrations/0001_core_schema.sql:48`), and the
/// other tests read it the same way.
#[derive(Debug, sqlx::FromRow)]
struct StoredGrade {
    score: Option<f64>,
    grade: Option<String>,
    grader_id: Option<i64>,
    workflow_state: String,
    excused: Option<bool>,
    late_policy_status: Option<String>,
}

/// Canvas' `SUBMISSION_JSON_FIELDS` + `SUBMISSION_JSON_METHODS` + the urls
/// and the pseudonym, in Canvas' order
/// (`canvas-src/lib/api/v1/submission.rb:216-242`, `:292`, `:207-211`).
const SUBMISSION_KEYS: &[&str] = &[
    "\"id\":",
    "\"user_id\":",
    "\"url\":",
    "\"score\":",
    "\"grade\":",
    "\"excused\":",
    "\"attempt\":",
    "\"submission_type\":",
    "\"submitted_at\":",
    "\"body\":",
    "\"assignment_id\":",
    "\"graded_at\":",
    "\"grade_matches_current_submission\":",
    "\"grader_id\":",
    "\"workflow_state\":",
    "\"late_policy_status\":",
    "\"points_deducted\":",
    "\"grading_period_id\":",
    "\"cached_due_date\":",
    "\"extra_attempts\":",
    "\"posted_at\":",
    "\"redo_request\":",
    "\"sticker\":",
    "\"custom_grade_status_id\":",
    "\"late\":",
    "\"missing\":",
    "\"seconds_late\":",
    "\"entered_grade\":",
    "\"entered_score\":",
    "\"preview_url\":",
    "\"anonymous_id\":",
];

// ---------------------------------------------------------------------------
// The submissions themselves
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_submission_body_carries_canvass_key_order_and_escaping() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    seed_submission(&pool, assignment, student, Some("uRjPo")).await;

    let resp = server
        .get(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body = resp.text();

    // The keys are in Canvas' order.
    assert_keys_in_order(&body, SUBMISSION_KEYS);

    // The body starts with the submission's own id, the way Canvas' answer
    // starts: a body whose keys came out sorted starts with
    // `"assignment_id"`.
    assert!(
        body.starts_with("{\"id\":"),
        "the body does not start with the id: {body}"
    );

    // Canvas escapes the HTML entities in its JSON answers
    // (`canvas-src/config/application.rb:182`), and the `preview_url` carries
    // a `&`.
    assert!(
        body.contains("preview=1\\u0026version=1"),
        "the body does not escape the ampersand: {body}"
    );
    assert!(
        !body.contains("preview=1&version=1"),
        "the body has an unescaped ampersand: {body}"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_submissions_list_carries_canvass_key_order() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    seed_submission(&pool, assignment, student, Some("uRjPo")).await;

    let resp = server
        .get(&format!(
            "/courses/{course}/assignments/{assignment}/submissions"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body = resp.text();

    let submissions: Value = serde_json::from_str(&body).expect("the body is JSON");
    let first = &submissions[0];
    assert_eq!(first["user_id"], student);
    assert_eq!(first["anonymous_id"], "uRjPo");

    // The same key order as the single submission. The order has to be read
    // off the raw body: `serde_json::to_string` of a `Value` sorts the keys.
    let at = body.find("\"id\":").expect("the body has an id");
    let rest = &body[at..];
    assert_keys_in_order(rest, SUBMISSION_KEYS);

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The gradeable students
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_gradeable_student_carries_canvass_user_display() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    seed_submission(&pool, assignment, student, Some("uRjPo")).await;

    let resp = server
        .get(&format!(
            "/courses/{course}/assignments/{assignment}/gradeable_students"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body = resp.text();

    // Canvas' `user_display_json` order
    // (`canvas-src/lib/api/v1/user.rb:233-240`).
    assert_keys_in_order(
        &body,
        &[
            "\"id\":",
            "\"anonymous_id\":",
            "\"display_name\":",
            "\"avatar_image_url\":",
            "\"html_url\":",
            "\"pronouns\":",
        ],
    );

    let students: Value = serde_json::from_str(&body).expect("the body is JSON");
    let first = &students[0];
    assert_eq!(first["id"], student);
    // `user.id.to_s(36)` — the id in base 36.
    assert_eq!(
        first["anonymous_id"],
        to_base36(student),
        "the anonymous_id is not the id in base 36"
    );
    // The DEFAULT FALLBACK avatar, not null: the seeded users have no avatar
    // of their own.
    let avatar = first["avatar_image_url"].as_str().expect("an avatar url");
    assert!(
        avatar.ends_with("/images/messages/avatar-50.png"),
        "the avatar is not the fallback: {avatar}"
    );
    // The ABSOLUTE url of the user inside the course.
    let html_url = first["html_url"].as_str().expect("an html url");
    assert!(
        html_url.starts_with("http://") || html_url.starts_with("https://"),
        "the html_url is not absolute: {html_url}"
    );
    assert!(
        html_url.ends_with(&format!("/courses/{course}/users/{student}")),
        "the html_url is not the user in the course: {html_url}"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_multiple_gradeable_students_answer_is_empty_without_assignment_ids() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    seed_submission(&pool, assignment, student, Some("uRjPo")).await;

    // Canvas reads `assignment_ids` out of the request
    // (`canvas-src/app/controllers/submissions_api_controller.rb:1320`), and
    // an empty list matches no assignment at all
    // (`canvas-src/app/services/assignment_visibility/repositories/assignment_visible_to_student_repository.rb:164`).
    // So a request WITHOUT `assignment_ids[]` answers `[]` — it does not mean
    // "every assignment of the course".
    let resp = server
        .get(&format!("/courses/{course}/assignments/gradeable_students"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(
        resp.text().trim(),
        "[]",
        "the answer is not the empty list: {}",
        resp.text()
    );

    cleanup(&pool, &prefix).await;
}

/// The base-36 form of an id, the way Ruby's `Integer#to_s(36)` writes it.
fn to_base36(mut value: i64) -> String {
    if value == 0 {
        return "0".to_string();
    }
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    while value > 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// The summary
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_submission_summary_counts_the_students_only() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    seed_submission(&pool, assignment, student, Some("uRjPo")).await;
    // The grader's OWN submission on the same assignment. Canvas counts over
    // the context's students
    // (`canvas-src/app/controllers/submissions_api_controller.rb:1670-1688`),
    // so this submission is in neither count.
    seed_submission(&pool, assignment, teacher, Some("Jrixd")).await;

    let resp = server
        .get(&format!(
            "/courses/{course}/assignments/{assignment}/submission_summary"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    // Canvas' key order, and the counts over the student scope.
    assert_eq!(
        resp.text(),
        r#"{"graded":0,"ungraded":1,"not_submitted":0}"#,
        "the summary is not Canvas' answer: {}",
        resp.text()
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// Reading an item
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_caller_who_does_not_own_the_submission_may_not_mark_an_item_read() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    seed_submission(&pool, assignment, student, Some("uRjPo")).await;

    // The `mark_item_read` right is the submission's own user's and nobody
    // else's
    // (`canvas-src/app/models/submission.rb:584-590`), and Canvas authorizes
    // BEFORE it looks at the item
    // (`canvas-src/app/controllers/submissions_api_controller.rb:1494`), so a
    // teacher is refused with 403 and never reaches the item check.
    let resp = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}/read/nonsense"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert_eq!(
        resp.text(),
        r#"{"status":"unauthorized","errors":[{"message":"user not authorized to perform that action"}]}"#,
        "the refusal is not Canvas' answer: {}",
        resp.text()
    );

    // The owner still gets the item check: an item outside Canvas'
    // `ContentParticipation::CONTENT_ITEMS`
    // (`canvas-src/app/models/content_participation.rb:25`) is not a 400 but
    // a 422 — the inclusion validation on the participation raises
    // `ActiveRecord::RecordInvalid` (`:34`), which Rails answers with the
    // generic handler's `Api::Errors::Reporter.to_hash` body
    // (`canvas-src/app/controllers/application_controller.rb:2196-2198`).
    let resp = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}/read/nonsense"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 422, "body: {}", resp.text());
    assert_eq!(
        resp.text(),
        r#"{"errors":[{"field":"content_item","message":"is not included in the list","error_code":"inclusion"}]}"#,
        "the body is not Canvas' validation shape: {}",
        resp.text()
    );

    // And a good item is a 204.
    let resp = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}/read/grade"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 204, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// Uploading a file
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_file_upload_without_a_file_is_canvass_internal_error() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    seed_submission(&pool, assignment, student, Some("uRjPo")).await;

    // Canvas' preflight raises without a file
    // (`canvas-src/lib/api/v1/attachment.rb:244-248`), and the generic
    // handler answers 500
    // (`canvas-src/app/controllers/application_controller.rb:2284-2286`).
    let resp = server
        .post(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}/files"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 500, "body: {}", resp.text());
    let body = resp.text();
    assert!(
        body.starts_with(
            r#"{"errors":[{"message":"An error occurred.","error_code":"internal_server_error"}],"error_report_id":"#
        ),
        "the answer is not Canvas' internal error: {body}"
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The anonymous submissions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_unknown_anonymous_submission_is_not_found() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    seed_submission(&pool, assignment, student, Some("uRjPo")).await;

    // Canvas finds the submission BEFORE it parses the body
    // (`canvas-src/app/controllers/submissions_api_controller.rb:1219`), so a
    // request with no body at all answers 404 for an anonymous id that does
    // not exist — not 415, and not 422.
    let resp = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/anonymous_submissions/does-not-exist"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());
    assert_eq!(
        resp.text(),
        r#"{"errors":[{"message":"The specified resource does not exist."}]}"#,
        "the answer is not Canvas' not-found: {}",
        resp.text()
    );

    // The anonymous id that DOES exist is graded.
    let resp = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/anonymous_submissions/uRjPo"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "submission": { "posted_grade": 88 } }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    let stored: (Option<f64>, Option<String>) = sqlx::query_as(
        "SELECT score::float8, grade FROM submissions \
         WHERE assignment_id = $1 AND anonymous_id = 'uRjPo'",
    )
    .bind(assignment)
    .fetch_one(&pool)
    .await
    .expect("read the stored row");
    assert_eq!(stored.0, Some(88.0));
    assert_eq!(stored.1.as_deref(), Some("88"));

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The grade write
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_grade_is_stored_with_its_text_and_its_status() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    let submission = seed_submission(&pool, assignment, student, Some("uRjPo")).await;

    let resp = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({
            "submission": { "posted_grade": 88, "late_policy_status": "late" }
        }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body = resp.text();

    // Canvas' answer is the submission, then the comments, then the
    // `all_submissions` list
    // (`canvas-src/app/controllers/submissions_api_controller.rb:1046-1094`).
    assert_keys_in_order(
        &body,
        &[
            "\"id\":",
            "\"user_id\":",
            "\"score\":",
            "\"grade\":",
            "\"entered_grade\":",
            "\"entered_score\":",
            "\"preview_url\":",
            "\"submission_comments\":",
            "\"anonymous_id\":",
            "\"all_submissions\":",
        ],
    );

    // The ROW, not just the answer: Canvas stores the score AND the grade
    // text next to it (`assignment.score_to_grade(score, grade)`,
    // `canvas-src/app/models/abstract_assignment.rb:1793-1832`).
    let row: StoredGrade = sqlx::query_as(
        "SELECT score::float8, grade, grader_id, workflow_state, excused, late_policy_status \
             FROM submissions WHERE id = $1",
    )
    .bind(submission)
    .fetch_one(&pool)
    .await
    .expect("read the stored row");
    assert_eq!(row.score, Some(88.0), "the score was not stored");
    assert_eq!(
        row.grade.as_deref(),
        Some("88"),
        "the grade text was not stored"
    );
    assert_eq!(row.grader_id, Some(teacher), "the grader was not stored");
    assert_eq!(
        row.workflow_state, "graded",
        "the workflow state was not stored"
    );
    assert_eq!(row.excused, Some(false), "the submission was not unexcused");
    assert_eq!(
        row.late_policy_status.as_deref(),
        Some("late"),
        "the late policy status was not stored"
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// Reading an item: the two conditions of Canvas' policy
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_owner_of_a_published_assignment_may_mark_an_item_read() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    seed_submission(&pool, assignment, student, None).await;

    // The assignment is published (the seeded default), so the submission's
    // own user holds `mark_item_read`
    // (`canvas-src/app/models/submission.rb:584-590`).
    for item in ["grade", "comment", "rubric"] {
        let resp = server
            .put(&format!(
                "/courses/{course}/assignments/{assignment}/submissions/{student}/read/{item}"
            ))
            .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
            .await;
        assert_eq!(resp.status_code(), 204, "the {item} item: {}", resp.text());
    }

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_owner_of_an_unpublished_assignment_may_not_mark_an_item_read() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    seed_submission(&pool, assignment, student, None).await;

    // Canvas' `mark_item_read` policy has TWO conditions
    // (`canvas-src/app/models/submission.rb:584-590`):
    //
    //     given do |user|
    //       user && user.id == user_id && assignment.published?
    //     end
    //
    // so the submission's OWN user is refused when the assignment is not
    // published — there is no teacher or admin exception for
    // `:mark_item_read`, and the `published?` condition is part of the same
    // `given` block.
    //
    // The recorded corpus cannot see this: its only `read/:item` case is
    // called by the ADMIN, who is not the owner, so both rules answer 403.
    sqlx::query("UPDATE assignments SET workflow_state = 'unpublished' WHERE id = $1")
        .bind(assignment)
        .execute(&pool)
        .await
        .expect("unpublish the assignment");

    let resp = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}/read/grade"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(
        resp.status_code(),
        403,
        "the owner of an unpublished assignment was not refused: {}",
        resp.text()
    );
    assert_eq!(
        resp.text(),
        r#"{"status":"unauthorized","errors":[{"message":"user not authorized to perform that action"}]}"#,
        "the refusal is not Canvas' answer: {}",
        resp.text()
    );

    // The teacher is refused too, with the same answer.
    let resp = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}/read/grade"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn an_item_outside_canvass_set_is_canvass_validation_answer() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    seed_submission(&pool, assignment, student, None).await;

    // Canvas' `ContentParticipation::CONTENT_ITEMS`
    // (`canvas-src/app/models/content_participation.rb:25`) is exactly
    // `grade`, `comment` and `rubric`. An item outside that set is not a 400:
    // `participate` builds the participation and `save!`s it, and the model's
    // inclusion validation raises `ActiveRecord::RecordInvalid`
    // (`:34`), which Rails answers 422 with the generic handler's
    // `Api::Errors::Reporter.to_hash` body
    // (`canvas-src/app/controllers/application_controller.rb:2196-2198`,
    // `:2293-2294`).
    let resp = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}/read/nonsense"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(
        resp.status_code(),
        422,
        "the answer is not Canvas' validation error: {}",
        resp.text()
    );
    assert_eq!(
        resp.text(),
        r#"{"errors":[{"field":"content_item","message":"is not included in the list","error_code":"inclusion"}]}"#,
        "the body is not Canvas' validation shape: {}",
        resp.text()
    );

    cleanup(&pool, &prefix).await;
}
