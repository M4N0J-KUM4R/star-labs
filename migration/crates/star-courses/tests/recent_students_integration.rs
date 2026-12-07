//! Integration test for `GET /courses/{courseId}/recent_students`.
//!
//! Canvas' scope is `User.for_course_with_last_login`
//! (`app/models/user.rb:505-519`): every STUDENT enrollment in the course,
//! with `last_login` the maximum `pseudonyms.current_login_at` of the
//! pseudonyms in the course's ROOT ACCOUNT, ordered by `last_login DESC
//! NULLS LAST`.
//!
//! The students who NEVER LOGGED IN are in that list — Canvas does not
//! filter them out — so the port must not either. The recorded Canvas body
//! for `courses-get-courses-recent-students` is exactly that case: both
//! students carry `"last_login": null`.
//!
//! Skipped cleanly when DATABASE_URL is not set; uses a unique per-run
//! prefix plus full teardown so repeat runs against a shared DB are safe.

use axum_test::TestServer;
use sqlx::PgPool;
use star_common::AppState;

const JWT_SECRET: &str = "test-jwt-secret";

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "rs_{}_{}",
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
        jwt_secret: JWT_SECRET.to_string(),
    };
    let server =
        TestServer::new(star_courses::router().with_state(state)).expect("build TestServer");
    Some((server, pool, run_prefix()))
}

async fn seed_user(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO users (name, email, password_hash, role) \
         VALUES ($1, $2, 'not-a-real-hash', 'student') RETURNING id",
    )
    .bind(name)
    .bind(format!("{prefix}-{name}@test.local"))
    .fetch_one(pool)
    .await
    .expect("seed user")
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query(
        "DELETE FROM enrollments WHERE course_id IN \
         (SELECT id FROM courses WHERE course_code = 'RS')",
    )
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code = 'RS'")
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
}

/// A teacher of the course may read the recent students, and a student who
/// never logged in is IN the list.
#[tokio::test]
async fn a_student_who_never_logged_in_is_in_the_list() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account_id: i64 = sqlx::query_scalar(
        "INSERT INTO accounts (name, workflow_state) VALUES ($1, 'active') RETURNING id",
    )
    .bind(format!("{prefix}-acct"))
    .fetch_one(&pool)
    .await
    .expect("seed account");

    let course_id: i64 = sqlx::query_scalar(
        "INSERT INTO courses (name, course_code, account_id, root_account_id, workflow_state) \
         VALUES ('recent students course', 'RS', $1, $1, 'available') RETURNING id",
    )
    .bind(account_id)
    .fetch_one(&pool)
    .await
    .expect("seed course");

    let teacher_id = seed_user(&pool, &prefix, "teacher").await;
    let student_id = seed_user(&pool, &prefix, "student").await;

    for (user_id, role, kind) in [
        (teacher_id, "teacher", "TeacherEnrollment"),
        (student_id, "student", "StudentEnrollment"),
    ] {
        sqlx::query(
            "INSERT INTO enrollments (user_id, course_id, role, type, workflow_state) \
             VALUES ($1, $2, $3, $4, 'active')",
        )
        .bind(user_id)
        .bind(course_id)
        .bind(role)
        .bind(kind)
        .execute(&pool)
        .await
        .expect("seed enrollment");
    }

    // The student has NO pseudonym, so `last_login` is null — Canvas still
    // lists them.
    let token = star_auth::create_token(teacher_id, "teacher", JWT_SECRET).expect("mint token");
    let resp = server
        .get(&format!("/courses/{course_id}/recent_students"))
        .add_header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: serde_json::Value = resp.json();
    let students = body.as_array().expect("Canvas renders a plain array");
    let ids: Vec<i64> = students
        .iter()
        .map(|student| student["id"].as_i64().expect("id"))
        .collect();

    assert!(
        ids.contains(&student_id),
        "the student who never logged in is in the list: {ids:?}"
    );
    for student in students {
        assert!(
            student["last_login"].is_null(),
            "the student has no login: {student}"
        );
    }

    cleanup(&pool, &prefix).await;
}

/// A student may not read the recent students of the course.
#[tokio::test]
async fn a_student_may_not_read_the_recent_students() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account_id: i64 = sqlx::query_scalar(
        "INSERT INTO accounts (name, workflow_state) VALUES ($1, 'active') RETURNING id",
    )
    .bind(format!("{prefix}-acct"))
    .fetch_one(&pool)
    .await
    .expect("seed account");

    let course_id: i64 = sqlx::query_scalar(
        "INSERT INTO courses (name, course_code, account_id, root_account_id, workflow_state) \
         VALUES ('recent students course', 'RS', $1, $1, 'available') RETURNING id",
    )
    .bind(account_id)
    .fetch_one(&pool)
    .await
    .expect("seed course");

    let student_id = seed_user(&pool, &prefix, "student").await;
    sqlx::query(
        "INSERT INTO enrollments (user_id, course_id, role, type, workflow_state) \
         VALUES ($1, $2, 'student', 'StudentEnrollment', 'active')",
    )
    .bind(student_id)
    .bind(course_id)
    .execute(&pool)
    .await
    .expect("seed enrollment");

    let token = star_auth::create_token(student_id, "student", JWT_SECRET).expect("mint token");
    let resp = server
        .get(&format!("/courses/{course_id}/recent_students"))
        .add_header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
        .await;

    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}
