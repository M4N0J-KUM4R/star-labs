//! The bulk grade update, and what a student reads after it.
//!
//! Canvas' bulk update is a REQUEST that queues a job
//! (`app/controllers/submissions_api_controller.rb:1389-1418`), and the job
//! writes the grades (`app/models/submission.rb:3392-3500`). The port
//! answers the request and writes the grades itself, so the persisted effect
//! is the one this file pins.
//!
//! The write is `grade_student` -> `save_grade_to_submission`
//! (`app/models/abstract_assignment.rb:2503-2585`):
//!
//! * a score stores the score, its text form as the GRADE, the grader and the
//!   graded timestamp, and moves the submission to `graded`;
//! * grading always writes `excused = false`, because the setter turns a
//!   falsey value into false (`app/models/submission.rb:2996-3003`);
//! * an excuse stores `excused = true` and clears the score and the grade;
//! * `posted_at` is written ONLY when the assignment does not post by hand
//!   (`app/models/abstract_assignment.rb:2549-2550`), so a manually posted
//!   assignment keeps the grade away from the student until it is posted;
//! * the comment of the entry is written with Canvas' hidden flag
//!   (`app/models/submission.rb:3460-3470`):
//!   `hidden: assignment.post_manually? && !submission.comments_posted?`.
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
        "bulk-grading-{}-{}",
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

/// A PUBLISHED assignment: Canvas only grades a published assignment
/// (`app/models/submission.rb:3400-3408`).
async fn seed_assignment(pool: &PgPool, course_id: i64, title: &str, points: f64) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO assignments (course_id, title, points_possible, workflow_state)
        VALUES ($1, $2, $3, 'published')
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

/// The post policy of an assignment: `post_manually` decides whether the
/// grade is posted with it (`app/models/abstract_assignment.rb:4335-4340`).
async fn seed_post_policy(pool: &PgPool, assignment_id: i64, course_id: i64, manually: bool) {
    sqlx::query(
        r#"
        INSERT INTO post_policies (assignment_id, course_id, post_manually)
        VALUES ($1, $2, $3)
        "#,
    )
    .bind(assignment_id)
    .bind(course_id)
    .bind(manually)
    .execute(pool)
    .await
    .expect("seed post policy");
}

async fn seed_submission(pool: &PgPool, assignment_id: i64, user_id: i64) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO submissions (assignment_id, user_id, body, submission_type, workflow_state)
        VALUES ($1, $2, 'Parity submission body.', 'online_text_entry', 'submitted')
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
    format!(
        "Bearer {}",
        star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token")
    )
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let user_ids = "SELECT id FROM users WHERE email LIKE $1";
    let course_ids = "SELECT id FROM courses WHERE course_code LIKE $1";
    let _ = sqlx::query(&format!(
        "DELETE FROM submission_comments WHERE submission_id IN (\
           SELECT id FROM submissions WHERE user_id IN ({user_ids}) \
              OR assignment_id IN (SELECT id FROM assignments WHERE course_id IN ({course_ids})))",
    ))
    .bind(format!("{prefix}%@test.local"))
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM submissions WHERE user_id IN ({user_ids}) \
         OR assignment_id IN (SELECT id FROM assignments WHERE course_id IN ({course_ids}))",
    ))
    .bind(format!("{prefix}%@test.local"))
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM post_policies WHERE assignment_id IN (\
           SELECT id FROM assignments WHERE course_id IN ({course_ids}))",
    ))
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

/// The stored grade of a submission: the score, the grade TEXT next to it,
/// the grader, the workflow state, the excuse and the two posting stamps.
#[derive(Debug, sqlx::FromRow)]
struct StoredGrade {
    score: Option<f64>,
    grade: Option<String>,
    grader_id: Option<i64>,
    workflow_state: String,
    excused: Option<bool>,
    graded_at: Option<chrono::DateTime<chrono::Utc>>,
    posted_at: Option<chrono::DateTime<chrono::Utc>>,
}

async fn stored_grade(pool: &PgPool, assignment_id: i64, user_id: i64) -> StoredGrade {
    sqlx::query_as(
        r#"
        SELECT score::float8 AS score, grade, grader_id, workflow_state, excused,
               graded_at, posted_at
        FROM submissions
        WHERE assignment_id = $1 AND user_id = $2
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .expect("read the stored grade")
}

async fn stored_comments(pool: &PgPool, assignment_id: i64, user_id: i64) -> Vec<(String, bool)> {
    sqlx::query_as::<_, (String, bool)>(
        r#"
        SELECT c.comment, COALESCE(c.hidden, false)
        FROM submission_comments c
        JOIN submissions s ON s.id = c.submission_id
        WHERE s.assignment_id = $1 AND s.user_id = $2
        ORDER BY c.id
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .fetch_all(pool)
    .await
    .expect("read the stored comments")
}

// ---------------------------------------------------------------------------
// The bulk write
// ---------------------------------------------------------------------------

/// The bulk update writes the score AND the grade text, and it writes the
/// excuse the way Canvas writes it.
#[tokio::test]
async fn the_bulk_update_writes_the_score_the_grade_text_and_the_excuse() {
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
    seed_submission(&pool, assignment, student).await;

    let url = format!("/courses/{course}/assignments/{assignment}/submissions/update_grades");

    // A score: Canvas stores the score AND the grade text
    // (`app/models/abstract_assignment.rb:2536-2537`).
    let resp = server
        .post(&url)
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({"grade_data": {student.to_string(): {"posted_grade": "88"}}}))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    let stored = stored_grade(&pool, assignment, student).await;
    assert_eq!(stored.score, Some(88.0), "the score is stored");
    assert_eq!(
        stored.grade.as_deref(),
        Some("88"),
        "the GRADE TEXT is stored next to the score"
    );
    assert_eq!(stored.grader_id, Some(teacher), "the grader is stored");
    assert_eq!(stored.workflow_state, "graded", "the submission is graded");
    assert_eq!(
        stored.excused,
        Some(false),
        "grading writes excused = false"
    );
    assert!(stored.graded_at.is_some(), "the graded timestamp is stored");
    assert!(
        stored.posted_at.is_some(),
        "an assignment that posts by itself publishes the grade with it"
    );

    // An excuse: Canvas stores `excused = true` and clears the score and
    // the grade (`app/models/abstract_assignment.rb:2525-2537`).
    let resp = server
        .post(&url)
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({"grade_data": {student.to_string(): {"excuse": true}}}))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    let stored = stored_grade(&pool, assignment, student).await;
    assert_eq!(stored.score, None, "the excuse clears the score");
    assert_eq!(stored.grade, None, "the excuse clears the grade text");
    assert_eq!(stored.excused, Some(true), "the submission is excused");
    assert_eq!(stored.workflow_state, "graded", "the submission is graded");

    // A blank grade: Canvas clears the score and the grade and writes
    // `excused = false` (`app/models/abstract_assignment.rb:2525-2537`).
    let resp = server
        .post(&url)
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({"grade_data": {student.to_string(): {"posted_grade": ""}}}))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    let stored = stored_grade(&pool, assignment, student).await;
    assert_eq!(stored.score, None, "the blank grade clears the score");
    assert_eq!(stored.grade, None, "the blank grade clears the grade text");
    assert_eq!(
        stored.excused,
        Some(false),
        "a blank grade is not an excuse"
    );

    cleanup(&pool, &prefix).await;
}

/// A manually posted assignment keeps the grade away from the student, and
/// the comment of the bulk update stays HIDDEN until the comments are posted.
#[tokio::test]
async fn a_manually_posted_assignment_keeps_the_grade_and_the_comment_away() {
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
    seed_post_policy(&pool, assignment, course, true).await;
    seed_submission(&pool, assignment, student).await;

    let url = format!("/courses/{course}/assignments/{assignment}/submissions/update_grades");
    let resp = server
        .post(&url)
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({"grade_data": {student.to_string(): {
            "posted_grade": "88",
            "text_comment": "bulk feedback"
        }}}))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    // The grade is stored, but NOT posted: Canvas sets `posted_at` only when
    // the assignment does not post by hand
    // (`app/models/abstract_assignment.rb:2549-2550`).
    let stored = stored_grade(&pool, assignment, student).await;
    assert_eq!(stored.score, Some(88.0), "the score is stored");
    assert_eq!(
        stored.posted_at, None,
        "a manually posted assignment does not publish the grade with it"
    );

    // The comment is HIDDEN, because the assignment posts by hand and the
    // comments are not posted (`app/models/submission.rb:3465-3469`).
    let comments = stored_comments(&pool, assignment, student).await;
    assert_eq!(
        comments,
        vec![("bulk feedback".to_string(), true)],
        "the comment of a manual post is hidden until the comments are posted"
    );

    // The student reads the submission: the grade is not posted, so the
    // student does not read it (`Submission#hide_grade_from_student?`).
    let resp = server
        .get(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json::<Value>();
    assert_eq!(
        body.get("score"),
        Some(&Value::Null),
        "the student reads no score"
    );
    assert_eq!(
        body.get("grade"),
        Some(&Value::Null),
        "the student reads no grade"
    );

    // The teacher reads the same submission: the grade is the teacher's.
    let resp = server
        .get(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json::<Value>();
    assert_eq!(
        body.get("score"),
        Some(&json!(88.0)),
        "the teacher reads the score"
    );
    assert_eq!(
        body.get("grade"),
        Some(&json!("88")),
        "the teacher reads the grade"
    );

    cleanup(&pool, &prefix).await;
}

/// The bulk update grades the STUDENTS of the course and nothing else, and
/// the refused request writes nothing.
#[tokio::test]
async fn the_bulk_update_grades_the_students_and_the_refusal_writes_nothing() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let outsider = seed_user(&pool, &prefix, "Outsider", "user").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    seed_submission(&pool, assignment, student).await;

    let url = format!("/courses/{course}/assignments/{assignment}/submissions/update_grades");

    // The teacher is not a student of the course, so Canvas does not grade
    // them (`app/models/submission.rb:3413-3415`).
    let resp = server
        .post(&url)
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({"grade_data": {teacher.to_string(): {"posted_grade": "99"}}}))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let teacher_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM submissions WHERE assignment_id = $1 AND user_id = $2",
    )
    .bind(assignment)
    .bind(teacher)
    .fetch_one(&pool)
    .await
    .expect("count the rows");
    assert_eq!(teacher_rows, 0, "a teacher is not graded");

    // The outsider may not grade at all.
    let resp = server
        .post(&url)
        .add_header(axum::http::header::AUTHORIZATION, auth(outsider, "user"))
        .json(&json!({"grade_data": {student.to_string(): {"posted_grade": "99"}}}))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    let stored = stored_grade(&pool, assignment, student).await;
    assert_eq!(stored.score, None, "the refused request wrote nothing");
    assert_eq!(stored.grade, None, "the refused request wrote nothing");

    cleanup(&pool, &prefix).await;
}
