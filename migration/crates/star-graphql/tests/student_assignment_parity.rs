//! Parity for the Canvas frontend operation `GetStudentAssignment`
//! (`ui/shared/assignments/graphql/student/Queries.js:96`).
//!
//! The operation is run **verbatim** — the frontend's own text, with every
//! fragment inlined, from `tests/support/frontend_operations.rs` — against
//! the port's mounted schema, as the actors the Canvas journey uses:
//!
//! * the student the submission belongs to gets the Canvas answer: the
//!   assignment with the fields the student screen renders, and their own
//!   submission with Canvas' `SubmissionInterface` fields;
//! * a second student in the same course sees the assignment (Canvas gives
//!   every enrolled user the course' assignments) but **not** the
//!   submission — it belongs to the first student;
//! * an actor outside the course gets null for both.
//!
//! The rules come from Canvas' source, not from the port:
//!
//! * `Query.assignment` resolves through `GraphQLNodeLoader`
//!   (`app/graphql/types/query_type.rb:91-104`), which applies the
//!   assignment's read permission (`app/graphql/graphql_node_loader.rb:41-42`)
//!   — so an outsider gets null, not an error.
//! * `Query.submission` resolves through the same loader
//!   (`app/graphql/types/query_type.rb:152-162`), which applies
//!   `Submission#grants_right?(user, :read)` — so only the submitter (and
//!   the course's teachers) see the submission.
//! * `Submission.grade` / `Submission.score` go through
//!   `protect_submission_grades`
//!   (`app/graphql/interfaces/submission_interface.rb:116-121`), so a
//!   student who may not read the grade gets null.
//! * `Submission.submissionDraft` is the draft of the submission's own
//!   student (`app/graphql/interfaces/submission_interface.rb:566-575`).
//!
//! Mirrors the conventions of `submission_by_assignment_parity.rs`: mounted
//! at `/api/graphql` through axum-test against a real Postgres, raw JSON
//! bodies, unique-per-run email prefix with full teardown, SKIP when
//! DATABASE_URL is unset.

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use star_common::AppState;

#[allow(dead_code)]
#[path = "support/frontend_operations.rs"]
mod frontend_operations;

use frontend_operations::*;

// ---------------------------------------------------------------------------
// Test harness
// ---------------------------------------------------------------------------

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "gql-gsa-{}-{}",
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

/// An assignment the way Canvas leaves one behind: a submission type, a
/// grading type and the due date the student screen shows
/// (`assignments.submission_types`, `assignments.grading_type`,
/// `assignments.due_at`).
async fn seed_assignment(pool: &PgPool, course_id: i64, title: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO assignments (course_id, title, description, points_possible,
                                 due_at, submission_types, grading_type)
        VALUES ($1, $2, 'the description', 10, now() + interval '7 days',
                'online_text_entry', 'points')
        RETURNING id
        "#,
    )
    .bind(course_id)
    .bind(title)
    .fetch_one(pool)
    .await
    .expect("seed assignment")
}

/// A graded submission, shaped the way Canvas leaves one behind: the grade
/// text in Canvas' own `submissions.grade` column, and `posted_at` set so
/// the grade is released (`app/models/submission.rb:1890`).
async fn seed_submission(
    pool: &PgPool,
    assignment_id: i64,
    user_id: i64,
    score: f64,
    grade: &str,
) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO submissions (assignment_id, user_id, body, score, grade,
                                 submission_type, workflow_state, graded_at, posted_at)
        VALUES ($1, $2, 'answer', $3, $4, 'online_text_entry', 'graded', now(), now())
        RETURNING id
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .bind(score)
    .bind(grade)
    .fetch_one(pool)
    .await
    .expect("seed submission")
}

/// The student's in-progress draft (0225 submission_drafts).
async fn seed_submission_draft(pool: &PgPool, submission_id: i64, body: &str, url: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO submission_drafts (submission_id, submission_attempt, body, url,
                                       active_submission_type)
        VALUES ($1, 1, $2, $3, 'online_text_entry')
        RETURNING id
        "#,
    )
    .bind(submission_id)
    .bind(body)
    .bind(url)
    .fetch_one(pool)
    .await
    .expect("seed submission draft")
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

/// The operation's variables: the assignment and the submission.
fn variables(assignment_id: i64, submission_id: i64) -> Value {
    json!({
        "assignmentLid": assignment_id.to_string(),
        "submissionID": submission_id.to_string(),
    })
}

/// Every string in the response, so a negative test can look for a value
/// that must not be there.
fn collect_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => out.push(s.clone()),
        Value::Array(items) => {
            for item in items {
                collect_strings(item, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_strings(v, out);
            }
        }
        _ => {}
    }
}

fn strings_of(value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    collect_strings(value, &mut out);
    out
}

async fn cleanup(pool: &PgPool, prefix: &str) {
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
// The student gets the Canvas answer
// ---------------------------------------------------------------------------

/// The frontend operation, run verbatim, answered for the student the
/// submission belongs to.
///
/// The fields asserted here are the ones the student screen renders
/// (`ui/shared/assignments/graphql/student/Queries.js:96` and the fragments
/// it spreads), each with the value Canvas' own model would produce:
/// `Assignment.expectsSubmission` is derived from the submission types
/// (`app/models/abstract_assignment.rb:3646-3654`), `Submission.state` is
/// the workflow state, `Submission.gradingStatus` follows it
/// (`app/models/submission.rb:3546-3558`), and `Submission.gradeHidden` is
/// the negation of `user_can_read_grade?`
/// (`app/graphql/interfaces/submission_interface.rb:312-315`).
#[tokio::test]
async fn the_student_gets_the_assignment_and_their_own_submission() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "GsaCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Student Assignment").await;
    let submission = seed_submission(&pool, assignment, student, 88.0, "88").await;
    let draft =
        seed_submission_draft(&pool, submission, "draft body", "https://example.invalid/d").await;

    let body = gql_post(
        &server,
        &auth(student, "student"),
        GETSTUDENTASSIGNMENT_DOCUMENT,
        variables(assignment, submission),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "unexpected graphql errors: {body}"
    );

    // -- the assignment --------------------------------------------------
    let a = &body["data"]["assignment"];
    assert!(!a.is_null(), "the student may read the assignment: {body}");
    assert_eq!(a["_id"], assignment.to_string(), "{body}");
    assert_eq!(a["name"], "Student Assignment", "{body}");
    assert_eq!(a["description"], "the description", "{body}");
    assert_eq!(a["pointsPossible"], 10.0, "{body}");
    assert!(!a["dueAt"].is_null(), "the due date is shown: {body}");
    assert_eq!(a["allowedAttempts"], Value::Null, "{body}");
    assert_eq!(a["allowedExtensions"], Value::Null, "{body}");
    assert_eq!(a["assignmentGroup"], Value::Null, "{body}");
    assert_eq!(
        a["expectsSubmission"], true,
        "Canvas expects a submission for online_text_entry: {body}"
    );
    assert_eq!(a["gradingType"], "points", "{body}");
    assert_eq!(a["groupCategoryId"], Value::Null, "{body}");
    assert_eq!(a["groupSet"], Value::Null, "{body}");
    assert_eq!(a["lockAt"], Value::Null, "{body}");
    assert_eq!(a["lockInfo"]["isLocked"], false, "{body}");
    assert_eq!(a["modules"], json!([]), "{body}");
    assert_eq!(
        a["nonDigitalSubmission"], false,
        "an online submission is not a non-digital one: {body}"
    );
    assert_eq!(a["originalityReportVisibility"], Value::Null, "{body}");
    assert_eq!(
        a["submissionTypes"],
        json!(["online_text_entry"]),
        "Canvas lists the assignment's submission types: {body}"
    );
    assert_eq!(a["unlockAt"], Value::Null, "{body}");
    assert_eq!(a["rubricSelfAssessmentEnabled"], Value::Null, "{body}");
    assert_eq!(a["rubric"], Value::Null, "{body}");
    assert_eq!(a["rubricAssociation"], Value::Null, "{body}");

    // -- the submission --------------------------------------------------
    let s = &body["data"]["submission"];
    assert!(!s.is_null(), "the student sees their submission: {body}");
    assert_eq!(s["_id"], submission.to_string(), "{body}");
    assert_eq!(s["id"], submission.to_string(), "{body}");
    assert_eq!(s["attempt"], 1, "{body}");
    assert_eq!(s["body"], "answer", "{body}");
    assert_eq!(s["score"], 88.0, "{body}");
    assert_eq!(s["grade"], "88", "{body}");
    assert_eq!(s["state"], "graded", "{body}");
    assert_eq!(s["submissionType"], "online_text_entry", "{body}");
    assert_eq!(s["submissionStatus"], "submitted", "{body}");
    // Canvas asks `needs_grading?` BEFORE `graded?`
    // (`app/models/submission.rb:3546-3558`) and `needs_grading?`
    // (`:412-421`) is about the WORKFLOW, not the score: a submission that
    // is graded and whose grade does not match the current submission still
    // needs grading. This fixture sets the score directly, so
    // `grade_matches_current_submission` holds no value and the submission
    // needs grading — which is what the recorded corpus carries for the
    // same fixture.
    assert_eq!(s["gradingStatus"], "needs_grading", "{body}");
    assert_eq!(s["gradeHidden"], false, "the grade is posted: {body}");
    assert_eq!(s["hideGradeFromStudent"], false, "{body}");
    assert_eq!(s["enteredGrade"], "88", "{body}");
    assert_eq!(
        s["autoGradeResultPresent"], false,
        "the port has no auto-grading: {body}"
    );
    assert_eq!(s["unreadCommentCount"], 0, "{body}");
    assert_eq!(s["feedbackForCurrentAttempt"], false, "{body}");
    assert_eq!(s["assignedAssessments"], json!([]), "{body}");
    assert_eq!(s["turnitinData"], Value::Null, "{body}");
    assert_eq!(s["originalityData"], Value::Null, "{body}");
    assert_eq!(s["mediaObject"], Value::Null, "{body}");
    assert_eq!(s["attachment"], Value::Null, "{body}");
    assert_eq!(s["attachments"], json!([]), "{body}");

    // -- the student's draft ---------------------------------------------
    let d = &s["submissionDraft"];
    assert!(!d.is_null(), "the student sees their own draft: {body}");
    assert_eq!(d["_id"], draft.to_string(), "{body}");
    assert_eq!(d["body"], "draft body", "{body}");
    assert_eq!(d["activeSubmissionType"], "online_text_entry", "{body}");
    assert_eq!(d["meetsTextEntryCriteria"], true, "{body}");
    assert_eq!(d["meetsUrlCriteria"], true, "{body}");
    assert_eq!(d["meetsUploadCriteria"], false, "{body}");
    assert_eq!(d["meetsMediaRecordingCriteria"], false, "{body}");
    assert_eq!(d["meetsBasicLtiLaunchCriteria"], false, "{body}");
    assert_eq!(d["meetsStudentAnnotationCriteria"], false, "{body}");
    assert_eq!(
        d["meetsAssignmentCriteria"], true,
        "the draft satisfies the assignment's online_text_entry: {body}"
    );
    assert_eq!(d["attachments"], json!([]), "{body}");
    assert_eq!(d["externalTool"], Value::Null, "{body}");
    assert_eq!(d["mediaObject"], Value::Null, "{body}");
    assert_eq!(d["resourceLinkLookupUuid"], Value::Null, "{body}");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The submission belongs to the student
// ---------------------------------------------------------------------------

/// Another student in the same course does not get the submission.
///
/// Canvas' `Query.submission` resolves through `GraphQLNodeLoader`, which
/// applies `Submission#grants_right?(user, :read)`
/// (`app/graphql/graphql_node_loader.rb:213-220`): the submission belongs to
/// its student, so the other student gets null. The assignment is still
/// there — Canvas gives every enrolled user the course' assignments.
#[tokio::test]
async fn another_student_does_not_get_the_submission() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let student_a = seed_user(&pool, &prefix, "StudentA", "student").await;
    let student_b = seed_user(&pool, &prefix, "StudentB", "student").await;
    let course = seed_course(&pool, &prefix, "GsaRosterCourse").await;
    seed_enrollment(&pool, student_a, course, "student").await;
    seed_enrollment(&pool, student_b, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Roster Assignment").await;
    let submission = seed_submission(&pool, assignment, student_a, 88.0, "88").await;

    let body = gql_post(
        &server,
        &auth(student_b, "student"),
        GETSTUDENTASSIGNMENT_DOCUMENT,
        variables(assignment, submission),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "a permission miss is null, not an error: {body}"
    );
    assert!(
        body["data"]["submission"].is_null(),
        "the submission belongs to the other student: {body}"
    );
    assert!(
        !body["data"]["assignment"].is_null(),
        "the assignment belongs to the course: {body}"
    );

    // Nothing of the other student's submission travels with the answer.
    let strings = strings_of(&body);
    assert!(
        !strings.contains(&"88".to_string()),
        "the other student's grade must not appear: {body}"
    );
    assert!(
        !strings.contains(&"answer".to_string()),
        "the other student's body must not appear: {body}"
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The read gate holds for an actor outside the course
// ---------------------------------------------------------------------------

/// An actor who is not in the course gets null for both, not an error.
///
/// Canvas answers a node whose read permission is missing with a null node
/// (`app/graphql/graphql_node_loader.rb:23` and `:356-360`), and the port's
/// per-node read gate does the same — for the assignment
/// (`app/graphql/graphql_node_loader.rb:41-42`) and for the submission
/// (`app/graphql/graphql_node_loader.rb:213-220`).
#[tokio::test]
async fn an_actor_outside_the_course_gets_nothing() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let outsider = seed_user(&pool, &prefix, "Outsider", "student").await;
    let course = seed_course(&pool, &prefix, "GsaHiddenCourse").await;
    let other_course = seed_course(&pool, &prefix, "GsaOtherCourse").await;
    seed_enrollment(&pool, student, course, "student").await;
    seed_enrollment(&pool, outsider, other_course, "student").await;
    let assignment = seed_assignment(&pool, course, "Hidden Assignment").await;
    let submission = seed_submission(&pool, assignment, student, 88.0, "88").await;

    let body = gql_post(
        &server,
        &auth(outsider, "student"),
        GETSTUDENTASSIGNMENT_DOCUMENT,
        variables(assignment, submission),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "a permission miss is null, not an error: {body}"
    );
    assert!(
        body["data"]["assignment"].is_null(),
        "an outsider must not read the assignment: {body}"
    );
    assert!(
        body["data"]["submission"].is_null(),
        "an outsider must not read the submission: {body}"
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// A grade Canvas has not posted is not the student's to read
// ---------------------------------------------------------------------------

/// A student does not see a grade that has not been released.
///
/// Canvas hides the grade of a submission whose grade is not posted
/// (`Submission#hide_grade_from_student?`,
/// `app/models/submission.rb:3246-3254`) and answers null for `grade` and
/// `score` (`protect_submission_grades`,
/// `app/graphql/interfaces/submission_interface.rb:116-121`). The teacher,
/// who may view the grades, sees it either way.
#[tokio::test]
async fn a_student_does_not_see_a_grade_that_is_not_posted_yet() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "GsaPostingCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Posting Assignment").await;
    let submission = seed_submission(&pool, assignment, student, 88.0, "88").await;

    // The grade is not posted yet.
    sqlx::query("UPDATE submissions SET posted_at = NULL WHERE id = $1")
        .bind(submission)
        .execute(&pool)
        .await
        .expect("unpost the grade");

    let body = gql_post(
        &server,
        &auth(student, "student"),
        GETSTUDENTASSIGNMENT_DOCUMENT,
        variables(assignment, submission),
    )
    .await;
    assert!(body.get("errors").is_none(), "{body}");
    assert!(
        body["data"]["submission"]["grade"].is_null(),
        "unposted grade: {body}"
    );
    assert!(
        body["data"]["submission"]["score"].is_null(),
        "unposted score: {body}"
    );
    assert_eq!(
        body["data"]["submission"]["gradeHidden"], true,
        "the grade is hidden: {body}"
    );

    // The teacher may view the grades, so the grade is there.
    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        GETSTUDENTASSIGNMENT_DOCUMENT,
        variables(assignment, submission),
    )
    .await;
    assert_eq!(body["data"]["submission"]["grade"], "88", "{body}");
    assert_eq!(body["data"]["submission"]["score"], 88.0, "{body}");

    cleanup(&pool, &prefix).await;
}
