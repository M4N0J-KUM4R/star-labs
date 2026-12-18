//! File-delete authorization: the recorded `files-delete-files` mismatch and
//! the Canvas policy it exposed.
//!
//! The recorded corpus case (`migration/rust/app-cases/http/files-delete-files.toml`):
//! `DELETE /api/v1/files/7` answered by Canvas with
//! `401 {"message":"Unauthorized to delete this file"}` while the port answered
//! `204` — the port granted the delete because the caller was the uploader and
//! a teacher, while Canvas denies by the attachment's own policy
//! (`app/models/attachment.rb:1501-1506`): the *context* must grant
//! `manage_files_delete`, and the recorded attachment's context was a Folder,
//! whose policy never carries that right (`app/models/folder.rb:596-635`).
//!
//! These tests pin:
//!
//! - the recorded state (uploader-teacher, folder-context file) is denied with
//!   Canvas' 401 shape, and the denial leaves the file's bytes, metadata and
//!   queued work untouched;
//! - the submission-associated branch answers Canvas' 403 message;
//! - an authorized course-context delete succeeds with Canvas' 200 + JSON
//!   shape, and removes the row and the bytes;
//! - an account admin of the file's account (no enrollment) is authorized
//!   through the shared evaluator's account-membership path;
//! - cross-account isolation: a teacher of another course in another account
//!   is denied, state untouched;
//! - uploader identity alone no longer grants: an observer who uploaded the
//!   file cannot delete it.
//!
//! Skipped cleanly when DATABASE_URL is not set. Run with:
//! DATABASE_URL=postgres://... cargo test -p star-files --test file_delete_authorization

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
        "delacl-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

/// The directory the store writes into. The store is a process-wide
/// singleton, so every test in this binary uses the same one.
fn storage_dir() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("star-files-delauth-{}", std::process::id()))
}

async fn setup() -> Option<(TestServer, PgPool, String)> {
    let db_url = std::env::var("DATABASE_URL").ok()?;

    std::env::set_var("STAR_STORAGE_DIR", storage_dir());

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
    // Canvas serves the upload step at the top level (`post "files_api"`,
    // `config/routes.rb:3085`), so the root routes travel with the API ones.
    let server = TestServer::new(
        star_files::router()
            .merge(star_files::root_routes())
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
    .bind("not-a-real-hash")
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed user")
}

async fn seed_account(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar("INSERT INTO accounts (name) VALUES ($1) RETURNING id")
        .bind(format!("{prefix}-{name}"))
        .fetch_one(pool)
        .await
        .expect("seed account")
}

async fn seed_course_in_account(pool: &PgPool, prefix: &str, name: &str, account_id: i64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO courses (name, course_code, account_id) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(name)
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

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, JWT_SECRET).expect("mint token");
    format!("Bearer {token}")
}

/// Upload a file into `course` as `uploader`, returning the files id.
///
/// Canvas' upload is three steps: the preflight answers where the bytes go,
/// the client sends them there, and the success route finalises the upload
/// (`lib/api/v1/attachment.rb:301-470`,
/// `app/controllers/files_controller.rb:1051-1079`, `:1228-1246`).
async fn upload_file(
    server: &TestServer,
    uploader: i64,
    uploader_role: &str,
    course: i64,
    filename: &str,
    contents: &[u8],
) -> i64 {
    // 1. The preflight.
    let resp = server
        .post(&format!("/courses/{course}/files"))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(uploader, uploader_role),
        )
        .content_type("application/x-www-form-urlencoded")
        .bytes(axum::body::Bytes::from(format!(
            "filename={filename}&content_type=text/plain&size={}",
            contents.len()
        )))
        .await;
    assert_eq!(resp.status_code(), 200, "preflight failed: {}", resp.text());
    let preflight = resp.json::<Value>();

    // 2. The bytes, with the signed policy.
    let boundary = "starboundary";
    let mut body: Vec<u8> = Vec::new();
    if let Some(params) = preflight["upload_params"].as_object() {
        for (key, value) in params {
            body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            body.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{key}\"\r\n\r\n").as_bytes(),
            );
            body.extend_from_slice(value.as_str().unwrap_or_default().as_bytes());
            body.extend_from_slice(b"\r\n");
        }
    }
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"{}\"; filename=\"{filename}\"\r\n",
            preflight["file_param"]
                .as_str()
                .unwrap_or("attachment[uploaded_data]")
        )
        .as_bytes(),
    );
    body.extend_from_slice(b"Content-Type: text/plain\r\n\r\n");
    body.extend_from_slice(contents);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let resp = server
        .post("/files_api")
        .content_type("multipart/form-data; boundary=starboundary")
        .bytes(axum::body::Bytes::from(body))
        .await;
    assert_eq!(resp.status_code(), 302, "upload failed: {}", resp.text());
    let location = resp
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("the upload answers the success url")
        .to_string();

    // 3. The success route. The redirect carries the `/api/v1` prefix the
    // app nests the router under; the test server mounts it at the root.
    let resp = server
        .post(&location.replace("/api/v1", ""))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(uploader, uploader_role),
        )
        .await;
    assert_eq!(
        resp.status_code(),
        200,
        "create_success failed: {}",
        resp.text()
    );
    resp.json::<Value>()["id"]
        .as_i64()
        .expect("the upload answers an id")
}

/// The key Canvas derives from an attachment id — where the store put the
/// bytes (`gems/attachment_fu/.../file_system_backend.rb:57`).
fn canvas_key(attachment_id: i64, filename: &str) -> String {
    let id = format!("{attachment_id:08}");
    let chunks: Vec<&str> = id
        .as_bytes()
        .chunks(4)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or("0000"))
        .collect();
    format!("{}/{filename}", chunks.join("/"))
}

/// Grant the right to add a file to the observer role of a course.
///
/// The observer role is role id 5 (`ObserverEnrollment`).
///
/// The observer role does not carry `manage_files_add` by default — the
/// registry's `true_for` names Ta, Designer, Teacher and AccountAdmin
/// (`config/initializers/permissions_registry.rb:1058-1068`) — but it *may*
/// be overridden, because `available_to` names `ObserverEnrollment`. A
/// student role could not be given the right at all: `StudentEnrollment` is
/// in neither list, so Canvas locks the value to the default
/// (`app/models/role_override.rb:344`, and the early return at `:368`).
async fn grant_manage_files_add(pool: &PgPool, course_id: i64) {
    sqlx::query(
        "INSERT INTO role_overrides (permission, enabled, locked, context_type, context_id, role_id) \
         VALUES ('manage_files_add', true, false, 'Course', $1, 5) \
         ON CONFLICT (context_type, context_id, role_id, permission) DO UPDATE \
         SET enabled = true",
    )
    .bind(course_id)
    .execute(pool)
    .await
    .expect("grant manage_files_add");
}

/// The directory the store put the bytes of an attachment in.
fn attachment_dir(attachment_id: i64) -> std::path::PathBuf {
    let id = format!("{attachment_id:08}");
    let chunks: Vec<&str> = id
        .as_bytes()
        .chunks(4)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or("0000"))
        .collect();
    let mut path = storage_dir();
    for chunk in chunks {
        path = path.join(chunk);
    }
    path
}

/// The name the bytes of an attachment are stored under.
///
/// Canvas renames an uploaded file when the bytes land
/// (`gems/attachment_fu/lib/attachment_fu.rb:363-367`), so the name in the
/// row is not the name the client asked for.
async fn stored_filename(pool: &PgPool, file_id: i64) -> String {
    sqlx::query_scalar("SELECT filename FROM files WHERE id = $1")
        .bind(file_id)
        .fetch_one(pool)
        .await
        .expect("read the stored name")
}

/// The full files row, as the "metadata unchanged" assertions read it.
async fn file_row(
    pool: &PgPool,
    file_id: i64,
) -> (String, i64, String, Option<String>, Option<String>) {
    sqlx::query_as(
        "SELECT display_name, size, workflow_state, storage_key, context_type FROM files \
         WHERE id = $1",
    )
    .bind(file_id)
    .fetch_one(pool)
    .await
    .expect("read the file row")
}

async fn jobs_count(pool: &PgPool) -> i64 {
    let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM jobs")
        .fetch_one(pool)
        .await
        .expect("count jobs");
    count
}

async fn cleanup(pool: &PgPool, prefix: &str, files: &[(i64, &str)]) {
    let _ = sqlx::query(
        "DELETE FROM attachment_associations WHERE attachment_id IN \
         (SELECT id FROM files WHERE course_id IN \
          (SELECT id FROM courses WHERE course_code LIKE $1))",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM files WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM folders WHERE context_type = 'Course' \
         AND context_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM accounts WHERE name LIKE $1")
        .bind(format!("{prefix}-%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
    for (file, _) in files {
        let _ = std::fs::remove_dir_all(attachment_dir(*file));
    }
}

/// The recorded case: the caller is the uploading teacher, the file's context
/// is a Folder — Canvas' Folder policy carries no `manage_files_delete`, so
/// even the uploading active teacher is told 401, and nothing changes.
#[tokio::test]
async fn recorded_mismatch_folder_context_denies_the_uploading_teacher() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account = seed_account(&pool, &prefix, "Account").await;
    let course = seed_course_in_account(&pool, &prefix, "Course", account).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let contents = b"parity-file bytes";
    let file = upload_file(
        &server,
        teacher,
        "teacher",
        course,
        "parity-file.txt",
        contents,
    )
    .await;

    // The recorded oracle state (`tools/parity/replay-seed.json`, file 7):
    // the attachment hangs in the course's root folder as its *context*
    // (context_type 'Folder', folder_id NULL, display name "course files").
    let root_folder: i64 = sqlx::query_scalar(
        "INSERT INTO folders (name, full_name, context_type, context_id) \
         VALUES ('course files', 'course files', 'Course', $1) RETURNING id",
    )
    .bind(course)
    .fetch_one(&pool)
    .await
    .expect("seed root folder");
    sqlx::query(
        "UPDATE files SET context_type = 'Folder', context_id = $2, folder_id = NULL, \
         folder = 'course files' WHERE id = $1",
    )
    .bind(file)
    .bind(root_folder)
    .execute(&pool)
    .await
    .expect("set the oracle's context");

    let before = file_row(&pool, file).await;
    let bytes_path = storage_dir().join(canvas_key(file, &stored_filename(&pool, file).await));
    let jobs_before = jobs_count(&pool).await;

    let resp = server
        .delete(&format!("/files/{file}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;

    // Canvas `files_controller.rb:1472`: 401 with the single-message body.
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["message"], "Unauthorized to delete this file");

    // Denial leaves the metadata untouched.
    let after = file_row(&pool, file).await;
    assert_eq!(after, before, "denial must not touch the file row");

    // Denial leaves the bytes untouched.
    let stored = std::fs::read(&bytes_path).expect("the bytes survive the denial");
    assert_eq!(stored, contents);

    // Denial queues no work.
    assert_eq!(jobs_count(&pool).await, jobs_before);

    cleanup(&pool, &prefix, &[(file, "parity-file.txt")]).await;
}

/// A file that rides a submission is 403 even for a caller who would
/// otherwise hold the delete right (`files_controller.rb:1468-1469`).
#[tokio::test]
async fn submission_associated_file_answers_403_and_survives() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account = seed_account(&pool, &prefix, "Account").await;
    let course = seed_course_in_account(&pool, &prefix, "Course", account).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let contents = b"submission file bytes";
    let file = upload_file(
        &server,
        teacher,
        "teacher",
        course,
        "submission.txt",
        contents,
    )
    .await;

    // Canvas `Attachment#associated_with_submission?`
    // (`app/models/attachment.rb:1429`): an attachment_associations row with
    // a Submission context.
    sqlx::query(
        "INSERT INTO attachment_associations (attachment_id, context_type, context_id) \
         VALUES ($1, 'Submission', 1)",
    )
    .bind(file)
    .execute(&pool)
    .await
    .expect("seed the submission association");

    let before = file_row(&pool, file).await;
    let bytes_path = storage_dir().join(canvas_key(file, &stored_filename(&pool, file).await));
    let jobs_before = jobs_count(&pool).await;

    let resp = server
        .delete(&format!("/files/{file}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;

    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(
        body["message"],
        "Cannot delete a file that has been submitted as part of an assignment"
    );

    let after = file_row(&pool, file).await;
    assert_eq!(after, before, "denial must not touch the file row");
    assert_eq!(
        std::fs::read(&bytes_path).expect("the bytes survive the denial"),
        contents
    );
    assert_eq!(jobs_count(&pool).await, jobs_before);

    cleanup(&pool, &prefix, &[(file, "submission.txt")]).await;
}

/// The authorized positive case: a teacher deletes a course-context file and
/// gets Canvas' shape — 200 with the destroyed attachment's JSON, the row and
/// the bytes gone (`files_controller.rb:1462-1466`).
#[tokio::test]
async fn authorized_teacher_deletes_the_course_file() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account = seed_account(&pool, &prefix, "Account").await;
    let course = seed_course_in_account(&pool, &prefix, "Course", account).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let contents = b"deletable bytes";
    let file = upload_file(
        &server,
        teacher,
        "teacher",
        course,
        "deletable.txt",
        contents,
    )
    .await;

    let bytes_path = storage_dir().join(canvas_key(file, &stored_filename(&pool, file).await));

    let resp = server
        .delete(&format!("/files/{file}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["id"], file);
    // Canvas renames an uploaded file when the bytes land
    // (`gems/attachment_fu/lib/attachment_fu.rb:363-367`); the display name
    // stays the name the client asked for.
    assert!(
        body["filename"]
            .as_str()
            .unwrap_or_default()
            .ends_with("__deletable.txt"),
        "{}",
        body["filename"]
    );
    assert_eq!(body["display_name"], "deletable.txt");

    let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM files WHERE id = $1")
        .bind(file)
        .fetch_one(&pool)
        .await
        .expect("count the row");
    assert_eq!(count, 0, "the row goes with the delete");
    assert!(!bytes_path.exists(), "the bytes go with the delete");

    cleanup(&pool, &prefix, &[]).await;
}

/// Canvas' Course policy grants the registry permissions through account
/// membership as well as enrollment (`app/models/course.rb:2112-2118`): an
/// account admin of the file's course's account may delete without being
/// enrolled (`account_membership_allows`).
#[tokio::test]
async fn account_admin_of_the_files_account_deletes_without_enrollment() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account = seed_account(&pool, &prefix, "Account").await;
    let course = seed_course_in_account(&pool, &prefix, "Course", account).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    sqlx::query("INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'admin')")
        .bind(account)
        .bind(admin)
        .execute(&pool)
        .await
        .expect("seed account admin");

    let file = upload_file(
        &server,
        teacher,
        "teacher",
        course,
        "admin-deletes.txt",
        b"bytes",
    )
    .await;

    let resp = server
        .delete(&format!("/files/{file}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM files WHERE id = $1")
        .bind(file)
        .fetch_one(&pool)
        .await
        .expect("count the row");
    assert_eq!(count, 0);

    cleanup(&pool, &prefix, &[]).await;
}

/// Cross-account isolation: a teacher of a different course in a different
/// account holds nothing in the file's course, so Canvas answers the plain
/// 401 — the file must survive whole.
#[tokio::test]
async fn a_teacher_of_another_account_is_denied() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account_a = seed_account(&pool, &prefix, "AccountA").await;
    let account_b = seed_account(&pool, &prefix, "AccountB").await;
    let course_a = seed_course_in_account(&pool, &prefix, "CourseA", account_a).await;
    let course_b = seed_course_in_account(&pool, &prefix, "CourseB", account_b).await;

    let outsider = seed_user(&pool, &prefix, "Outsider", "teacher").await;
    seed_enrollment(&pool, outsider, course_a, "teacher").await;
    let owner = seed_user(&pool, &prefix, "Owner", "teacher").await;
    seed_enrollment(&pool, owner, course_b, "teacher").await;

    let contents = b"other account bytes";
    let file = upload_file(
        &server,
        owner,
        "teacher",
        course_b,
        "isolated.txt",
        contents,
    )
    .await;

    let before = file_row(&pool, file).await;
    let bytes_path = storage_dir().join(canvas_key(file, &stored_filename(&pool, file).await));
    let jobs_before = jobs_count(&pool).await;

    let resp = server
        .delete(&format!("/files/{file}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(outsider, "teacher"))
        .await;

    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["message"], "Unauthorized to delete this file");

    assert_eq!(file_row(&pool, file).await, before);
    assert_eq!(
        std::fs::read(&bytes_path).expect("the bytes survive the denial"),
        contents
    );
    assert_eq!(jobs_count(&pool).await, jobs_before);

    cleanup(&pool, &prefix, &[(file, "isolated.txt")]).await;
}

/// Uploader identity is not authorization: before the fix the port answered
/// 204 for the uploader regardless of the policy; Canvas never grants
/// `:delete` for being the uploader of a course file — an observer who
/// uploaded it is still an observer in the file's context.
#[tokio::test]
async fn the_uploader_alone_is_not_authorized() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account = seed_account(&pool, &prefix, "Account").await;
    let course = seed_course_in_account(&pool, &prefix, "Course", account).await;
    let observer = seed_user(&pool, &prefix, "Observer", "observer").await;
    seed_enrollment(&pool, observer, course, "observer").await;
    // The right to add a file is a course right that the observer role does
    // not carry (`manage_files_add`,
    // `config/initializers/permissions_registry.rb`); Canvas hands it to an
    // observer through a role override, because `ObserverEnrollment` is in
    // the permission's `available_to` (`app/models/role_override.rb:79`).
    // A student could not be given it this way — see
    // `grant_manage_files_add`.
    grant_manage_files_add(&pool, course).await;

    let contents = b"observer bytes";
    let file = upload_file(
        &server,
        observer,
        "observer",
        course,
        "observer-file.txt",
        contents,
    )
    .await;

    let before = file_row(&pool, file).await;
    let bytes_path = storage_dir().join(canvas_key(file, &stored_filename(&pool, file).await));

    let resp = server
        .delete(&format!("/files/{file}"))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(observer, "observer"),
        )
        .await;

    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["message"], "Unauthorized to delete this file");

    assert_eq!(file_row(&pool, file).await, before);
    assert_eq!(
        std::fs::read(&bytes_path).expect("the bytes survive the denial"),
        contents
    );

    cleanup(&pool, &prefix, &[(file, "observer-file.txt")]).await;
}
