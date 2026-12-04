//! Integration tests for submission comment attachments and comment editing.
//!
//! Exercises the real router against a real Postgres:
//! - POST   /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/comments/files
//! - PUT    .../comments/{commentId}
//! - DELETE .../comments/{commentId}
//!
//! The contract is Canvas' own:
//!
//! - the upload reads `params[:filename]`
//!   (`lib/api/v1/attachment.rb:244-248`), so a request without one is not
//!   an upload at all — Canvas' preflight raises
//!   (`app/models/attachment.rb:694`) and the generic handler answers the
//!   500 this suite expects;
//! - only the author may edit a comment, and only when the author may
//!   modify grader comments (`app/models/submission_comment.rb:217-221`);
//! - a grader may delete anyone's feedback, and the delete **removes** the
//!   row (`app/controllers/submission_comments_api_controller.rb:64-81`).
//!
//! Skipped cleanly when DATABASE_URL is not set. Run with:
//! DATABASE_URL=postgres://... cargo test -p star-submission-comments

use axum_test::multipart::{MultipartForm, Part};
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
        "scf-tests-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

async fn setup() -> Option<(TestServer, PgPool, String)> {
    let db_url = std::env::var("DATABASE_URL").ok()?;

    std::env::set_var(
        "STAR_STORAGE_DIR",
        std::env::temp_dir().join(format!("star-sc-comment-files-{}", std::process::id())),
    );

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
            .with_state(state),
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

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, JWT_SECRET).expect("mint token");
    format!("Bearer {token}")
}

fn nested_path(course: i64, assignment: i64, user: i64) -> String {
    format!("/courses/{course}/assignments/{assignment}/submissions/{user}/comments")
}

fn files_path(course: i64, assignment: i64, user: i64) -> String {
    format!("{}/files", nested_path(course, assignment, user))
}

/// Seed a comment the way Canvas writes the thread: through the submission
/// update (`PUT /courses/:course_id/assignments/:assignment_id/submissions/:user_id`,
/// canvas-src/config/routes.rb:1578). There is no comments collection route.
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

/// A draft comment — the only comment whose author may delete it
/// (`app/models/submission_comment.rb:217-218`).
async fn seed_draft_comment(
    pool: &PgPool,
    submission_id: i64,
    author_id: i64,
    author_name: &str,
    text: &str,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO submission_comments (submission_id, author_id, author_name, comment, draft) \
         VALUES ($1, $2, $3, $4, true) RETURNING id",
    )
    .bind(submission_id)
    .bind(author_id)
    .bind(author_name)
    .bind(text)
    .fetch_one(pool)
    .await
    .expect("seed draft comment")
}

/// `(workflow_state, comment, edited_at is set)` of a stored comment — read
/// from its source table.
async fn comment_state(pool: &PgPool, comment_id: i64) -> Option<(String, String, bool)> {
    sqlx::query_as(
        "SELECT workflow_state, comment, edited_at IS NOT NULL FROM submission_comments WHERE id = $1",
    )
    .bind(comment_id)
    .fetch_optional(pool)
    .await
    .expect("comment row")
}

/// The whole stored row of a comment, for the "a refusal changes nothing"
/// proof.
async fn comment_row(pool: &PgPool, comment_id: i64) -> Option<(String, String, bool)> {
    sqlx::query_as(
        "SELECT comment, author_name::TEXT, edited_at IS NOT NULL FROM submission_comments WHERE id = $1",
    )
    .bind(comment_id)
    .fetch_optional(pool)
    .await
    .expect("comment row")
}

/// The `updated_at` of a comment, so a refusal can be shown not to move it.
async fn comment_updated_at(
    pool: &PgPool,
    comment_id: i64,
) -> Option<chrono::DateTime<chrono::Utc>> {
    sqlx::query_scalar("SELECT updated_at FROM submission_comments WHERE id = $1")
        .bind(comment_id)
        .fetch_optional(pool)
        .await
        .expect("comment row")
}

/// Attachment ids linked to a comment, oldest first.
async fn attached_ids(pool: &PgPool, comment_id: i64) -> Vec<i64> {
    let rows: Vec<(i64,)> = sqlx::query_as(
        "SELECT id FROM submission_comment_attachments WHERE comment_id = $1 ORDER BY id",
    )
    .bind(comment_id)
    .fetch_all(pool)
    .await
    .expect("attachment rows");
    rows.into_iter().map(|(id,)| id).collect()
}

/// The stored bytes of an attachment, read back out of the object store.
async fn stored_bytes(pool: &PgPool, attachment_id: i64) -> Option<Vec<u8>> {
    let key: Option<(String,)> =
        sqlx::query_as("SELECT storage_key FROM submission_comment_attachments WHERE id = $1")
            .bind(attachment_id)
            .fetch_optional(pool)
            .await
            .expect("attachment row");
    let key = key?.0;
    let store = star_storage::global_store().ok()?;
    store.get(&key).await.ok()
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let pattern = format!("{prefix}%");
    let _ = sqlx::query(
        "DELETE FROM submission_comment_attachments WHERE submission_id IN (
             SELECT s.id FROM submissions s
             JOIN assignments a ON a.id = s.assignment_id
             JOIN courses c ON c.id = a.course_id
             WHERE c.course_code LIKE $1)",
    )
    .bind(&pattern)
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM submission_comments WHERE submission_id IN (
             SELECT s.id FROM submissions s
             JOIN assignments a ON a.id = s.assignment_id
             JOIN courses c ON c.id = a.course_id
             WHERE c.course_code LIKE $1)",
    )
    .bind(&pattern)
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM submissions WHERE assignment_id IN (
             SELECT a.id FROM assignments a
             JOIN courses c ON c.id = a.course_id
             WHERE c.course_code LIKE $1)",
    )
    .bind(&pattern)
    .execute(pool)
    .await;
    for query in [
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
// The upload
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_multipart_upload_stores_the_real_bytes_and_their_checksum() {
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
    seed_submission(&pool, assignment, student).await;

    // The bytes Canvas would receive. `this is a test doc` — the same bytes
    // the upstream PR's own spec uploaded
    // (instructure/canvas-lms#1571, "should upload (local files)").
    let bytes = b"this is a test doc".to_vec();
    let md5 = star_storage::md5_hex(&bytes);

    let form = MultipartForm::new()
        // Canvas reads `params[:filename]`; the file part's own name is not
        // what Canvas looks at.
        .add_text("filename", "sample.txt")
        .add_part(
            "file",
            Part::bytes(bytes.clone())
                .file_name("sample.txt")
                .mime_type("text/plain"),
        );

    let resp = server
        .post(&files_path(course, assignment, student))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .multipart(form)
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let created: Value = resp.json();
    assert_eq!(created["filename"].as_str(), Some("sample.txt"));
    assert_eq!(
        created["display_name"].as_str(),
        Some("sample.txt"),
        "display_name defaults to filename"
    );
    assert_eq!(created["content_type"].as_str(), Some("text/plain"));
    assert_eq!(
        created["size"].as_i64(),
        Some(bytes.len() as i64),
        "the size is the size of the bytes that were sent"
    );
    assert_eq!(
        created["md5"].as_str(),
        Some(md5.as_str()),
        "the attachment carries the MD5 of the bytes, like Canvas' attachment"
    );
    assert_eq!(created["file_state"].as_str(), Some("available"));
    assert!(created["comment_id"].is_null(), "upload starts unattached");
    let attachment_id = created["id"].as_i64().expect("attachment id");

    // The bytes are really there, and they are the bytes that were sent.
    let stored = stored_bytes(&pool, attachment_id)
        .await
        .expect("the bytes are stored");
    assert_eq!(stored, bytes, "the stored bytes are the uploaded bytes");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn an_upload_without_a_filename_is_canvases_own_500() {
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
    seed_submission(&pool, assignment, student).await;

    // A body with no `filename` parameter at all — the recorded corpus case
    // `submission-comments-api-post-courses-assignments-submissions-comments-files`
    // sends exactly this. Canvas' preflight builds an attachment with no file
    // name and raises on it (`app/models/attachment.rb:694`), and the generic
    // handler answers:
    //   {"errors":[{"message":"An error occurred.","error_code":"internal_server_error"}],
    //    "error_report_id":…}
    let resp = server
        .post(&files_path(course, assignment, student))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 500, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(
        body["errors"][0]["message"].as_str(),
        Some("An error occurred.")
    );
    assert_eq!(
        body["errors"][0]["error_code"].as_str(),
        Some("internal_server_error")
    );
    assert!(
        body["error_report_id"].is_string(),
        "Canvas names the error report it wrote: {}",
        body
    );

    // Nothing was written: the refusal happens before the attachment row.
    let rows: (i64,) = sqlx::query_as(
        "SELECT COUNT(*)::BIGINT FROM submission_comment_attachments WHERE submission_id IN (
             SELECT s.id FROM submissions s
             JOIN assignments a ON a.id = s.assignment_id
             WHERE a.course_id = $1)",
    )
    .bind(course)
    .fetch_one(&pool)
    .await
    .expect("attachment count");
    assert_eq!(rows.0, 0, "a refused upload writes no row");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn a_multipart_upload_with_only_a_file_part_is_canvases_own_500() {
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
    seed_submission(&pool, assignment, student).await;

    // The file part alone is not enough: Canvas reads `params[:filename]`,
    // not the name of the uploaded part
    // (`lib/api/v1/attachment.rb:244-248`). Measured against the pinned
    // Canvas: this request answers 500 there too.
    let form = MultipartForm::new().add_part(
        "file",
        Part::bytes(b"this is a test doc".to_vec())
            .file_name("sample.txt")
            .mime_type("text/plain"),
    );

    let resp = server
        .post(&files_path(course, assignment, student))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .multipart(form)
        .await;
    assert_eq!(resp.status_code(), 500, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(
        body["errors"][0]["error_code"].as_str(),
        Some("internal_server_error")
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_upload_is_scoped_to_the_courses_own_callers() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let outsider = seed_user(&pool, &prefix, "Outsider", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    let other_course = seed_course(&pool, &prefix, "OtherCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Essay").await;
    let submission = seed_submission(&pool, assignment, student).await;

    // Metadata only: no binary, no URL.
    let resp = server
        .post(&files_path(course, assignment, student))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({
            "filename": "draft.pdf",
            "content_type": "application/pdf",
            "size": 1234
        }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let created: Value = resp.json();
    assert_eq!(created["submission_id"].as_i64(), Some(submission));
    assert_eq!(created["filename"].as_str(), Some("draft.pdf"));
    assert_eq!(created["content_type"].as_str(), Some("application/pdf"));
    assert_eq!(created["size"].as_i64(), Some(1234));
    assert_eq!(
        created["file_state"].as_str(),
        Some("errored"),
        "an upload without bytes has no file data"
    );

    // The submission's own student may upload too; size is clamped >= 0 and
    // display_name is honored when provided.
    let resp = server
        .post(&files_path(course, assignment, student))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "filename": "x.png", "display_name": "Image.png", "size": -5 }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let created: Value = resp.json();
    assert_eq!(created["display_name"].as_str(), Some("Image.png"));
    assert_eq!(created["size"].as_i64(), Some(0));
    assert_eq!(
        created["content_type"].as_str(),
        Some("application/octet-stream"),
        "content_type defaults to application/octet-stream"
    );

    // Outsiders and wrong course/assignment/user contexts are rejected.
    let resp = server
        .post(&files_path(course, assignment, student))
        .add_header(axum::http::header::AUTHORIZATION, auth(outsider, "student"))
        .json(&json!({ "filename": "nope.txt" }))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    let wrong_course = files_path(other_course, assignment, student);
    let resp = server
        .post(&wrong_course)
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "filename": "nope.txt" }))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The edit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn only_the_author_who_may_modify_grader_comments_may_edit() {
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

    // The teacher's own feedback: the teacher may edit it, because the
    // teacher holds `manage_grades` on the course.
    let teacher_comment = seed_comment(&pool, submission, teacher, "Teacher", "first draft").await;
    let resp = server
        .put(&format!("{nested}/{teacher_comment}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "comment": "final draft" }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let updated: Value = resp.json();
    assert_eq!(updated["comment"].as_str(), Some("final draft"));
    assert!(updated["edited_at"].is_string(), "edited_at must be set");

    // Same text again keeps the original edited_at.
    let edited_at = updated["edited_at"].as_str().unwrap().to_string();
    let resp = server
        .put(&format!("{nested}/{teacher_comment}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "comment": "final draft" }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(
        resp.json::<Value>()["edited_at"].as_str(),
        Some(edited_at.as_str()),
        "unchanged text must not restamp edited_at"
    );

    // A grader may NOT edit feedback they did not write.
    let student_comment = seed_comment(&pool, submission, student, "Student", "student text").await;
    let resp = server
        .put(&format!("{nested}/{student_comment}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "comment": "teacher rewrite" }))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // The author of a published comment may NOT edit it either: the author
    // must also be allowed to modify grader comments, and a student is not
    // (`app/models/submission_comment.rb:220-221`).
    let resp = server
        .put(&format!("{nested}/{student_comment}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "comment": "student rewrite" }))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // The author of a DRAFT may edit it (`app/models/submission_comment.rb:217-218`).
    let draft = seed_draft_comment(&pool, submission, student, "Student", "draft text").await;
    let resp = server
        .put(&format!("{nested}/{draft}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "comment": "draft edited" }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(
        resp.json::<Value>()["comment"].as_str(),
        Some("draft edited")
    );

    // Empty comments are rejected.
    let resp = server
        .put(&format!("{nested}/{teacher_comment}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "comment": "  " }))
        .await;
    assert_eq!(resp.status_code(), 422, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The delete
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_grader_may_delete_any_feedback_and_the_row_is_removed() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let classmate = seed_user(&pool, &prefix, "Classmate", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    seed_enrollment(&pool, classmate, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Essay").await;
    let submission = seed_submission(&pool, assignment, student).await;
    let nested = nested_path(course, assignment, student);

    let comment_id = seed_comment(&pool, submission, teacher, "Teacher", "to be deleted").await;
    assert_eq!(comment_state(&pool, comment_id).await.unwrap().0, "active");

    // A classmate may not delete it.
    let resp = server
        .delete(&format!("{nested}/{comment_id}"))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(classmate, "student"),
        )
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert!(
        comment_state(&pool, comment_id).await.is_some(),
        "a refused delete leaves the row"
    );

    // The grader may — Canvas answers 200 with the moderated comment
    // (`app/controllers/submission_comments_api_controller.rb:67-79`).
    let resp = server
        .delete(&format!("{nested}/{comment_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["id"].as_i64(), Some(comment_id));
    assert_eq!(body["author_id"].as_i64(), Some(teacher));
    assert_eq!(body["author_name"].as_str(), Some("Teacher"));
    assert_eq!(body["comment"].as_str(), Some("to be deleted"));
    assert_eq!(body["draft"].as_bool(), Some(false));
    assert_eq!(body["publishable"].as_bool(), Some(false));
    assert!(body["attempt"].is_null());
    assert!(body["created_at"].is_string());

    // Canvas removes the row: `destroy!` is a real delete
    // (`app/models/submission_comment.rb` has no soft-delete).
    assert!(
        comment_state(&pool, comment_id).await.is_none(),
        "the delete removes the row"
    );

    // A second delete is a 404, the way Canvas answers it.
    let resp = server
        .delete(&format!("{nested}/{comment_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_author_of_a_draft_may_delete_it_and_a_student_may_not() {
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

    // The student's own published comment: the student may not delete it
    // (`app/models/submission_comment.rb:217-224` — the author may delete a
    // DRAFT, and a student holds no `manage_grades`).
    let published = seed_comment(&pool, submission, student, "Student", "published").await;
    let resp = server
        .delete(&format!("{nested}/{published}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert!(
        comment_state(&pool, published).await.is_some(),
        "a refused delete leaves the row"
    );

    // The student's own draft: the author may delete it.
    let draft = seed_draft_comment(&pool, submission, student, "Student", "draft").await;
    let resp = server
        .delete(&format!("{nested}/{draft}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["draft"].as_bool(), Some(true));
    assert_eq!(
        body["publishable"].as_bool(),
        Some(true),
        "a draft of the caller's own is publishable"
    );
    assert!(comment_state(&pool, draft).await.is_none());

    cleanup(&pool, &prefix).await;
}
