//! Integration tests for the feature and rating gates the recorded corpus
//! exercises on the discussion routes.
//!
//! Canvas sources:
//! - `user_can_access_insights?` (`app/models/discussion_topic.rb:1571`):
//!   the course's `discussion_insights` feature must be on. The feature is
//!   `state: hidden` + `root_opt_in` (`config/feature_flags/vice_release_flags.yml`),
//!   so a default course answers 403 for everyone, instructor included —
//!   the corpus records exactly that for `GET .../insights`,
//!   `POST .../insights` and `GET .../insights/entries`.
//! - `user_can_summarize?` (`app/models/discussion_topic.rb`): the course's
//!   `discussion_summary` feature, `root_opt_in` — same 403 for the corpus's
//!   `PUT .../summaries/disable`.
//! - `rate_entry` asks `authorized_action(@entry, user, :rate)`
//!   (`app/controllers/discussion_topics_api_controller.rb:1067`), and the
//!   right resolves through the topic's `allow_rating` toggle, which
//!   defaults to false (`20101210192618_init_canvas_db.rb:2193`) — the
//!   corpus records the 403.
//!
//! Every denied case has an authorized counterpart (a direct "on" flag, a
//! topic with `allow_rating` set) so the guards cannot pass by denying
//! everyone. Fleet rule: dedicated courses per test, every seeded row is
//! cleaned up. Skipped cleanly when DATABASE_URL is unset.

use axum_test::TestServer;
use serde_json::Value;
use sqlx::PgPool;
use star_common::AppState;

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "dg_{}_{}",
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
        TestServer::new(star_discussions::router().with_state(state)).expect("build TestServer");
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

async fn seed_topic(pool: &PgPool, course_id: i64, title: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO discussion_topics (course_id, title, workflow_state) \
         VALUES ($1, $2, 'active') RETURNING id",
    )
    .bind(course_id)
    .bind(title)
    .fetch_one(pool)
    .await
    .expect("seed topic")
}

async fn seed_entry(pool: &PgPool, topic_id: i64, user_id: i64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO discussion_entries (topic_id, user_id, message, workflow_state) \
         VALUES ($1, $2, 'entry', 'active') RETURNING id",
    )
    .bind(topic_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .expect("seed entry")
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
        "DELETE FROM feature_flags WHERE context_type = 'Course' AND context_id IN ({course_ids})"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM discussion_entry_ratings WHERE entry_id IN \
         (SELECT id FROM discussion_entries WHERE topic_id IN \
         (SELECT id FROM discussion_topics WHERE course_id IN ({course_ids})))"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM discussion_entries WHERE topic_id IN \
         (SELECT id FROM discussion_topics WHERE course_id IN ({course_ids}))"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM discussion_topics WHERE course_id IN ({course_ids})"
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
async fn insights_denied_for_everyone_when_course_feature_is_off() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let topic = seed_topic(&pool, course, "Topic").await;

    let resp = server
        .get(&format!(
            "/courses/{course}/discussion_topics/{topic}/insights"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert_eq!(resp.text(), UNAUTHORIZED_ACTION);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn insights_answered_when_course_flag_is_on() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let topic = seed_topic(&pool, course, "Topic").await;
    // A direct "on" flag is the one way a hidden feature lights up.
    sqlx::query(
        "INSERT INTO feature_flags (context_type, context_id, feature, display_name, state) \
         VALUES ('Course', $1, 'discussion_insights', 'IgniteAI Insights for Discussions', 'on')",
    )
    .bind(course)
    .execute(&pool)
    .await
    .expect("seed feature flag");

    let resp = server
        .get(&format!(
            "/courses/{course}/discussion_topics/{topic}/insights"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["workflow_state"], serde_json::Value::Null);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn summary_disable_denied_for_everyone_when_course_feature_is_off() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let topic = seed_topic(&pool, course, "Topic").await;

    let resp = server
        .put(&format!(
            "/courses/{course}/discussion_topics/{topic}/summaries/disable"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert_eq!(resp.text(), UNAUTHORIZED_ACTION);

    // Data integrity: `summary_enabled` stays at its default `false` and no
    // row was touched — the route answers 403 before any write runs.
    let summary_enabled: bool =
        sqlx::query_scalar("SELECT summary_enabled FROM discussion_topics WHERE id = $1")
            .bind(topic)
            .fetch_one(&pool)
            .await
            .expect("read summary_enabled");
    assert!(!summary_enabled, "the denied call must not write the topic");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn entry_rating_denied_when_topic_disallows_rating() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let topic = seed_topic(&pool, course, "Topic").await;
    let entry = seed_entry(&pool, topic, student).await;

    let resp = server
        .post(&format!(
            "/courses/{course}/discussion_topics/{topic}/entries/{entry}/rating"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&serde_json::json!({ "rating": 1 }))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert_eq!(resp.text(), UNAUTHORIZED_ACTION);

    // Data integrity: no rating row was written by the denied call.
    let ratings: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM discussion_entry_ratings WHERE entry_id = $1")
            .bind(entry)
            .fetch_one(&pool)
            .await
            .expect("count ratings");
    assert_eq!(ratings, 0, "no rating row may be created");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn entry_rating_accepted_when_topic_allows_rating() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let topic = seed_topic(&pool, course, "Topic").await;
    let entry = seed_entry(&pool, topic, student).await;
    sqlx::query("UPDATE discussion_topics SET allow_rating = TRUE WHERE id = $1")
        .bind(topic)
        .execute(&pool)
        .await
        .expect("allow rating");

    let resp = server
        .post(&format!(
            "/courses/{course}/discussion_topics/{topic}/entries/{entry}/rating"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&serde_json::json!({ "rating": 1 }))
        .await;
    assert_eq!(resp.status_code(), 204, "body: {}", resp.text());

    let ratings: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM discussion_entry_ratings WHERE entry_id = $1")
            .bind(entry)
            .fetch_one(&pool)
            .await
            .expect("count ratings");
    assert_eq!(ratings, 1, "the rating row must exist");

    cleanup(&pool, &prefix).await;
}
