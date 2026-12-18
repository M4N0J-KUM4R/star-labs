//! The Canvas parity contract of the submission comment routes.
//!
//! Three things the recorded corpus checks and the port had wrong:
//!
//! 1. **The cache headers of a refusal.** Canvas answers a refusal with
//!    `cache-control: no-store` **and** `pragma: no-cache`
//!    (`app/controllers/application_controller.rb:1944` —
//!    `set_no_cache_headers`). The port answered `cache-control: no-cache`
//!    and sent no `pragma` at all.
//! 2. **The cookies of an unauthenticated refusal.** Canvas writes the CSRF
//!    cookie and nothing else when the request carried no credentials: the
//!    session cookies are written only when a session is established. The
//!    port handed a session to the very caller it had just refused.
//! 3. **A refusal changes nothing.** Canvas' policy check runs before the
//!    write, so a 403 leaves the row — its text, its `edited_at` and its
//!    `updated_at` — exactly as it was.
//!
//! The suite runs the real router under the real Canvas response
//! middleware, because that is where the headers and the cookies are
//! decided.
//!
//! Skipped cleanly when DATABASE_URL is not set. Run with:
//! DATABASE_URL=postgres://... cargo test -p star-submission-comments

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use star_common::AppState;

const JWT_SECRET: &str = "test-jwt-secret";

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "sc-contract-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

/// The router under test, with the Canvas response middleware in the stack.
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
            .merge(star_submission_comments::router())
            .with_state(state.clone())
            .layer(axum::middleware::from_fn_with_state(
                state,
                star_canvas_response::canvas_response,
            )),
    )
    .expect("build TestServer");
    Some((server, pool, run_prefix()))
}

async fn seed_user(pool: &PgPool, prefix: &str, name: &str, role: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO users (name, email, password_hash, role) VALUES ($1, $2, $3, $4) RETURNING id",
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
    sqlx::query_scalar("INSERT INTO courses (name, course_code) VALUES ($1, $2) RETURNING id")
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
    sqlx::query_scalar("INSERT INTO assignments (course_id, title) VALUES ($1, $2) RETURNING id")
        .bind(course_id)
        .bind(title)
        .fetch_one(pool)
        .await
        .expect("seed assignment")
}

async fn seed_submission(pool: &PgPool, assignment_id: i64, user_id: i64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO submissions (assignment_id, user_id, body) VALUES ($1, $2, 'seed') RETURNING id",
    )
    .bind(assignment_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .expect("seed submission")
}

/// A comment, the way Canvas writes one.
async fn seed_comment(
    pool: &PgPool,
    submission_id: i64,
    author_id: i64,
    author_name: &str,
    text: &str,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO submission_comments (submission_id, author_id, author_name, comment) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(submission_id)
    .bind(author_id)
    .bind(author_name)
    .bind(text)
    .fetch_one(pool)
    .await
    .expect("seed comment")
}

/// The whole stored row of a comment, so a refusal can be shown not to move
/// anything.
#[derive(Debug, PartialEq, Eq)]
struct StoredComment {
    comment: String,
    author_id: i64,
    workflow_state: String,
    edited_at: Option<chrono::DateTime<chrono::Utc>>,
    updated_at: chrono::DateTime<chrono::Utc>,
}

async fn stored_comment(pool: &PgPool, comment_id: i64) -> Option<StoredComment> {
    sqlx::query_as::<
        _,
        (
            String,
            i64,
            String,
            Option<chrono::DateTime<chrono::Utc>>,
            chrono::DateTime<chrono::Utc>,
        ),
    >(
        "SELECT comment, author_id, workflow_state, edited_at, updated_at \
         FROM submission_comments WHERE id = $1",
    )
    .bind(comment_id)
    .fetch_optional(pool)
    .await
    .expect("comment row")
    .map(
        |(comment, author_id, workflow_state, edited_at, updated_at)| StoredComment {
            comment,
            author_id,
            workflow_state,
            edited_at,
            updated_at,
        },
    )
}

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, JWT_SECRET).expect("mint token");
    format!("Bearer {token}")
}

/// Canvas' `user.id.to_s(36)` — the `anonymous_id` of a user
/// (`lib/api/v1/user.rb:235`).
fn to_base36(mut value: i64) -> String {
    if value == 0 {
        return "0".to_string();
    }
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    while value > 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

fn nested_path(course: i64, assignment: i64, user: i64) -> String {
    format!("/courses/{course}/assignments/{assignment}/submissions/{user}/comments")
}

/// Every `set-cookie` of a response.
fn set_cookies(resp: &axum_test::TestResponse) -> Vec<String> {
    resp.headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap_or_default().to_string())
        .collect()
}

fn header(resp: &axum_test::TestResponse, name: &str) -> Option<String> {
    resp.headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let pattern = format!("{prefix}%");
    for query in [
        "DELETE FROM submission_comments WHERE submission_id IN (
             SELECT s.id FROM submissions s
             JOIN assignments a ON a.id = s.assignment_id
             JOIN courses c ON c.id = a.course_id
             WHERE c.course_code LIKE $1)",
        "DELETE FROM submissions WHERE assignment_id IN (
             SELECT a.id FROM assignments a
             JOIN courses c ON c.id = a.course_id
             WHERE c.course_code LIKE $1)",
        "DELETE FROM assignments WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
        "DELETE FROM enrollments WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
        "DELETE FROM courses WHERE course_code LIKE $1",
    ] {
        let _ = sqlx::query(query).bind(&pattern).execute(pool).await;
    }
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
}

// ---------------------------------------------------------------------------
// 1. The cache headers
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_refusal_carries_no_store_and_pragma_no_cache() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Essay").await;
    let submission = seed_submission(&pool, assignment, student).await;
    let nested = nested_path(course, assignment, student);

    let comment_id =
        seed_comment(&pool, submission, student, "Student", "the student's text").await;

    // A grader may not edit feedback they did not write.
    let resp = server
        .put(&format!("{nested}/{comment_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "comment": "the teacher rewrite" }))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert_eq!(
        header(&resp, "cache-control").as_deref(),
        Some("no-store"),
        "Canvas refuses with no-store"
    );
    assert_eq!(
        header(&resp, "pragma").as_deref(),
        Some("no-cache"),
        "Canvas refuses with pragma: no-cache"
    );
    let body: Value = resp.json();
    assert_eq!(body["status"].as_str(), Some("unauthorized"));
    assert_eq!(
        body["errors"][0]["message"].as_str(),
        Some("user not authorized to perform that action")
    );

    // The successful edit carries Canvas' private, revalidating policy.
    let teacher_comment = seed_comment(&pool, submission, teacher, "Teacher", "first").await;
    let resp = server
        .put(&format!("{nested}/{teacher_comment}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "comment": "second" }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(
        header(&resp, "cache-control").as_deref(),
        Some("max-age=0, private, must-revalidate")
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 2. The cookies of a refusal
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_unauthenticated_refusal_is_handed_no_session() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Essay").await;
    let submission = seed_submission(&pool, assignment, student).await;
    let nested = nested_path(course, assignment, student);
    let comment_id =
        seed_comment(&pool, submission, teacher, "Teacher", "the teacher's text").await;

    // No Authorization header at all.
    let resp = server
        .put(&format!("{nested}/{comment_id}"))
        .json(&json!({ "comment": "anonymous rewrite" }))
        .await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["status"].as_str(), Some("unauthenticated"));
    assert_eq!(
        body["errors"][0]["message"].as_str(),
        Some("user authorization required")
    );
    assert_eq!(
        header(&resp, "cache-control").as_deref(),
        Some("no-cache"),
        "Canvas' 401 keeps Rails' default cache policy"
    );
    assert_eq!(
        header(&resp, "pragma"),
        None,
        "Canvas' 401 carries no pragma"
    );

    // The refusal writes no session: the CSRF cookie and nothing else.
    let cookies = set_cookies(&resp);
    assert_eq!(
        cookies.len(),
        1,
        "the port must not hand a session to a caller it refused: {cookies:?}"
    );
    assert!(
        cookies[0].starts_with("_csrf_token="),
        "the only cookie is the CSRF token: {cookies:?}"
    );
    assert!(
        !cookies[0].contains("log_session_id") && !cookies[0].contains("_normandy_session"),
        "no session cookies on an unauthenticated answer: {cookies:?}"
    );
    assert!(
        !cookies[0].to_lowercase().contains("httponly"),
        "a request that established no session gets the bare CSRF cookie: {cookies:?}"
    );

    // An authenticated request still gets the whole session.
    let resp = server
        .put(&format!("{nested}/{comment_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "comment": "the teacher's rewrite" }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let cookies = set_cookies(&resp);
    assert_eq!(
        cookies.len(),
        3,
        "an authenticated answer carries the session: {cookies:?}"
    );
    assert!(cookies.iter().any(|c| c.starts_with("_csrf_token=")));
    assert!(cookies.iter().any(|c| c.starts_with("log_session_id=")));
    assert!(cookies.iter().any(|c| c.starts_with("_normandy_session=")));
    assert!(
        cookies
            .iter()
            .find(|c| c.starts_with("_csrf_token="))
            .expect("the csrf cookie")
            .to_lowercase()
            .contains("httponly"),
        "an answer that established a session marks the CSRF cookie HttpOnly: {cookies:?}"
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 3. A refusal changes nothing
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_refused_edit_and_a_refused_delete_change_nothing() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Essay").await;
    let submission = seed_submission(&pool, assignment, student).await;
    let nested = nested_path(course, assignment, student);

    // The student's own published comment: neither the teacher nor the
    // student may edit it, and the student may not delete it.
    let comment_id =
        seed_comment(&pool, submission, student, "Student", "the student's text").await;
    let before = stored_comment(&pool, comment_id)
        .await
        .expect("the comment exists");

    // The grader's refused edit.
    let resp = server
        .put(&format!("{nested}/{comment_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "comment": "the teacher rewrite" }))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    let after = stored_comment(&pool, comment_id)
        .await
        .expect("the comment survives");
    assert_eq!(
        after, before,
        "a refused edit must not touch the row — not its text, not edited_at, not updated_at"
    );

    // The author's refused edit (a student holds no `manage_grades`).
    let resp = server
        .put(&format!("{nested}/{comment_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "comment": "the student rewrite" }))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    let after = stored_comment(&pool, comment_id)
        .await
        .expect("the comment survives");
    assert_eq!(after, before, "a refused edit must not touch the row");

    // The refused delete.
    let resp = server
        .delete(&format!("{nested}/{comment_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    let after = stored_comment(&pool, comment_id)
        .await
        .expect("the comment survives");
    assert_eq!(
        after, before,
        "a refused delete must not remove or touch the row"
    );

    // And the comment is still exactly what it was.
    let stored = stored_comment(&pool, comment_id)
        .await
        .expect("the comment survives");
    assert_eq!(stored.comment, "the student's text");
    assert_eq!(stored.author_id, student);
    assert_eq!(stored.workflow_state, "active");
    assert_eq!(stored.edited_at, None);

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 4. The comment JSON is Canvas' shape
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_comment_json_is_canvases_shape() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Essay").await;
    let submission = seed_submission(&pool, assignment, student).await;
    let nested = nested_path(course, assignment, student);

    let comment_id = seed_comment(&pool, submission, teacher, "Teacher", "the text").await;

    let resp = server
        .put(&format!("{nested}/{comment_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "comment": "the edited text" }))
        .await;
    assert_eq!(resp.status_code(), 200);
    // The raw body: the key order inside the author object is part of the
    // answer, and a parsed `Value` sorts it.
    let raw = resp.text();
    let body: Value = serde_json::from_str(&raw).expect("the answer is JSON");

    // Canvas' `submission_comment_json` key set
    // (lib/api/v1/submission_comment.rb:38-75).
    let mut keys: Vec<&str> = body
        .as_object()
        .expect("an object")
        .keys()
        .map(|k| k.as_str())
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "attempt",
            "author",
            "author_id",
            "author_name",
            "comment",
            "created_at",
            "edited_at",
            "id",
        ],
        "the comment JSON carries exactly Canvas' keys"
    );

    // Canvas renders the timestamps with second precision and a Z.
    let created_at = body["created_at"].as_str().expect("created_at");
    assert!(
        created_at.ends_with('Z') && !created_at.contains('.'),
        "Canvas renders a timestamp as 2026-12-03T18:53:14Z: {created_at}"
    );

    // The author object is Canvas' `user_display_json`
    // (lib/api/v1/user.rb:222-246).
    let author = &body["author"];
    assert_eq!(author["id"].as_i64(), Some(teacher));
    assert_eq!(
        author["anonymous_id"].as_str(),
        Some(to_base36(teacher).as_str()),
        "Canvas' anonymous_id is the user id in base 36"
    );
    assert_eq!(author["display_name"].as_str(), Some("Teacher"));
    assert!(author["avatar_image_url"]
        .as_str()
        .unwrap()
        .ends_with("/images/messages/avatar-50.png"));
    assert!(author["html_url"]
        .as_str()
        .unwrap()
        .ends_with(&format!("/courses/{course}/users/{teacher}")));
    assert!(author["pronouns"].is_null());

    // Canvas writes the author object in its own order, and the recorded
    // answer is compared as it was sent: a map would sort the keys.
    assert!(
        raw.contains("\"author\":{\"id\":") && raw.contains("\"anonymous_id\":"),
        "the author object keeps Canvas' key order: {raw}"
    );
    let author_start = raw.find("\"author\":{").expect("the author object");
    // `"author":{` is ten characters.
    let author = &raw[author_start + "\"author\":{".len()..];
    let author = &author[..author.find('}').expect("the author object ends") + 1];
    let keys: Vec<&str> = author
        .split(',')
        .filter_map(|pair| pair.split(':').next())
        .map(|key| key.trim_matches(|c| c == '"'))
        .collect();
    assert_eq!(
        keys,
        vec![
            "id",
            "anonymous_id",
            "display_name",
            "avatar_image_url",
            "html_url",
            "pronouns"
        ],
        "Canvas' user_display_json key order: {author}"
    );

    // The author's name is the one the comment carries.
    assert_eq!(body["author_name"].as_str(), Some("Teacher"));
    assert_eq!(body["author_id"].as_i64(), Some(teacher));
    assert_eq!(body["comment"].as_str(), Some("the edited text"));
    assert!(body["attempt"].is_null());

    cleanup(&pool, &prefix).await;
}
