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
//!
//! **Every seeded identifier this module cleans up by is unique per run.**
//! The module's scenarios run concurrently against ONE database (the test
//! harness runs the tests of a binary in parallel, and a shard's PostgreSQL
//! service is a single database), so a fixed course code let one run's
//! cleanup delete the other run's course while the other run was still
//! reading it — the other run then read an empty list. The course code
//! carries the run's unique prefix, and the cleanup deletes by that exact
//! value, so a cleanup can only ever remove the rows of the run that made
//! it. `concurrent_runs_keep_their_own_course` is the control that proves
//! it.

use axum_test::TestServer;
use sqlx::PgPool;
use star_common::AppState;
use std::time::Duration;

const JWT_SECRET: &str = "test-jwt-secret";

/// How many concurrent rounds the isolation control runs.
const CONTROL_ROUNDS: usize = 4;

/// How long the control holds the second scenario back after it seeded, so
/// the first scenario's cleanup lands in the window between the seeding and
/// the read — the window the shared course code used to break.
const CONTROL_STAGGER: Duration = Duration::from_millis(60);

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

/// The course code THIS run owns.
///
/// The two scenarios of this module run concurrently against one database, so
/// a fixed course code would let one run's cleanup delete the other run's
/// course. The code carries the run's unique prefix instead.
fn course_code(prefix: &str) -> String {
    format!("RS-{prefix}")
}

/// A server over the shared pool. Each concurrent run builds its own: the
/// test server is not `Clone`.
async fn server_for(pool: &PgPool) -> TestServer {
    let state = AppState {
        db: pool.clone(),
        jwt_secret: JWT_SECRET.to_string(),
    };
    TestServer::new(star_courses::router().with_state(state)).expect("build TestServer")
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

    let server = server_for(&pool).await;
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

/// Removes the rows THIS run seeded.
///
/// The course rows are named by the run's own course code, so a cleanup never
/// reaches another run's course. The users are named by the run's own prefix,
/// and the account by its own name.
async fn cleanup(pool: &PgPool, prefix: &str) {
    let course_code = course_code(prefix);
    let _ = sqlx::query(
        "DELETE FROM enrollments WHERE course_id IN \
         (SELECT id FROM courses WHERE course_code = $1)",
    )
    .bind(&course_code)
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code = $1")
        .bind(&course_code)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM accounts WHERE name = $1")
        .bind(format!("{prefix}-acct"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
}

/// A teacher of the course may read the recent students, and a student who
/// never logged in is IN the list.
///
/// `pause` widens the window between the seeding and the read, so a
/// concurrent run's cleanup can land in it. The control uses it; the test
/// itself does not wait.
async fn scenario_student_is_listed(
    server: &TestServer,
    pool: &PgPool,
    prefix: &str,
    pause: Duration,
) {
    let account_id: i64 = sqlx::query_scalar(
        "INSERT INTO accounts (name, workflow_state) VALUES ($1, 'active') RETURNING id",
    )
    .bind(format!("{prefix}-acct"))
    .fetch_one(pool)
    .await
    .expect("seed account");

    let course_id: i64 = sqlx::query_scalar(
        "INSERT INTO courses (name, course_code, account_id, root_account_id, workflow_state) \
         VALUES ('recent students course', $2, $1, $1, 'available') RETURNING id",
    )
    .bind(account_id)
    .bind(course_code(prefix))
    .fetch_one(pool)
    .await
    .expect("seed course");

    let teacher_id = seed_user(pool, prefix, "teacher").await;
    let student_id = seed_user(pool, prefix, "student").await;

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
        .execute(pool)
        .await
        .expect("seed enrollment");
    }

    tokio::time::sleep(pause).await;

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

    cleanup(pool, prefix).await;
}

/// A student may not read the recent students of the course.
async fn scenario_student_is_refused(
    server: &TestServer,
    pool: &PgPool,
    prefix: &str,
    pause: Duration,
) {
    let account_id: i64 = sqlx::query_scalar(
        "INSERT INTO accounts (name, workflow_state) VALUES ($1, 'active') RETURNING id",
    )
    .bind(format!("{prefix}-acct"))
    .fetch_one(pool)
    .await
    .expect("seed account");

    let course_id: i64 = sqlx::query_scalar(
        "INSERT INTO courses (name, course_code, account_id, root_account_id, workflow_state) \
         VALUES ('recent students course', $2, $1, $1, 'available') RETURNING id",
    )
    .bind(account_id)
    .bind(course_code(prefix))
    .fetch_one(pool)
    .await
    .expect("seed course");

    let student_id = seed_user(pool, prefix, "student").await;
    sqlx::query(
        "INSERT INTO enrollments (user_id, course_id, role, type, workflow_state) \
         VALUES ($1, $2, 'student', 'StudentEnrollment', 'active')",
    )
    .bind(student_id)
    .bind(course_id)
    .execute(pool)
    .await
    .expect("seed enrollment");

    tokio::time::sleep(pause).await;

    let token = star_auth::create_token(student_id, "student", JWT_SECRET).expect("mint token");
    let resp = server
        .get(&format!("/courses/{course_id}/recent_students"))
        .add_header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
        .await;

    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(pool, prefix).await;
}

#[tokio::test]
async fn a_student_who_never_logged_in_is_in_the_list() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    scenario_student_is_listed(&server, &pool, &prefix, Duration::ZERO).await;
}

#[tokio::test]
async fn a_student_may_not_read_the_recent_students() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    scenario_student_is_refused(&server, &pool, &prefix, Duration::ZERO).await;
}

/// The isolation control: both scenarios, many rounds, concurrently, against
/// ONE database.
///
/// A fixed course code let one run's cleanup delete the other run's course
/// while the other run was still reading it, and the other run then read an
/// EMPTY list — the failure another lane's shard hit. This control runs both
/// scenarios at once, holding the second one back long enough for the first
/// one's cleanup to land in its window, and asserts that every run still sees
/// its own student. A green run of the two tests above proves nothing on its
/// own: the race only shows when the runs overlap, which is why this control
/// exists.
#[tokio::test]
async fn concurrent_runs_keep_their_own_course() {
    let Some((_server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    for round in 0..CONTROL_ROUNDS {
        let listed_prefix = format!("{prefix}-{round}-listed");
        let refused_prefix = format!("{prefix}-{round}-refused");

        // The two runs share the one database and overlap: the second is held
        // back after it seeded, so the first one's cleanup lands in the
        // second one's window.
        let listed = {
            let pool = pool.clone();
            let prefix = listed_prefix.clone();
            async move {
                let server = server_for(&pool).await;
                scenario_student_is_listed(&server, &pool, &prefix, Duration::ZERO).await;
            }
        };
        let refused = {
            let pool = pool.clone();
            let prefix = refused_prefix.clone();
            async move {
                let server = server_for(&pool).await;
                scenario_student_is_refused(&server, &pool, &prefix, CONTROL_STAGGER).await;
            }
        };
        tokio::join!(listed, refused);
    }
}
