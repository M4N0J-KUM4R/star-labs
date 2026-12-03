//! Parity for the Canvas frontend operation `PostAssignmentGrades`
//! (`ui/shared/post-assignment-grades-tray/react/Api.js:26-33`).
//!
//! The operation is run **verbatim** — the frontend's own text, with every
//! fragment inlined, from `tests/support/frontend_operations.rs` — against
//! the port's mounted schema, as the actors the Canvas journey uses:
//!
//! * the course teacher posts the grades and gets the progress of that work;
//! * `gradedOnly` posts the postable submissions only — a submission that
//!   was never graded is not written;
//! * a grade the teacher did not post stays hidden from its student, and a
//!   grade that was posted becomes visible to that student;
//! * a caller who may not grade the assignment cannot post anything.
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
        "gql-pag-{}-{}",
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

/// An assignment that posts its grades by hand.
///
/// `post_manually` is Canvas' `assignments.post_manually` (migration 0231):
/// the assignment releases its grades by hand, so an unposted grade stays
/// hidden from the student
/// (`app/models/submission.rb:3246-3254`).
async fn seed_assignment(pool: &PgPool, course_id: i64, title: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO assignments (course_id, title, description, points_possible,
                                 due_at, anonymize_students, post_manually)
        VALUES ($1, $2, NULL, 10, now() + interval '7 days', false, true)
        RETURNING id
        "#,
    )
    .bind(course_id)
    .bind(title)
    .fetch_one(pool)
    .await
    .expect("seed assignment")
}

/// A submission of the assignment, the way Canvas leaves one behind.
///
/// A graded submission carries the grade in Canvas' own text form
/// (`submissions.grade`) and `workflow_state = 'graded'`; an ungraded one
/// carries no score. Neither is posted yet: `posted_at` is NULL, so the
/// grade is not out.
async fn seed_submission(
    pool: &PgPool,
    assignment_id: i64,
    user_id: i64,
    score: Option<f64>,
    grade: Option<&str>,
) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO submissions (assignment_id, user_id, body, score, grade,
                                 submission_type, workflow_state, graded_at, posted_at)
        VALUES ($1, $2, 'answer', $3, $4, 'online_text_entry',
                CASE WHEN $5 THEN 'graded' ELSE 'submitted' END,
                CASE WHEN $5 THEN now() ELSE NULL END, NULL)
        RETURNING id
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .bind(score)
    .bind(grade)
    .bind(score.is_some())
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

/// Whether the submission's grade has been posted — Canvas' `posted_at`
/// stamp is the thing that releases a grade to its student
/// (`app/models/abstract_assignment.rb:4386`,
/// `app/models/submission.rb:3271-3273`).
async fn is_posted(pool: &PgPool, submission_id: i64) -> bool {
    let row: Option<(Option<chrono::NaiveDateTime>,)> =
        sqlx::query_as("SELECT posted_at FROM submissions WHERE id = $1")
            .bind(submission_id)
            .fetch_optional(pool)
            .await
            .expect("read posted_at");
    row.map(|(posted,)| posted.is_some()).unwrap_or(false)
}

/// The progress rows the mutation wrote for the course.
async fn progress_rows(pool: &PgPool, course_id: i64) -> Vec<(i64, String, String, i32, String)> {
    let rows: Vec<(i64, String, String, i32, String)> = sqlx::query_as(
        "SELECT id, tag, workflow_state, completion, message FROM progress \
         WHERE context_type = 'Course' AND context_id = $1 ORDER BY id",
    )
    .bind(course_id)
    .fetch_all(pool)
    .await
    .expect("read the progress rows");
    rows
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query(
        "DELETE FROM progress WHERE context_type = 'Course' AND context_id IN \
         (SELECT id FROM courses WHERE course_code LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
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
// 1. The unmodified operation runs and the progress reports the work
// ---------------------------------------------------------------------------

/// The frontend operation, run verbatim, posts the grades and answers with
/// the progress of that work.
///
/// Canvas creates the progress on the course with the tag of the mutation
/// (`app/graphql/mutations/post_assignment_grades.rb:65`) and hands it to
/// the job that posts the submissions (`:72-82`). The port runs the posting
/// inline, so the progress row is born completed — and it must report what
/// the run actually did, not a constant: the assignment, the moment the
/// grades were posted and the students they were posted for, which is Canvas'
/// `progress.set_results(assignment_id:, posted_at:, user_ids:)`
/// (`app/models/abstract_assignment.rb:4413`).
#[tokio::test]
async fn the_unmodified_operation_posts_the_grades_and_reports_the_work() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "PagCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Posting Assignment").await;
    let submission = seed_submission(&pool, assignment, student, Some(88.0), Some("88")).await;

    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        POSTASSIGNMENTGRADES_DOCUMENT,
        json!({ "assignmentId": assignment.to_string(), "gradedOnly": false }),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "the unmodified operation must run: {body}"
    );

    let progress = &body["data"]["postAssignmentGrades"]["progress"];
    assert!(
        !progress.is_null(),
        "the payload carries the progress of the posting: {body}"
    );
    assert_eq!(progress["state"], "completed", "{body}");
    let progress_id: i64 = progress["_id"]
        .as_str()
        .expect("the progress carries its own id")
        .parse()
        .expect("the progress id is numeric");

    // The progress is a real row, and it is the row the answer carries.
    let rows = progress_rows(&pool, course).await;
    assert_eq!(rows.len(), 1, "one progress row for the run: {rows:?}");
    let (id, tag, workflow_state, completion, message) = &rows[0];
    assert_eq!(*id, progress_id, "the answer carries this row: {rows:?}");
    assert_eq!(tag, "post_assignment_grades", "{rows:?}");
    assert_eq!(workflow_state, "completed", "{rows:?}");
    assert_eq!(*completion, 100, "{rows:?}");
    assert!(
        message.contains(&format!("assignment_id={assignment}")),
        "the progress names the assignment it posted: {rows:?}"
    );
    assert!(
        message.contains(&format!("user_ids={student}")),
        "the progress names the students it posted for: {rows:?}"
    );
    assert!(
        message.contains("posted_count=1"),
        "the progress reports how many grades it posted: {rows:?}"
    );

    // The grade is out: the submission carries the stamp that releases it
    // (`app/models/abstract_assignment.rb:4386`).
    assert!(
        is_posted(&pool, submission).await,
        "the posted submission carries posted_at"
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 2. Only the intended grades become visible
// ---------------------------------------------------------------------------

/// `gradedOnly` posts the postable submissions only.
///
/// Canvas picks the scope with
/// `submissions_scope = input[:graded_only] ? assignment.submissions.postable :
/// assignment.submissions` (`app/graphql/mutations/post_assignment_grades.rb:62`),
/// and `postable` is `graded.union(with_hidden_comments).union(with_sticker)`
/// (`app/models/submission.rb:232-236`) — a submission that was never graded
/// is not in it. The negative half matters: the submission that was not
/// posted must not be written at all.
#[tokio::test]
async fn graded_only_posts_only_the_postable_submissions() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let graded_student = seed_user(&pool, &prefix, "Graded", "student").await;
    let ungraded_student = seed_user(&pool, &prefix, "Ungraded", "student").await;
    let course = seed_course(&pool, &prefix, "PagGradedOnlyCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, graded_student, course, "student").await;
    seed_enrollment(&pool, ungraded_student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Graded Only Assignment").await;
    let graded_sub =
        seed_submission(&pool, assignment, graded_student, Some(88.0), Some("88")).await;
    let ungraded_sub = seed_submission(&pool, assignment, ungraded_student, None, None).await;

    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        POSTASSIGNMENTGRADES_DOCUMENT,
        json!({ "assignmentId": assignment.to_string(), "gradedOnly": true }),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "the unmodified operation must run: {body}"
    );

    assert!(
        is_posted(&pool, graded_sub).await,
        "the graded submission is posted"
    );
    assert!(
        !is_posted(&pool, ungraded_sub).await,
        "the submission that was never graded is not written: only the "
            + "postable submissions are posted"
    );

    // The progress reports the work that was done, not the whole course.
    let rows = progress_rows(&pool, course).await;
    assert_eq!(rows.len(), 1, "one progress row for the run: {rows:?}");
    let (_, _, _, _, message) = &rows[0];
    assert!(
        message.contains(&format!("user_ids={graded_student}")),
        "the progress names the student whose grade was posted: {rows:?}"
    );
    assert!(
        !message.contains(&format!("user_ids={ungraded_student}")),
        "the progress does not name a student whose grade was not posted: {rows:?}"
    );
    assert!(
        message.contains("posted_count=1"),
        "the progress reports one posted grade: {rows:?}"
    );

    cleanup(&pool, &prefix).await;
}

/// A grade the teacher did not post is not visible; a grade that was posted
/// is.
///
/// Canvas hides the grade of an unposted submission from its student
/// (`app/models/submission.rb:3246-3254`) and releases it when the teacher
/// posts the assignment's grades
/// (`app/models/abstract_assignment.rb:4386`). The port reads the same
/// `posted_at` column through the same guard
/// (`src/submission.rs:318-345`).
#[tokio::test]
async fn a_posted_grade_becomes_visible_to_its_student_and_an_unposted_one_stays_hidden() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "PagVisibilityCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Visibility Assignment").await;
    seed_submission(&pool, assignment, student, Some(88.0), Some("88")).await;

    let variables = json!({ "assignmentId": assignment.to_string() });
    let student_token = auth(student, "student");

    // Before the posting: the student sees their submission, but not the
    // grade — Canvas' `hide_grade_from_student?`.
    let body = gql_post(
        &server,
        &student_token,
        GETSUBMISSIONBYASSIGNMENTQUERY_DOCUMENT,
        variables.clone(),
    )
    .await;
    let nodes = body["data"]["legacyNode"]["submissionsConnection"]["nodes"]
        .as_array()
        .unwrap_or_else(|| panic!("submission nodes array missing: {body}"));
    assert_eq!(
        nodes.len(),
        1,
        "the student sees their own submission: {body}"
    );
    assert!(
        nodes[0]["grade"].is_null(),
        "the grade is not out yet: {body}"
    );
    assert!(
        nodes[0]["score"].is_null(),
        "the score is not out yet: {body}"
    );

    // The teacher posts the grades.
    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        POSTASSIGNMENTGRADES_DOCUMENT,
        json!({ "assignmentId": assignment.to_string(), "gradedOnly": false }),
    )
    .await;
    assert!(
        body.get("errors").is_none(),
        "the unmodified operation must run: {body}"
    );

    // After the posting: the same student sees the grade.
    let body = gql_post(
        &server,
        &student_token,
        GETSUBMISSIONBYASSIGNMENTQUERY_DOCUMENT,
        variables,
    )
    .await;
    let nodes = body["data"]["legacyNode"]["submissionsConnection"]["nodes"]
        .as_array()
        .unwrap_or_else(|| panic!("submission nodes array missing: {body}"));
    assert_eq!(
        nodes.len(),
        1,
        "the student sees their own submission: {body}"
    );
    assert_eq!(nodes[0]["grade"], "88", "the grade is out: {body}");
    assert_eq!(nodes[0]["score"], 88.0, "the score is out: {body}");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 3. An unauthorized caller cannot post the grades
// ---------------------------------------------------------------------------

/// A caller who may not grade the assignment cannot post its grades.
///
/// Canvas checks the assignment's `:grade` right with
/// `verify_authorized_action!(assignment, :grade)`
/// (`app/graphql/mutations/post_assignment_grades.rb:43`), and
/// `Mutations::BaseMutation#verify_authorized_action!` answers "not found" for
/// a caller without it (`app/graphql/mutations/base_mutation.rb:54-56`). The
/// assignment grants that right to a caller with `manage_grades` on the course
/// (`app/models/abstract_assignment.rb:2176-2177`), so a student of the
/// course and an actor outside it are both refused — and nothing is posted.
#[tokio::test]
async fn an_unauthorized_caller_cannot_post_the_grades() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let outsider = seed_user(&pool, &prefix, "Outsider", "student").await;
    let course = seed_course(&pool, &prefix, "PagAuthCourse").await;
    let other_course = seed_course(&pool, &prefix, "PagOtherCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    seed_enrollment(&pool, outsider, other_course, "student").await;
    let assignment = seed_assignment(&pool, course, "Auth Assignment").await;
    let submission = seed_submission(&pool, assignment, student, Some(88.0), Some("88")).await;

    let variables = json!({ "assignmentId": assignment.to_string(), "gradedOnly": false });

    // The student of the course may not grade it.
    let body = gql_post(
        &server,
        &auth(student, "student"),
        POSTASSIGNMENTGRADES_DOCUMENT,
        variables.clone(),
    )
    .await;
    assert!(
        error_messages(&body).contains("not found"),
        "Canvas answers `not found` for a caller without the `:grade` right: {body}"
    );
    assert!(
        !is_posted(&pool, submission).await,
        "the unauthorized caller posted nothing"
    );

    // An actor outside the course may not either.
    let body = gql_post(
        &server,
        &auth(outsider, "student"),
        POSTASSIGNMENTGRADES_DOCUMENT,
        variables,
    )
    .await;
    assert!(
        error_messages(&body).contains("not found"),
        "Canvas answers `not found` for a caller without the `:grade` right: {body}"
    );
    assert!(
        !is_posted(&pool, submission).await,
        "the unauthorized caller posted nothing"
    );

    // No progress row was written for a refused run.
    assert!(
        progress_rows(&pool, course).await.is_empty(),
        "a refused run writes no progress"
    );

    cleanup(&pool, &prefix).await;
}
