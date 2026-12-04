//! Integration tests for the gradebook history routes (Canvas
//! `gradebook_history_api_controller` + `Api::V1::GradebookHistory`).
//!
//! Data source: the routes read the tables Canvas reads — the course's graded
//! `submissions`, and the `submission_versions` index with its `versions`
//! snapshots. Migration `0281` writes both, mirroring Canvas' `Submission`
//! model callbacks, so the tests drive the history through **real grade
//! changes** (create the submission, grade it, re-grade it) instead of
//! hand-writing history rows.
//!
//! Pinned behavior (probed against the disposable oracle at
//! `instructure/canvas-lms@1c9f0bb8013ed69c4f2efe11fd483025469b7e6c`):
//! - All four routes require course `manage_grades`: anonymous 401, student
//!   403, a user with no access to the course 403 (not 404), unknown course
//!   404.
//! - `days` groups the graded submissions by UTC calendar day, newest day
//!   first, one grader entry per grader with the assignments they graded.
//! - `day_details` scopes the same aggregation to one calendar day.
//! - `submissions` returns `{submission_id, versions: [...]}` groups with
//!   only score-changing versions, `previous_*` nil on the first scored
//!   version, `new_*` aliases, newest-first.
//! - `feed` is the paginated uncollated list of the course's
//!   `submission_versions`, ordered by version id descending unless the
//!   `ascending` parameter is present.
//! - All four answers carry Canvas' pagination `link` header.
//!
//! Skipped cleanly when DATABASE_URL is not set; unique per-run prefix and
//! full teardown keep repeat runs against a shared DB safe.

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
        "gbh_{}_{}",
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

    let server = TestServer::new(star_audit::router().with_state(state)).expect("build TestServer");
    Some((server, pool, run_prefix()))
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
    .bind("not-a-real-hash")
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
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, $3)")
        .bind(user_id)
        .bind(course_id)
        .bind(role)
        .execute(pool)
        .await
        .expect("seed enrollment");
}

async fn seed_assignment(pool: &PgPool, course_id: i64, title: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO assignments (course_id, title, points_possible)
        VALUES ($1, $2, 10)
        RETURNING id
        "#,
    )
    .bind(course_id)
    .bind(title)
    .fetch_one(pool)
    .await
    .expect("seed assignment")
}

/// The day every grade change in the fixtures lands on.
const GRADED_DAY: &str = "2026-03-04";

/// Create the submission the way a student hands work in: no grade yet.
///
/// The port's writer (migration 0281) gives it version 1 and one
/// `submission_versions` index row, exactly like Canvas' `Submission`
/// model callback.
async fn seed_submission(pool: &PgPool, assignment_id: i64, student_id: i64) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO submissions (assignment_id, user_id, body, submitted_at, workflow_state)
        VALUES ($1, $2, 'History body', '2026-03-04T09:00:00Z', 'submitted')
        RETURNING id
        "#,
    )
    .bind(assignment_id)
    .bind(student_id)
    .fetch_one(pool)
    .await
    .expect("seed submission")
}

/// Grade the submission. The first grade refreshes version 1 in place — the
/// pinned Canvas behaviour — and a re-grade adds version 2 and a second index
/// row.
async fn grade_submission(
    pool: &PgPool,
    submission_id: i64,
    grader_id: Option<i64>,
    score: f64,
    grade: &str,
    graded_at: &str,
) {
    sqlx::query(
        r#"
        UPDATE submissions
        SET score = $2, grade = $3, graded_at = $4::timestamptz, grader_id = $5,
            workflow_state = 'graded', updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(submission_id)
    .bind(score)
    .bind(grade)
    .bind(graded_at)
    .bind(grader_id)
    .execute(pool)
    .await
    .expect("grade submission");
}

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, JWT_SECRET).expect("mint token");
    format!("Bearer {token}")
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    // The version rows and the index rows have no foreign key to the
    // submissions, so they are removed by hand.
    let _ = sqlx::query(
        "DELETE FROM submission_versions WHERE version_id IN (SELECT id FROM versions WHERE versionable_id IN (SELECT id FROM submissions WHERE assignment_id IN (SELECT id FROM assignments WHERE title LIKE $1)))",
    )
    .bind(format!("{prefix}-%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM versions WHERE versionable_type = 'Submission' AND versionable_id IN (SELECT id FROM submissions WHERE assignment_id IN (SELECT id FROM assignments WHERE title LIKE $1))",
    )
    .bind(format!("{prefix}-%"))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM submissions WHERE assignment_id IN (SELECT id FROM assignments WHERE title LIKE $1)")
        .bind(format!("{prefix}-%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM assignments WHERE title LIKE $1")
        .bind(format!("{prefix}-%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM enrollments WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)")
        .bind(format!("{prefix}-%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}-%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
}

/// The seeded world: a course with a teacher, a student, a user with no
/// access to the course, one assignment, and one submission that was graded
/// twice.
struct World {
    course: i64,
    teacher: i64,
    student: i64,
    outsider: i64,
    assignment: i64,
    submission: i64,
}

async fn seed_world(pool: &PgPool, prefix: &str) -> World {
    let teacher = seed_user(pool, prefix, "Teacher", "teacher").await;
    let student = seed_user(pool, prefix, "Student", "student").await;
    let outsider = seed_user(pool, prefix, "Outsider", "student").await;
    let course = seed_course(pool, prefix, "CourseGBH").await;
    seed_enrollment(pool, teacher, course, "teacher").await;
    seed_enrollment(pool, student, course, "student").await;
    let assignment = seed_assignment(pool, course, &format!("{prefix}-A1")).await;
    let submission = seed_submission(pool, assignment, student).await;

    // Two REAL grade changes: the first refreshes version 1 in place, the
    // second adds version 2 and a second index row.
    grade_submission(
        pool,
        submission,
        Some(teacher),
        6.0,
        "6",
        "2026-03-04T10:00:00Z",
    )
    .await;
    grade_submission(
        pool,
        submission,
        Some(teacher),
        9.0,
        "9",
        "2026-03-04T11:00:00Z",
    )
    .await;

    World {
        course,
        teacher,
        student,
        outsider,
        assignment,
        submission,
    }
}

/// The `link` header's relations and their absolute URLs.
///
/// The URL is kept whole: Canvas builds the header from an absolute `_url`
/// helper
/// (`canvas-src/app/controllers/gradebook_history_api_controller.rb:305`),
/// so the scheme, the host, the path and the query are all compared.
fn link_targets(link: &str) -> Vec<(String, String)> {
    link.split(',')
        .map(|part| {
            let part = part.trim();
            let url = part
                .trim_start_matches('<')
                .split('>')
                .next()
                .expect("url")
                .to_string();
            let rel = part
                .split("rel=\"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .unwrap_or_default()
                .to_string();
            (rel, url)
        })
        .collect()
}

/// The host the test server answers on. Canvas builds the `link` header from
/// an absolute `_url` helper
/// (`canvas-src/app/controllers/gradebook_history_api_controller.rb:305`), so
/// the whole URL is compared — scheme, host, path and query.
const TEST_HOST: &str = "localhost";

/// The keys of the first JSON object in `text`, in the order they appear.
///
/// The replay compares the body as text (`rust-anything`'s `text_matches`),
/// so the key order is part of the answer and a `serde_json` parse would not
/// see it: `serde_json`'s map sorts its keys.
fn first_object_keys(text: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let start = text.find('{').expect("an object");
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    let mut key_start: Option<usize> = None;
    for (index, ch) in text[start..].char_indices() {
        let index = index + start;
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
                // A key is a string that is followed by a colon.
                if text[index + 1..].trim_start().starts_with(':') {
                    let key_begin = key_start.take().expect("a key's start");
                    keys.push(text[key_begin..index].to_string());
                }
            }
            continue;
        }
        match ch {
            '"' => {
                in_string = true;
                key_start = Some(index + 1);
            }
            '{' | '[' => depth += 1,
            '}' | ']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    keys
}

/// The `link` header of a response, if any.
fn link_header(headers: &axum::http::HeaderMap) -> String {
    headers
        .get("link")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

#[tokio::test]
async fn feed_reads_the_submission_versions_index() {
    let Some((server, pool, prefix)) = setup().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    let w = seed_world(&pool, &prefix).await;

    let resp = server
        .get(&format!("/courses/{}/gradebook_history/feed", w.course))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(w.teacher, "teacher"),
        )
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = serde_json::from_str(&resp.text()).expect("json");
    let feed = body.as_array().expect("array");

    // Two real grade changes -> two indexed versions, newest first
    // (Canvas orders the feed by `version_id` descending).
    assert_eq!(feed.len(), 2, "feed: {}", resp.text());
    assert_eq!(feed[0]["score"], serde_json::json!(9.0));
    assert_eq!(feed[0]["grade"], serde_json::json!("9"));
    assert_eq!(feed[1]["score"], serde_json::json!(6.0));
    assert_eq!(feed[1]["grade"], serde_json::json!("6"));

    // The version's own state, not the submission's current one.
    assert_eq!(feed[0]["id"], serde_json::json!(w.submission));
    assert_eq!(feed[0]["assignment_id"], serde_json::json!(w.assignment));
    assert_eq!(feed[0]["grader_id"], serde_json::json!(w.teacher));
    assert_eq!(feed[0]["grader"], serde_json::json!("Teacher"));
    assert_eq!(feed[0]["user_name"], serde_json::json!("Student"));
    assert_eq!(
        feed[0]["assignment_name"],
        serde_json::json!(format!("{prefix}-A1"))
    );
    assert_eq!(feed[0]["workflow_state"], serde_json::json!("graded"));
    assert_eq!(feed[0]["entered_score"], serde_json::json!(9.0));
    assert_eq!(feed[0]["entered_grade"], serde_json::json!("9"));

    // `current_*` comes from the submission as it is now, so the older
    // version reports the newer grade.
    assert_eq!(feed[1]["current_grade"], serde_json::json!("9"));
    assert_eq!(feed[1]["current_grader"], serde_json::json!("Teacher"));
    assert_eq!(feed[0]["current_grade"], serde_json::json!("9"));

    // The feed carries no `new_*`/`previous_*` keys (Canvas: "This
    // SubmissionVersion object will not include the new_grade or
    // previous_grade keys").
    assert!(feed[0].get("new_grade").is_none());
    assert!(feed[0].get("previous_grade").is_none());

    // The `link` header names the feed's own URL, with `course_id` and
    // `format` the way Canvas' URL helper builds it.
    let link = link_header(resp.headers());
    let targets = link_targets(&link);
    let feed_url = format!(
        "http://{TEST_HOST}/api/v1/courses/{}/gradebook_history/feed?course_id={}&format=json&page=1&per_page=10",
        w.course, w.course
    );
    assert_eq!(
        targets,
        vec![
            ("current".to_string(), feed_url.clone()),
            ("first".to_string(), feed_url.clone()),
            ("last".to_string(), feed_url),
        ],
        "link: {link}"
    );

    cleanup(&pool, &prefix).await;
}

/// The body is compared as text, so the key order and the escaping are part
/// of the answer.
///
/// Canvas renders the version's keys in the order `submission_attempt_json`
/// gives them and then merges six keys on top of them
/// (`canvas-src/lib/api/v1/gradebook_history.rb:52-65`), and it escapes the
/// HTML entities in its JSON answers (`config/application.rb:182`,
/// `activesupport/lib/active_support/json/encoding.rb:64-68`).
#[tokio::test]
async fn feed_body_is_written_the_way_canvas_writes_it() {
    let Some((server, pool, prefix)) = setup().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    let w = seed_world(&pool, &prefix).await;

    let resp = server
        .get(&format!("/courses/{}/gradebook_history/feed", w.course))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(w.teacher, "teacher"),
        )
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let text = resp.text();

    assert_eq!(
        first_object_keys(&text),
        vec![
            "id",
            "user_id",
            "url",
            "score",
            "grade",
            "excused",
            "attempt",
            "submission_type",
            "submitted_at",
            "body",
            "assignment_id",
            "graded_at",
            "grade_matches_current_submission",
            "grader_id",
            "workflow_state",
            "late_policy_status",
            "points_deducted",
            "grading_period_id",
            "cached_due_date",
            "extra_attempts",
            "posted_at",
            "redo_request",
            "sticker",
            "custom_grade_status_id",
            "late",
            "missing",
            "seconds_late",
            "entered_grade",
            "entered_score",
            "preview_url",
            "grader",
            "assignment_name",
            "user_name",
            "current_grade",
            "current_graded_at",
            "current_grader",
        ],
        "body: {text}"
    );

    // Canvas escapes the `&` of the preview URL; `serde_json` does not.
    assert!(text.contains("?preview=1\\u0026version="), "body: {text}");
    assert!(!text.contains("?preview=1&version="), "body: {text}");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn feed_ascending_orders_oldest_first() {
    let Some((server, pool, prefix)) = setup().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    let w = seed_world(&pool, &prefix).await;

    let resp = server
        .get(&format!(
            "/courses/{}/gradebook_history/feed?ascending=1",
            w.course
        ))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(w.teacher, "teacher"),
        )
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = serde_json::from_str(&resp.text()).expect("json");
    let feed = body.as_array().expect("array");
    assert_eq!(feed.len(), 2);
    assert_eq!(feed[0]["score"], serde_json::json!(6.0));
    assert_eq!(feed[1]["score"], serde_json::json!(9.0));

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn feed_paginates_over_the_index() {
    let Some((server, pool, prefix)) = setup().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "CoursePages").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;

    // Eleven graded submissions -> eleven index rows -> two pages.
    for index in 0..11 {
        let assignment = seed_assignment(&pool, course, &format!("{prefix}-P{index}")).await;
        let submission = seed_submission(&pool, assignment, student).await;
        grade_submission(
            &pool,
            submission,
            Some(teacher),
            5.0,
            "5",
            "2026-03-04T10:00:00Z",
        )
        .await;
    }

    let resp = server
        .get(&format!("/courses/{course}/gradebook_history/feed"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = serde_json::from_str(&resp.text()).expect("json");
    // Canvas pages the index, not the joined rows.
    assert_eq!(body.as_array().expect("array").len(), 10);

    let link = link_header(resp.headers());
    let targets = link_targets(&link);
    let rels: Vec<&str> = targets.iter().map(|(rel, _)| rel.as_str()).collect();
    assert_eq!(
        rels,
        vec!["current", "next", "first", "last"],
        "link: {link}"
    );
    // The whole URL, the way Canvas' URL helper builds it: the route's own
    // path, then `course_id` and `format`, then the page
    // (`canvas-src/app/controllers/gradebook_history_api_controller.rb:305-307`).
    let page_one = format!(
        "http://{TEST_HOST}/api/v1/courses/{course}/gradebook_history/feed?course_id={course}&format=json&page=1&per_page=10"
    );
    let page_two = format!(
        "http://{TEST_HOST}/api/v1/courses/{course}/gradebook_history/feed?course_id={course}&format=json&page=2&per_page=10"
    );
    assert_eq!(
        targets,
        vec![
            ("current".to_string(), page_one.clone()),
            ("next".to_string(), page_two.clone()),
            ("first".to_string(), page_one),
            ("last".to_string(), page_two),
        ],
        "link: {link}"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn days_groups_by_day_graders_and_assignments() {
    let Some((server, pool, prefix)) = setup().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    let w = seed_world(&pool, &prefix).await;

    let resp = server
        .get(&format!("/courses/{}/gradebook_history/days", w.course))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(w.teacher, "teacher"),
        )
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = serde_json::from_str(&resp.text()).expect("json");
    let days = body.as_array().expect("array");

    assert_eq!(days.len(), 1, "one graded day: {}", resp.text());
    assert_eq!(days[0]["date"], serde_json::json!(GRADED_DAY));

    let graders = days[0]["graders"].as_array().expect("graders");
    assert_eq!(graders.len(), 1);
    assert_eq!(graders[0]["id"], serde_json::json!(w.teacher));
    assert_eq!(graders[0]["name"], serde_json::json!("Teacher"));
    let assignments = graders[0]["assignments"].as_array().expect("assignments");
    assert_eq!(assignments.len(), 1);
    assert_eq!(assignments[0]["id"], serde_json::json!(w.assignment));
    // The grader's assignment entry is a lite `assignment_json`: Canvas'
    // key names, and the fields the port's `assignments` table carries.
    assert_eq!(
        assignments[0]["name"],
        serde_json::json!(format!("{prefix}-A1"))
    );
    assert_eq!(assignments[0]["course_id"], serde_json::json!(w.course));
    assert_eq!(assignments[0]["points_possible"], serde_json::json!(10.0));
    assert_eq!(
        assignments[0]["workflow_state"],
        serde_json::json!("published")
    );
    assert_eq!(assignments[0]["published"], serde_json::json!(true));
    assert!(assignments[0].get("due_at").is_some());
    assert!(assignments[0].get("created_at").is_some());
    // Canvas' `secure_params` is a signed Canvas JWT; the port does not
    // pretend to have one.
    assert!(assignments[0].get("secure_params").is_none());

    // The pagination link, the way Canvas builds it for this route.
    let link = link_header(resp.headers());
    let targets = link_targets(&link);
    assert_eq!(
        targets
            .iter()
            .map(|(rel, _)| rel.as_str())
            .collect::<Vec<_>>(),
        vec!["current", "first", "last"],
        "link: {link}"
    );
    assert_eq!(
        targets[0].1,
        format!(
            "http://{TEST_HOST}/api/v1/courses/{}/gradebook_history/days?page=1&per_page=10",
            w.course
        ),
        "link: {link}"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn day_details_scopes_to_one_day() {
    let Some((server, pool, prefix)) = setup().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    let w = seed_world(&pool, &prefix).await;

    let resp = server
        .get(&format!(
            "/courses/{}/gradebook_history/{GRADED_DAY}",
            w.course
        ))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(w.teacher, "teacher"),
        )
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = serde_json::from_str(&resp.text()).expect("json");
    let graders = body.as_array().expect("array");
    assert_eq!(graders.len(), 1);
    assert_eq!(graders[0]["id"], serde_json::json!(w.teacher));
    assert_eq!(
        graders[0]["assignments"][0]["id"],
        serde_json::json!(w.assignment)
    );

    // A day with no grading is empty, and it still carries the link.
    let resp = server
        .get(&format!(
            "/courses/{}/gradebook_history/2026-03-05",
            w.course
        ))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(w.teacher, "teacher"),
        )
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = serde_json::from_str(&resp.text()).expect("json");
    assert!(body.as_array().expect("array").is_empty());
    assert!(link_header(resp.headers()).contains("rel=\"last\""));

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn submissions_collates_score_changing_versions() {
    let Some((server, pool, prefix)) = setup().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    let w = seed_world(&pool, &prefix).await;

    let resp = server
        .get(&format!(
            "/courses/{}/gradebook_history/{GRADED_DAY}/graders/{}/assignments/{}/submissions",
            w.course, w.teacher, w.assignment
        ))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(w.teacher, "teacher"),
        )
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = serde_json::from_str(&resp.text()).expect("json");
    let groups = body.as_array().expect("array");
    assert_eq!(groups.len(), 1, "body: {}", resp.text());
    assert_eq!(groups[0]["submission_id"], serde_json::json!(w.submission));

    let versions = groups[0]["versions"].as_array().expect("versions");
    assert_eq!(versions.len(), 2, "versions: {}", resp.text());

    // Newest first.
    assert_eq!(versions[0]["score"], serde_json::json!(9.0));
    assert_eq!(versions[1]["score"], serde_json::json!(6.0));

    // The older version is the first scored one: its `previous_*` is nil.
    assert_eq!(versions[1]["previous_grade"], serde_json::json!(null));
    assert_eq!(versions[1]["previous_graded_at"], serde_json::json!(null));
    assert_eq!(versions[1]["previous_grader"], serde_json::json!(null));

    // The newer version points back at the older one.
    assert_eq!(versions[0]["previous_grade"], serde_json::json!("6"));
    assert_eq!(versions[0]["previous_grader"], serde_json::json!("Teacher"));

    // The `new_*` aliases.
    assert_eq!(versions[0]["new_grade"], serde_json::json!("9"));
    assert_eq!(versions[0]["new_grader"], serde_json::json!("Teacher"));
    assert_eq!(versions[0]["new_score"], serde_json::json!(9.0));
    assert!(versions[0]["new_graded_at"].is_string());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn submissions_route_grader_zero_is_the_autograded_bucket() {
    let Some((server, pool, prefix)) = setup().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "CourseBucket").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, &format!("{prefix}-A1")).await;
    let submission = seed_submission(&pool, assignment, student).await;
    // A grade with no grader.
    grade_submission(&pool, submission, None, 6.0, "6", "2026-03-04T10:00:00Z").await;

    // Canvas' autograded bucket is `submissions.grader_id <= 0`
    // (`canvas-src/lib/api/v1/gradebook_history.rb:155`), and `NULL <= 0` is
    // not true: a submission with no grader is not in it.
    let resp = server
        .get(&format!(
            "/courses/{course}/gradebook_history/{GRADED_DAY}/graders/0/assignments/{assignment}/submissions"
        ))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(teacher, "teacher"),
        )
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = serde_json::from_str(&resp.text()).expect("json");
    assert!(
        body.as_array().expect("array").is_empty(),
        "body: {}",
        resp.text()
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn visibility_matrix_is_teacher_student_outsider_anonymous() {
    let Some((server, pool, prefix)) = setup().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    let w = seed_world(&pool, &prefix).await;

    for route in [
        format!("/courses/{}/gradebook_history/days", w.course),
        format!("/courses/{}/gradebook_history/feed", w.course),
        format!("/courses/{}/gradebook_history/{GRADED_DAY}", w.course),
        format!(
            "/courses/{}/gradebook_history/{GRADED_DAY}/graders/{}/assignments/{}/submissions",
            w.course, w.teacher, w.assignment
        ),
    ] {
        // The teacher sees the history.
        let resp = server
            .get(&route)
            .add_header(
                axum::http::header::AUTHORIZATION,
                auth(w.teacher, "teacher"),
            )
            .await;
        assert_eq!(resp.status_code(), 200, "{route}: {}", resp.text());

        // A student of the course does not.
        let resp = server
            .get(&route)
            .add_header(
                axum::http::header::AUTHORIZATION,
                auth(w.student, "student"),
            )
            .await;
        assert_eq!(resp.status_code(), 403, "{route}: {}", resp.text());
        let body: Value = serde_json::from_str(&resp.text()).expect("json");
        assert_eq!(body["status"], serde_json::json!("unauthorized"));
        assert_eq!(
            body["errors"][0]["message"],
            serde_json::json!("user not authorized to perform that action")
        );

        // Neither does a user with no access to the course — Canvas refuses
        // with 403, not 404: `require_context` finds the course and
        // `require_manage_grades` refuses.
        let resp = server
            .get(&route)
            .add_header(
                axum::http::header::AUTHORIZATION,
                auth(w.outsider, "student"),
            )
            .await;
        assert_eq!(resp.status_code(), 403, "{route}: {}", resp.text());

        // And an anonymous caller gets 401.
        let resp = server.get(&route).await;
        assert_eq!(resp.status_code(), 401, "{route}: {}", resp.text());
        let body: Value = serde_json::from_str(&resp.text()).expect("json");
        assert_eq!(body["status"], serde_json::json!("unauthenticated"));
        assert_eq!(
            body["errors"][0]["message"],
            serde_json::json!("user authorization required")
        );
    }

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn unknown_course_is_not_found() {
    let Some((server, pool, prefix)) = setup().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;

    let resp = server
        .get("/courses/999999/gradebook_history/days")
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn submissions_route_unknown_assignment_is_not_found() {
    let Some((server, pool, prefix)) = setup().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    let w = seed_world(&pool, &prefix).await;

    let resp = server
        .get(&format!(
            "/courses/{}/gradebook_history/{GRADED_DAY}/graders/{}/assignments/999999/submissions",
            w.course, w.teacher
        ))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(w.teacher, "teacher"),
        )
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}
