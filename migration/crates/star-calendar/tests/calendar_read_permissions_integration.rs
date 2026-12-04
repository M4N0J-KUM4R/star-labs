//! Integration tests for the calendar read/deny rules.
//!
//! Canvas' `CalendarEvent` policy (`app/models/calendar_event.rb:690-735`)
//! and the `calendar_events_api` controller decide three things the port has
//! to answer the same way:
//!
//! - `require_user_or_observer`
//!   (`app/controllers/calendar_events_api_controller.rb:2089-2102`) asks the
//!   observee for `:read`, so a missing user is a 404 and a caller without the
//!   right is a 403;
//! - `participants`
//!   (`app/controllers/calendar_events_api_controller.rb:714-725`) answers an
//!   empty list for an event that is not an appointment group;
//! - `reserve` (`app/controllers/calendar_events_api_controller.rb:679-683`)
//!   asks the event for `:reserve`, a right the policy grants to appointment
//!   groups only, so an ordinary event is a 403 — and `update`
//!   (`app/controllers/calendar_events_api_controller.rb:780-782`) asks for
//!   `:update`, which the policy withholds from a deleted event.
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
        "cal-acl-{}-{}-{}",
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
            .merge(star_calendar::router())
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

async fn seed_account(pool: &PgPool, prefix: &str) -> i64 {
    sqlx::query_scalar("INSERT INTO accounts (name) VALUES ($1) RETURNING id")
        .bind(format!("{prefix}-account"))
        .fetch_one(pool)
        .await
        .expect("seed account")
}

async fn seed_course(pool: &PgPool, prefix: &str, name: &str, account_id: i64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO courses (name, course_code, account_id) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(format!("{prefix}-{name}"))
    .bind(format!("{prefix}-{name}"))
    .bind(account_id)
    .fetch_one(pool)
    .await
    .expect("seed course")
}

async fn seed_enrollment(pool: &PgPool, user_id: i64, course_id: i64, role: &str) {
    sqlx::query(
        "INSERT INTO enrollments (user_id, course_id, role, workflow_state) \
         VALUES ($1, $2, $3, 'active')",
    )
    .bind(user_id)
    .bind(course_id)
    .bind(role)
    .execute(pool)
    .await
    .expect("seed enrollment");
}

/// A course event that is already deleted — the state the recorded corpus
/// answers in.
async fn seed_deleted_event(pool: &PgPool, course_id: i64) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO calendar_events
            (course_id, title, start_at, end_at, workflow_state)
        VALUES ($1, 'Deleted Event', now(), now() + interval '1 hour', 'deleted')
        RETURNING id
        "#,
    )
    .bind(course_id)
    .fetch_one(pool)
    .await
    .expect("seed event")
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM accounts WHERE name LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
}

#[tokio::test]
async fn an_account_admin_may_read_another_users_calendar() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account_id = seed_account(&pool, &prefix).await;
    let course_id = seed_course(&pool, &prefix, "course", account_id).await;
    let admin_id = seed_user(&pool, &prefix, "admin", "teacher").await;
    let target_id = seed_user(&pool, &prefix, "student", "student").await;
    let stranger_id = seed_user(&pool, &prefix, "stranger", "student").await;

    sqlx::query("INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'admin')")
        .bind(account_id)
        .bind(admin_id)
        .execute(&pool)
        .await
        .expect("seed account admin");
    seed_enrollment(&pool, target_id, course_id, "student").await;

    // The admin holds `manage_user_logins` on an account of the target, so
    // the target grants `:read` (`app/models/user.rb:1528-1529`).
    let res = server
        .get(&format!("/users/{target_id}/calendar_events"))
        .add_header("Authorization", auth(admin_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 200);

    // The target may always read its own calendar.
    let res = server
        .get(&format!("/users/{target_id}/calendar_events"))
        .add_header("Authorization", auth(target_id, "student"))
        .await;
    assert_eq!(res.status_code(), 200);

    // A stranger may not.
    let res = server
        .get(&format!("/users/{target_id}/calendar_events"))
        .add_header("Authorization", auth(stranger_id, "student"))
        .await;
    assert_eq!(res.status_code(), 403);

    // A missing user is a 404 — Canvas resolves the observee first
    // (`app/controllers/calendar_events_api_controller.rb:2092`).
    let res = server
        .get("/users/99999999/calendar_events")
        .add_header("Authorization", auth(admin_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 404);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn an_ordinary_event_has_no_participants() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account_id = seed_account(&pool, &prefix).await;
    let course_id = seed_course(&pool, &prefix, "course", account_id).await;
    let teacher_id = seed_user(&pool, &prefix, "teacher", "teacher").await;
    let stranger_id = seed_user(&pool, &prefix, "stranger", "student").await;
    seed_enrollment(&pool, teacher_id, course_id, "teacher").await;
    let event_id = seed_deleted_event(&pool, course_id).await;

    // Canvas answers an empty list for an event that is not an appointment
    // group (`app/controllers/calendar_events_api_controller.rb:717`) — and it
    // finds the event even though it is deleted
    // (`app/controllers/calendar_events_api_controller.rb:1590-1598`).
    let res = server
        .get(&format!("/calendar_events/{event_id}/participants"))
        .add_header("Authorization", auth(teacher_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 200);
    let body: Value = res.json();
    assert_eq!(body, Value::from(serde_json::json!([])));

    let res = server
        .get(&format!("/calendar_events/{event_id}/participants"))
        .add_header("Authorization", auth(stranger_id, "student"))
        .await;
    assert_eq!(res.status_code(), 200);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn an_ordinary_event_can_not_be_reserved_or_updated() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account_id = seed_account(&pool, &prefix).await;
    let course_id = seed_course(&pool, &prefix, "course", account_id).await;
    let teacher_id = seed_user(&pool, &prefix, "teacher", "teacher").await;
    seed_enrollment(&pool, teacher_id, course_id, "teacher").await;
    let event_id = seed_deleted_event(&pool, course_id).await;

    // `:reserve` is granted to appointment groups only
    // (`app/models/calendar_event.rb:709-715`).
    let res = server
        .post(&format!("/calendar_events/{event_id}/reservations"))
        .add_header("Authorization", auth(teacher_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 403);

    let res = server
        .post(&format!("/calendar_events/{event_id}/reservations/3"))
        .add_header("Authorization", auth(teacher_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 403);

    // `:update` is withheld from a deleted event
    // (`app/models/calendar_event.rb:726-735`).
    let res = server
        .put(&format!("/calendar_events/{event_id}"))
        .add_header("Authorization", auth(teacher_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 403);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_course_timetable_is_an_object_and_its_writes_need_the_parameter() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account_id = seed_account(&pool, &prefix).await;
    let course_id = seed_course(&pool, &prefix, "course", account_id).await;
    let teacher_id = seed_user(&pool, &prefix, "teacher", "teacher").await;
    let student_id = seed_user(&pool, &prefix, "student", "student").await;
    seed_enrollment(&pool, teacher_id, course_id, "teacher").await;
    seed_enrollment(&pool, student_id, course_id, "student").await;

    // Canvas renders the course's stored `timetable_data`, which is empty
    // (`app/controllers/calendar_events_api_controller.rb:1526-1527`).
    let res = server
        .get(&format!("/courses/{course_id}/calendar_events/timetable"))
        .add_header("Authorization", auth(teacher_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 200);
    let body: Value = res.json();
    assert_eq!(body, Value::from(serde_json::json!({})));

    // `manage_calendar` on the course is a teacher/admin right.
    let res = server
        .get(&format!("/courses/{course_id}/calendar_events/timetable"))
        .add_header("Authorization", auth(student_id, "student"))
        .await;
    assert_eq!(res.status_code(), 403);

    // Canvas reads `params[:timetables]` and calls `to_unsafe_h` on it
    // (`app/controllers/calendar_events_api_controller.rb:1477`): with no
    // parameter the call raises and Canvas answers a 500.
    let res = server
        .post(&format!("/courses/{course_id}/calendar_events/timetable"))
        .add_header("Authorization", auth(teacher_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 500);

    // The same for `params[:events]`
    // (`app/controllers/calendar_events_api_controller.rb:1567`).
    let res = server
        .post(&format!(
            "/courses/{course_id}/calendar_events/timetable_events"
        ))
        .add_header("Authorization", auth(teacher_id, "teacher"))
        .await;
    assert_eq!(res.status_code(), 500);

    // A caller without `manage_calendar` is turned away before the parameter
    // is read.
    let res = server
        .post(&format!("/courses/{course_id}/calendar_events/timetable"))
        .add_header("Authorization", auth(student_id, "student"))
        .await;
    assert_eq!(res.status_code(), 403);

    cleanup(&pool, &prefix).await;
}
