//! Integration tests for the grading count of the todo list.
//!
//! Canvas counts the submissions that need grading in three steps
//! (`app/models/user_learning_object_scopes.rb:420-441`,
//! `app/models/assignments/needs_grading_count_query.rb:415-421`,
//! `app/models/submission.rb:399-409`):
//!
//! * the submission's author must be enrolled in the course **as a student**
//!   -- `Enrollment.active_student_conditions`
//!   (`app/models/enrollment.rb:177-179`);
//! * the submission must meet `Submission.needs_grading_conditions`
//!   (`app/models/submission.rb:399-409`); and
//! * the count is of DISTINCT submissions (the total) and of DISTINCT
//!   students (the count inside a todo item).
//!
//! The port counted the rows of every ungraded submission in the caller's
//! courses, so a teacher's own ungraded submission raised the count.
//!
//! Skipped cleanly when DATABASE_URL is unset. Unique per-run prefix + full
//! teardown so repeat runs against a shared database are safe.

use axum_test::TestServer;
use serde_json::Value;
use sqlx::PgPool;
use star_common::AppState;

const JWT_SECRET: &str = "test-jwt-secret";

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "todo-count-{}-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis(),
        n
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
        jwt_secret: JWT_SECRET.to_string(),
    };
    let server = TestServer::new(
        axum::Router::new()
            .merge(star_users::router())
            .with_state(state),
    )
    .expect("build TestServer");
    Some((server, pool, run_prefix()))
}

fn auth(user_id: i64, role: &str) -> String {
    format!(
        "Bearer {}",
        star_auth::create_token(user_id, role, JWT_SECRET).expect("mint token")
    )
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
        "INSERT INTO courses (name, course_code, workflow_state) \
         VALUES ($1, $2, 'available') RETURNING id",
    )
    .bind(format!("{prefix}-{name}"))
    .bind(format!("{prefix}-{name}"))
    .fetch_one(pool)
    .await
    .expect("seed course")
}

async fn seed_assignment(pool: &PgPool, prefix: &str, course_id: i64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO assignments (course_id, title, workflow_state) \
         VALUES ($1, $2, 'published') RETURNING id",
    )
    .bind(course_id)
    .bind(format!("{prefix}-assignment"))
    .fetch_one(pool)
    .await
    .expect("seed assignment")
}

/// An enrollment, with the Canvas type when `canvas_type` is given.
///
/// The port keeps the Canvas type on `enrollments.type` when the row carries
/// it and derives it from the legacy `role` otherwise
/// (`crates/star-courses/src/lib.rs:677-683`), so a row without the type
/// exercises the fallback.
async fn seed_enrollment(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
    role: &str,
    canvas_type: Option<&str>,
) {
    sqlx::query(
        "INSERT INTO enrollments (user_id, course_id, role, type, workflow_state) \
         VALUES ($1, $2, $3, $4, 'active') ON CONFLICT DO NOTHING",
    )
    .bind(user_id)
    .bind(course_id)
    .bind(role)
    .bind(canvas_type)
    .execute(pool)
    .await
    .expect("seed enrollment");
}

/// An ungraded submission: a submission type, no score, not excused, and in
/// the `submitted` state -- the shape `needs_grading_conditions` wants.
async fn seed_ungraded_submission(pool: &PgPool, assignment_id: i64, user_id: i64) {
    sqlx::query(
        "INSERT INTO submissions \
           (assignment_id, user_id, body, submission_type, workflow_state, excused) \
         VALUES ($1, $2, 'work', 'online_text_entry', 'submitted', false)",
    )
    .bind(assignment_id)
    .bind(user_id)
    .execute(pool)
    .await
    .expect("seed submission");
}

/// The count the todo item count answers.
async fn todo_item_count(server: &TestServer, teacher: i64) -> i64 {
    let resp = server
        .get("/users/self/todo_item_count")
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    body["needs_grading_count"]
        .as_i64()
        .expect("needs_grading_count")
}

// The count inside a todo ITEM is not this crate's: `GET /users/self/todo` is
// routed by `star-dashboard` (`crates/star-dashboard/src/lib.rs:1503`), which
// counts the per-assignment submissions itself.

async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
}

#[tokio::test]
async fn a_teachers_own_ungraded_submission_does_not_raise_the_count() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let course_id = seed_course(&pool, &prefix, "course").await;
    let assignment_id = seed_assignment(&pool, &prefix, course_id).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    seed_enrollment(
        &pool,
        teacher,
        course_id,
        "teacher",
        Some("TeacherEnrollment"),
    )
    .await;
    seed_enrollment(
        &pool,
        student,
        course_id,
        "student",
        Some("StudentEnrollment"),
    )
    .await;

    // The student's submission needs grading.
    seed_ungraded_submission(&pool, assignment_id, student).await;
    // The teacher's own submission does not: a teacher is not enrolled as a
    // student in the course, so Canvas does not count it
    // (`Submission.needs_grading` joins the author's enrollment and requires
    // an active student -- app/models/submission.rb:455-463).
    seed_ungraded_submission(&pool, assignment_id, teacher).await;

    assert_eq!(
        todo_item_count(&server, teacher).await,
        1,
        "the teacher's own submission must not be counted"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn one_student_counts_once_even_when_the_join_repeats_the_row() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let course_id = seed_course(&pool, &prefix, "course").await;
    let assignment_id = seed_assignment(&pool, &prefix, course_id).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    seed_enrollment(
        &pool,
        teacher,
        course_id,
        "teacher",
        Some("TeacherEnrollment"),
    )
    .await;
    seed_enrollment(
        &pool,
        student,
        course_id,
        "student",
        Some("StudentEnrollment"),
    )
    .await;
    // A second enrollment of the same student in the same course that also
    // counts as a student -- a student view, the way the replay seed carries
    // one -- so the enrollment join repeats the submission row. Canvas counts
    // distinct submissions and distinct students
    // (`app/models/assignments/needs_grading_count_query.rb:415-421`).
    seed_enrollment(
        &pool,
        student,
        course_id,
        "observer",
        Some("StudentViewEnrollment"),
    )
    .await;

    seed_ungraded_submission(&pool, assignment_id, student).await;

    assert_eq!(todo_item_count(&server, teacher).await, 1);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_count_works_without_the_canvas_enrollment_type() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let course_id = seed_course(&pool, &prefix, "course").await;
    let assignment_id = seed_assignment(&pool, &prefix, course_id).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    // No Canvas type on the rows: the port's own enrollment writes leave
    // `enrollments.type` NULL, so the count has to fall back to the legacy
    // role (`crates/star-courses/src/lib.rs:677-683`).
    seed_enrollment(&pool, teacher, course_id, "teacher", None).await;
    seed_enrollment(&pool, student, course_id, "student", None).await;

    seed_ungraded_submission(&pool, assignment_id, student).await;

    assert_eq!(todo_item_count(&server, teacher).await, 1);

    cleanup(&pool, &prefix).await;
}
