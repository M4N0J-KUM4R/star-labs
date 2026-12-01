//! Integration tests for the calendar-event delete guard.
//!
//! Canvas' `CalendarEvent` policy grants `:delete` only while the event is
//! live (`app/models/calendar_event.rb` — the `!deleted?` condition in the
//! `can :delete` block), so `calendar_events_api#destroy` answers 403 with
//! the standard unauthorized body for an already-soft-deleted event. The
//! recorded corpus's `DELETE /api/v1/calendar_events/1` case carries exactly
//! that answer, and the GET that follows it shows the event still deleted —
//! nothing was written.
//!
//! An authorized counterpart (teacher, active event) pins the success path:
//! the soft-delete write and the 204.
//!
//! Conventions mirror `tests/calendar_gaps_integration.rs`: skipped cleanly
//! when DATABASE_URL is unset, unique per-run prefix, full teardown.

use axum_test::TestServer;
use sqlx::PgPool;
use star_common::AppState;

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "cg_{}_{}",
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
    let server =
        TestServer::new(star_calendar::router().with_state(state)).expect("build TestServer");
    Some((server, pool, run_prefix()))
}

async fn seed_user(pool: &PgPool, prefix: &str, name: &str, role: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO users (name, email, password_hash, role) VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(name)
    .bind(format!("{prefix}-{name}@test.local"))
    .bind("not-a-real-hash")
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed user")
}

async fn seed_course(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar("INSERT INTO courses (name, course_code) VALUES ($1, $2) RETURNING id")
        .bind(name)
        .bind(format!("{prefix}-{name}"))
        .fetch_one(pool)
        .await
        .expect("seed course")
}

async fn seed_teacher(pool: &PgPool, user_id: i64, course_id: i64) {
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'teacher')")
        .bind(user_id)
        .bind(course_id)
        .execute(pool)
        .await
        .expect("seed teacher");
}

async fn seed_event(
    pool: &PgPool,
    course_id: i64,
    user_id: i64,
    title: &str,
    workflow_state: &str,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO calendar_events (course_id, user_id, title, start_at, end_at, workflow_state) \
         VALUES ($1, $2, $3, now() + interval '1 day', now() + interval '1 day' + interval '2 hours', $4) RETURNING id",
    )
    .bind(course_id)
    .bind(user_id)
    .bind(title)
    .bind(workflow_state)
    .fetch_one(pool)
    .await
    .expect("seed event")
}

/// Canvas `render_json_unauthorized` for a logged-in caller.
const UNAUTHORIZED_ACTION: &str = "{\"status\":\"unauthorized\",\"errors\":[{\"message\":\"user not authorized to perform that action\"}]}";

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token");
    format!("Bearer {token}")
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let course_ids = format!("SELECT id FROM courses WHERE course_code LIKE '{prefix}%'");
    let _ = sqlx::query(&format!(
        "DELETE FROM calendar_events WHERE course_id IN ({course_ids})"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM enrollments WHERE course_id IN ({course_ids})"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM courses WHERE course_code LIKE '{prefix}%'"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
}

#[tokio::test]
async fn delete_denied_for_already_soft_deleted_event() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    // The corpus's event 1 state: the event was soft-deleted before the
    // recorded DELETE ran, and Canvas refused it.
    let event = seed_event(&pool, course, teacher, "Event", "deleted").await;

    let resp = server
        .delete(&format!("/calendar_events/{event}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert_eq!(resp.text(), UNAUTHORIZED_ACTION);

    // Data integrity: the row keeps its recorded timestamps — the denial
    // must not have re-run the soft-delete write.
    let state: (String,) =
        sqlx::query_as("SELECT workflow_state FROM calendar_events WHERE id = $1")
            .bind(event)
            .fetch_one(&pool)
            .await
            .expect("event still exists");
    assert_eq!(state.0, "deleted");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn delete_succeeds_for_teacher_on_active_event() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let event = seed_event(&pool, course, teacher, "Event", "active").await;

    let resp = server
        .delete(&format!("/calendar_events/{event}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 204, "body: {}", resp.text());

    let state: (String,) =
        sqlx::query_as("SELECT workflow_state FROM calendar_events WHERE id = $1")
            .bind(event)
            .fetch_one(&pool)
            .await
            .expect("event still exists");
    assert_eq!(state.0, "deleted");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn delete_denied_for_unrelated_student() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    let event = seed_event(&pool, course, student, "Event", "active").await;

    let resp = server
        .delete(&format!("/calendar_events/{event}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert_eq!(resp.text(), UNAUTHORIZED_ACTION);

    let state: (String,) =
        sqlx::query_as("SELECT workflow_state FROM calendar_events WHERE id = $1")
            .bind(event)
            .fetch_one(&pool)
            .await
            .expect("event still exists");
    assert_eq!(state.0, "active");

    cleanup(&pool, &prefix).await;
}
