//! The four grading-audit mutations write an audit event that carries a
//! `uuid`.
//!
//! `grade_change_events.uuid` is Canvas' event id and is `TEXT NOT NULL
//! UNIQUE` (`migration/crates/star-db/migrations/0092_grade_change_audit.sql:21`).
//! Two inserts in `mutations_batch_g2.rs` filled it — the ones for
//! `grades_posted` at 1670 and 2024 — and four did not: the ones for
//! `override_score_set` (607), `grade_status_set` (864), `sticker_set`
//! (909) and `student_entered_score_set` (966). Those four failed at
//! runtime with a not-null violation on the column, and they are exactly
//! the grading-audit mutations a grader uses.
//!
//! This proves the fix on the port's own terms:
//!
//! * each of the four mutations RUNS — before the fix the insert raised a
//!   not-null violation and the mutation answered with a GraphQL error;
//! * each writes its `grade_change_events` row;
//! * each row's `uuid` is not null and has the shape the file's own idiom
//!   produces — a 32-character md5 hex string;
//! * and the four uuids are DISTINCT, which is what the UNIQUE constraint
//!   demands. Three of the four mutations write for the SAME submission, so
//!   a uuid built from the submission id alone would collide — the
//!   `random()`/`clock_timestamp()` pair is what keeps them apart.
//!
//! Mirrors the conventions of `post_assignment_grades_parity.rs`: mounted
//! at `/api/graphql` through axum-test against a real Postgres, raw JSON
//! bodies, unique-per-run email prefix with full teardown, SKIP when
//! DATABASE_URL is unset.

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use star_common::AppState;

// ---------------------------------------------------------------------------
// The four mutations, as the schema names them
// ---------------------------------------------------------------------------

/// Canvas `setOverrideScore` (`app/graphql/mutations/set_override_score.rb`).
const SET_OVERRIDE_SCORE: &str = r#"
mutation SetOverrideScore($input: SetOverrideScoreInput!) {
  setOverrideScore(input: $input) {
    enrollmentId
    overrideScore
    errors { attribute message }
  }
}
"#;

/// Canvas `updateSubmissionGradeStatus`
/// (`app/graphql/mutations/update_submission_grade_status.rb`).
const UPDATE_SUBMISSION_GRADE_STATUS: &str = r#"
mutation UpdateSubmissionGradeStatus($input: UpdateSubmissionGradeStatusInput!) {
  updateSubmissionGradeStatus(input: $input) {
    submissionId
    statusId
    errors { attribute message }
  }
}
"#;

/// Canvas `updateSubmissionSticker`
/// (`app/graphql/mutations/update_submission_sticker.rb`).
const UPDATE_SUBMISSION_STICKER: &str = r#"
mutation UpdateSubmissionSticker($input: UpdateSubmissionStickerInput!) {
  updateSubmissionSticker(input: $input) {
    submissionId
    sticker
    errors { attribute message }
  }
}
"#;

/// Canvas `updateSubmissionStudentEnteredScore`
/// (`app/graphql/mutations/update_submission_student_entered_score.rb`).
const UPDATE_SUBMISSION_STUDENT_ENTERED_SCORE: &str = r#"
mutation UpdateSubmissionStudentEnteredScore($input: UpdateSubmissionStudentEnteredScoreInput!) {
  updateSubmissionStudentEnteredScore(input: $input) {
    submissionId
    enteredScore
    errors { attribute message }
  }
}
"#;

// ---------------------------------------------------------------------------
// Test harness
// ---------------------------------------------------------------------------

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "gql-gca-{}-{}",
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

    let app = axum::Router::new()
        .nest("/api/graphql", star_graphql::router())
        .with_state(state);
    let server = TestServer::new(app).expect("build TestServer");
    let prefix = run_prefix();
    Some((server, pool, prefix))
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

async fn seed_enrollment(pool: &PgPool, user_id: i64, course_id: i64, role: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO enrollments (user_id, course_id, role, workflow_state)
        VALUES ($1, $2, $3, 'active')
        RETURNING id
        "#,
    )
    .bind(user_id)
    .bind(course_id)
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed enrollment")
}

async fn seed_assignment(pool: &PgPool, course_id: i64, title: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO assignments (course_id, title, description, points_possible, due_at)
        VALUES ($1, $2, NULL, 10, now() + interval '7 days')
        RETURNING id
        "#,
    )
    .bind(course_id)
    .bind(title)
    .fetch_one(pool)
    .await
    .expect("seed assignment")
}

/// A submission of the assignment, owned by the student.
async fn seed_submission(pool: &PgPool, assignment_id: i64, user_id: i64) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO submissions (assignment_id, user_id, body, submission_type, workflow_state)
        VALUES ($1, $2, 'answer', 'online_text_entry', 'submitted')
        RETURNING id
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .expect("seed submission")
}

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token");
    format!("Bearer {token}")
}

async fn gql_post(server: &TestServer, token: &str, query: &str, variables: Value) -> Value {
    let resp = server
        .post("/api/graphql")
        .add_header(axum::http::header::AUTHORIZATION, token)
        .json(&json!({ "query": query, "variables": variables }))
        .await;
    assert_eq!(
        resp.status_code(),
        200,
        "graphql post should succeed; body: {}",
        resp.text()
    );
    resp.json()
}

/// The error messages of a GraphQL response, joined.
fn error_messages(body: &Value) -> String {
    body.get("errors")
        .and_then(|e| e.as_array())
        .map(|arr| {
            arr.iter()
                .map(|e| e["message"].as_str().unwrap_or("").to_string())
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .unwrap_or_default()
}

/// The `grade_change_events` rows the run wrote for the course, newest last.
async fn audit_rows(pool: &PgPool, course_id: i64) -> Vec<(String, String)> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT uuid, event_type FROM grade_change_events \
         WHERE course_id = $1 ORDER BY id",
    )
    .bind(course_id)
    .fetch_all(pool)
    .await
    .expect("read the audit rows");
    rows
}

/// The uuid of the audit row the mutation wrote.
///
/// The shape is the one the file's own idiom produces: `md5(...)` is 32
/// lowercase hex characters. A uuid that is not that shape would mean the
/// column was filled some other way, and the point of the test is that it
/// is filled the way the file already fills it.
fn assert_uuid_shape(uuid: &str, what: &str) {
    assert!(!uuid.is_empty(), "{what}: the uuid must not be empty");
    assert_eq!(
        uuid.len(),
        32,
        "{what}: the uuid must be an md5 hex string, got {uuid:?}"
    );
    assert!(
        uuid.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "{what}: the uuid must be lowercase hex, got {uuid:?}"
    );
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query(
        "DELETE FROM grade_change_events WHERE course_id IN \
         (SELECT id FROM courses WHERE course_code LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM enrollments WHERE user_id IN (SELECT id FROM users WHERE email LIKE $1)",
    )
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

// ---------------------------------------------------------------------------
// The four mutations
// ---------------------------------------------------------------------------

/// The fixture: a teacher, a student, a course, and a submission the
/// student owns.
struct Fixture {
    teacher: i64,
    student: i64,
    course: i64,
    enrollment: i64,
    submission: i64,
}

async fn seed_fixture(pool: &PgPool, prefix: &str) -> Fixture {
    let teacher = seed_user(pool, prefix, "Teacher", "teacher").await;
    let student = seed_user(pool, prefix, "Student", "student").await;
    let course = seed_course(pool, prefix, "AuditCourse").await;
    let enrollment = seed_enrollment(pool, student, course, "student").await;
    seed_enrollment(pool, teacher, course, "teacher").await;
    let assignment = seed_assignment(pool, course, "Audited Assignment").await;
    let submission = seed_submission(pool, assignment, student).await;
    Fixture {
        teacher,
        student,
        course,
        enrollment,
        submission,
    }
}

/// `setOverrideScore` writes its audit row.
///
/// Canvas' `setOverrideScore` (`app/graphql/mutations/set_override_score.rb`)
/// records the override on the enrollment; the port records it in the same
/// audit trail it writes for every other grading change.
#[tokio::test]
async fn the_override_score_mutation_writes_an_audit_event_with_a_uuid() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let fx = seed_fixture(&pool, &prefix).await;

    let body = gql_post(
        &server,
        &auth(fx.teacher, "teacher"),
        SET_OVERRIDE_SCORE,
        json!({ "input": { "enrollmentId": fx.enrollment.to_string(), "overrideScore": 42.0 } }),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "the mutation must run: {body} ({})",
        error_messages(&body)
    );

    let rows = audit_rows(&pool, fx.course).await;
    assert_eq!(rows.len(), 1, "one audit row: {rows:?}");
    assert_eq!(rows[0].1, "override_score_set", "{rows:?}");
    assert_uuid_shape(&rows[0].0, "override_score_set");

    cleanup(&pool, &prefix).await;
}

/// `updateSubmissionGradeStatus` writes its audit row.
#[tokio::test]
async fn the_grade_status_mutation_writes_an_audit_event_with_a_uuid() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let fx = seed_fixture(&pool, &prefix).await;

    let body = gql_post(
        &server,
        &auth(fx.teacher, "teacher"),
        UPDATE_SUBMISSION_GRADE_STATUS,
        json!({ "input": { "submissionId": fx.submission.to_string() } }),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "the mutation must run: {body} ({})",
        error_messages(&body)
    );

    let rows = audit_rows(&pool, fx.course).await;
    assert_eq!(rows.len(), 1, "one audit row: {rows:?}");
    assert_eq!(rows[0].1, "grade_status_set", "{rows:?}");
    assert_uuid_shape(&rows[0].0, "grade_status_set");

    cleanup(&pool, &prefix).await;
}

/// `updateSubmissionSticker` writes its audit row.
#[tokio::test]
async fn the_sticker_mutation_writes_an_audit_event_with_a_uuid() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let fx = seed_fixture(&pool, &prefix).await;

    // The sticker is the submission owner's to set (`submissions.sticker`,
    // app/models/submission.rb), so the actor is the student.
    let body = gql_post(
        &server,
        &auth(fx.student, "student"),
        UPDATE_SUBMISSION_STICKER,
        json!({ "input": { "submissionId": fx.submission.to_string(), "sticker": "THUMBS_UP" } }),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "the mutation must run: {body} ({})",
        error_messages(&body)
    );

    let rows = audit_rows(&pool, fx.course).await;
    assert_eq!(rows.len(), 1, "one audit row: {rows:?}");
    assert_eq!(rows[0].1, "sticker_set", "{rows:?}");
    assert_uuid_shape(&rows[0].0, "sticker_set");

    cleanup(&pool, &prefix).await;
}

/// `updateSubmissionStudentEnteredScore` writes its audit row.
#[tokio::test]
async fn the_student_entered_score_mutation_writes_an_audit_event_with_a_uuid() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let fx = seed_fixture(&pool, &prefix).await;

    // The entered score is the student's own, so the actor is the student.
    let body = gql_post(
        &server,
        &auth(fx.student, "student"),
        UPDATE_SUBMISSION_STUDENT_ENTERED_SCORE,
        json!({ "input": { "submissionId": fx.submission.to_string(), "enteredScore": 7.5 } }),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "the mutation must run: {body} ({})",
        error_messages(&body)
    );

    let rows = audit_rows(&pool, fx.course).await;
    assert_eq!(rows.len(), 1, "one audit row: {rows:?}");
    assert_eq!(rows[0].1, "student_entered_score_set", "{rows:?}");
    assert_uuid_shape(&rows[0].0, "student_entered_score_set");

    cleanup(&pool, &prefix).await;
}

/// The four uuids are DISTINCT, which is what the UNIQUE constraint demands.
///
/// Three of the four mutations write for the SAME submission, so a uuid
/// built from the submission id alone would repeat and the second insert
/// would be refused by the constraint. The `random()`/`clock_timestamp()`
/// pair is what keeps them apart — and this is the assertion that would
/// have caught a uuid built the wrong way.
#[tokio::test]
async fn the_four_audit_uuids_are_distinct() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let fx = seed_fixture(&pool, &prefix).await;

    let calls: Vec<(&str, &str, Value)> = vec![
        (
            SET_OVERRIDE_SCORE,
            "teacher",
            json!({ "input": { "enrollmentId": fx.enrollment.to_string(), "overrideScore": 42.0 } }),
        ),
        (
            UPDATE_SUBMISSION_GRADE_STATUS,
            "teacher",
            json!({ "input": { "submissionId": fx.submission.to_string() } }),
        ),
        (
            UPDATE_SUBMISSION_STICKER,
            "student",
            json!({ "input": { "submissionId": fx.submission.to_string(), "sticker": "THUMBS_UP" } }),
        ),
        (
            UPDATE_SUBMISSION_STUDENT_ENTERED_SCORE,
            "student",
            json!({ "input": { "submissionId": fx.submission.to_string(), "enteredScore": 7.5 } }),
        ),
    ];

    for (document, role, variables) in calls {
        let actor = if role == "teacher" {
            fx.teacher
        } else {
            fx.student
        };
        let body = gql_post(&server, &auth(actor, role), document, variables).await;
        assert!(
            body.get("errors").is_none(),
            "the mutation must run: {body} ({})",
            error_messages(&body)
        );
    }

    let rows = audit_rows(&pool, fx.course).await;
    assert_eq!(rows.len(), 4, "four audit rows: {rows:?}");

    let mut uuids: Vec<&str> = rows.iter().map(|(uuid, _)| uuid.as_str()).collect();
    for (uuid, event_type) in &rows {
        assert_uuid_shape(uuid, event_type);
    }
    let total = uuids.len();
    uuids.sort_unstable();
    uuids.dedup();
    assert_eq!(
        uuids.len(),
        total,
        "every audit row must carry its OWN uuid: {rows:?}"
    );

    cleanup(&pool, &prefix).await;
}
