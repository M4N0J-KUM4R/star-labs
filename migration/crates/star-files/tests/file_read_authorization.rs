//! File-read authorization: the unscoped show (`GET /files/{id}`) through the
//! pinned Rails attachment-read policy.
//!
//! The old handler granted the read whenever the *file's id* happened to equal
//! the *caller's user id* — an id collision, not authorization — or whenever
//! the caller was enrolled in `files.course_id`, ignoring the attachment's own
//! Canvas context. Canvas decides through `access_allowed(attachment:, user:,
//! access_type: :read)` (`app/helpers/attachment_helper.rb:157-179`) over the
//! attachment's own policy (`app/models/attachment.rb:1495-1554`), and denies
//! an authenticated API caller with **403**
//! `{"status":"unauthorized","errors":[{"message":"user not authorized to
//! perform that action"}]}` (`lib/authentication_methods.rb:413-426`).
//!
//! These tests pin:
//!
//! - the authorized positive: an enrolled teacher reads a course-context file
//!   and gets Canvas' `attachment_json` — the recorded `files-get-files` body
//!   shape, `url` included, with the uuid as the verifier;
//! - the recorded oracle state: the folder-context file still reaches the
//!   enrolled teacher (Canvas' through-folder read path,
//!   `folder.rb:598-599` + the course's `read_files` grant);
//! - a denied cross-account read: Canvas' 403 shape, and the denial exposes
//!   neither the file's bytes nor a download URL;
//! - a file id that happens to equal the caller's user id is not
//!   authorization: the caller holds nothing in the file's context;
//! - the bytes themselves: the authorized download serves them, the show's
//!   `url` (the uuid verifier) serves them without a token, and a denied
//!   download serves nothing.
//!
//! Skipped cleanly when DATABASE_URL is not set. Run with:
//! DATABASE_URL=postgres://... cargo test -p star-files --test file_read_authorization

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
        "reacl-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

/// The directory the store writes into. The store is a process-wide
/// singleton, so every test in this binary uses the same one.
fn storage_dir() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("star-files-readauth-{}", std::process::id()))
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

/// A caller with a known id, so a file row can be planted under the same id.
async fn seed_user_with_id(pool: &PgPool, prefix: &str, name: &str, role: &str, id: i64) {
    sqlx::query(
        "INSERT INTO users (id, name, email, password_hash, role) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(name)
    .bind(format!("{prefix}-{name}@test.local"))
    .bind("not-a-real-hash")
    .bind(role)
    .execute(pool)
    .await
    .expect("seed user with id");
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

/// The authorized positive: an enrolled teacher reads a course-context file
/// and gets Canvas' `attachment_json` (`files-get-files`' recorded shape):
/// the hyphenated content-type, the uuid, the download url with the uuid as
/// the verifier, the null thumbnail/canvadoc fields, and the default
/// category (`uncategorized`, Canvas' column default).
#[tokio::test]
async fn authorized_teacher_reads_the_course_file_with_canvas_shape() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account = seed_account(&pool, &prefix, "Account").await;
    let course = seed_course_in_account(&pool, &prefix, "Course", account).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let contents = b"readable bytes";
    let file = upload_file(
        &server,
        teacher,
        "teacher",
        course,
        "readable.txt",
        contents,
    )
    .await;

    let resp = server
        .get(&format!("/files/{file}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["id"], file);
    // The uploaded file carries the upload prefix; the display name does not.
    assert!(
        body["filename"]
            .as_str()
            .unwrap_or_default()
            .ends_with("__readable.txt"),
        "{}",
        body["filename"]
    );
    assert_eq!(body["display_name"], "readable.txt");
    // Canvas key is the hyphenated one (`lib/api/v1/attachment.rb:122`).
    assert_eq!(body["content-type"], "text/plain");
    assert_eq!(body["upload_status"], "success");
    // Canvas' column default (`init_canvas_db.rb:1043`).
    assert_eq!(body["category"], "uncategorized");
    assert_eq!(body["mime_class"], "text");
    assert_eq!(
        body["thumbnail_url"],
        Value::Null,
        "a non-thumbnailable file answers null, not \"\""
    );
    assert_eq!(body["canvadoc_session_url"], Value::Null);
    assert_eq!(body["hidden_for_user"], false);
    assert_eq!(body["locked_for_user"], false);
    // The download url is absolute with the uuid verifier
    // (`lib/api/v1/attachment.rb:111-124`).
    let url = body["url"].as_str().expect("the url").to_string();
    let uuid = body["uuid"].as_str().expect("the uuid").to_string();
    assert!(url.starts_with("http://"), "absolute like Canvas': {url}");
    assert!(
        url.contains(&format!(
            "/files/{file}/download?download_frd=1&verifier={uuid}"
        )),
        "the url names the download route with the uuid verifier: {url}"
    );

    cleanup(&pool, &prefix, &[(file, "readable.txt")]).await;
}

/// The recorded oracle state: the attachment's Canvas context is a Folder, so
/// the read arrives through Canvas' folder path — the folder is visible and
/// its course grants `read_files` (`app/models/folder.rb:598-599`) — and the
/// enrolled teacher still reads it (`files-get-files`, Canvas 200).
#[tokio::test]
async fn the_recorded_folder_context_file_still_reaches_the_teacher() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account = seed_account(&pool, &prefix, "Account").await;
    let course = seed_course_in_account(&pool, &prefix, "Course", account).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let contents = b"folder-context bytes";
    let file = upload_file(&server, teacher, "teacher", course, "oracle.txt", contents).await;

    // The recorded oracle state (`tools/parity/replay-seed.json`, file 7).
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

    let resp = server
        .get(&format!("/files/{file}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["id"], file);
    // A Folder context does not support file visibility, so the key is
    // absent (`app/models/attachment.rb:2681-2686`) — the recorded body
    // carries no visibility_level.
    assert!(
        body.get("visibility_level").is_none(),
        "a folder-context body carries no visibility_level: {body}"
    );

    cleanup(&pool, &prefix, &[(file, "oracle.txt")]).await;
}

/// Cross-account isolation: a teacher of another course in another account
/// holds nothing in the file's context, so Canvas answers the authenticated
/// 403 shape — and the denial exposes neither the file's bytes nor a
/// download URL.
#[tokio::test]
async fn a_teacher_of_another_account_is_denied_without_bytes_or_url() {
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

    let contents = b"isolated read bytes";
    let file = upload_file(
        &server,
        owner,
        "teacher",
        course_b,
        "isolated.txt",
        contents,
    )
    .await;
    let bytes_path = storage_dir().join(canvas_key(file, &stored_filename(&pool, file).await));

    // The show.
    let resp = server
        .get(&format!("/files/{file}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(outsider, "teacher"))
        .await;

    // Canvas `render_json_unauthorized` for an authenticated caller
    // (`lib/authentication_methods.rb:413-426`).
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["status"], "unauthorized");
    assert_eq!(
        body["errors"][0]["message"],
        "user not authorized to perform that action"
    );
    // The denial exposes neither metadata nor a download URL.
    assert!(body.get("url").is_none(), "no download URL: {body}");
    assert!(body.get("id").is_none(), "no file metadata: {body}");

    // The bytes.
    let resp = server
        .get(&format!("/files/{file}/download"))
        .add_header(axum::http::header::AUTHORIZATION, auth(outsider, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert!(
        !resp
            .as_bytes()
            .windows(contents.len())
            .any(|window| window == contents),
        "the denial must not leak the bytes"
    );

    // The stored bytes are untouched.
    assert_eq!(
        std::fs::read(&bytes_path).expect("the bytes survive the denial"),
        contents
    );

    cleanup(&pool, &prefix, &[(file, "isolated.txt")]).await;
}

/// The bug this slice replaces: the old check compared the *file's id* to the
/// *caller's user id* — `is_uploader = file.id == auth.id` — so a caller whose
/// user id happened to equal the file's id was granted the read while holding
/// nothing in the file's context. Canvas grants nothing for an id collision.
#[tokio::test]
async fn a_file_id_equal_to_the_callers_user_id_is_not_authorization() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account = seed_account(&pool, &prefix, "Account").await;
    let course = seed_course_in_account(&pool, &prefix, "Course", account).await;
    let owner = seed_user(&pool, &prefix, "Owner", "teacher").await;
    seed_enrollment(&pool, owner, course, "teacher").await;

    // A caller with no enrollment, no account membership — nothing — whose
    // user id is planted as the file's id.
    let caller_id = 987_654_321;
    seed_user_with_id(&pool, &prefix, "Collision", "teacher", caller_id).await;

    let contents = b"collision bytes";
    let uploaded = upload_file(&server, owner, "teacher", course, "collision.txt", contents).await;
    // The bytes stay under the store key the upload wrote (the old id); only
    // the row's id moves.
    let bytes_path = storage_dir().join(canvas_key(
        uploaded,
        &stored_filename(&pool, uploaded).await,
    ));
    // Move the row under the caller's id: same file, id == caller's user id.
    sqlx::query("UPDATE files SET id = $2 WHERE id = $1")
        .bind(uploaded)
        .bind(caller_id)
        .execute(&pool)
        .await
        .expect("replant the file id");
    let file = caller_id;

    let resp = server
        .get(&format!("/files/{file}"))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(caller_id, "teacher"),
        )
        .await;

    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["status"], "unauthorized");
    assert_eq!(
        body["errors"][0]["message"],
        "user not authorized to perform that action"
    );
    assert!(body.get("url").is_none(), "no download URL: {body}");

    // The bytes are not served either.
    let resp = server
        .get(&format!("/files/{file}/download"))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(caller_id, "teacher"),
        )
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert_eq!(
        std::fs::read(&bytes_path).expect("the bytes survive the denial"),
        contents
    );

    cleanup(&pool, &prefix, &[(uploaded, "collision.txt")]).await;
}

/// The bytes path: an authorized caller downloads them, and the show's
/// `url` — the uuid verifier — serves them without any token, the way a
/// browser follows the link Canvas put in the JSON
/// (`app/models/attachments/verification.rb:104-110`).
#[tokio::test]
async fn the_authorized_download_serves_the_bytes_and_the_verifier_url_works() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account = seed_account(&pool, &prefix, "Account").await;
    let course = seed_course_in_account(&pool, &prefix, "Course", account).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let contents = b"downloadable bytes";
    let file = upload_file(
        &server,
        teacher,
        "teacher",
        course,
        "downloadable.txt",
        contents,
    )
    .await;

    // The authorized download serves the bytes with Canvas' disposition.
    let resp = server
        .get(&format!("/files/{file}/download"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(resp.as_bytes(), contents.as_slice());
    assert!(resp
        .headers()
        .get("content-disposition")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("downloadable.txt")));

    // The show's url works without a token: the uuid is the verifier.
    let resp = server
        .get(&format!("/files/{file}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200);
    let body: Value = resp.json();
    let url = body["url"].as_str().expect("the url").to_string();
    let uuid = body["uuid"].as_str().expect("the uuid").to_string();
    // The port's bytes route is the API one; the body's url spells it the
    // Canvas way (no /api/v1), so the query string is what matters here.
    let verifier_url = format!("/files/{file}/download?download_frd=1&verifier={uuid}");
    assert!(url.ends_with(&verifier_url), "the url: {url}");
    let resp = server.get(&verifier_url).await;
    assert_eq!(
        resp.status_code(),
        200,
        "the verifier url serves the bytes: {}",
        resp.text()
    );
    assert_eq!(resp.as_bytes(), contents.as_slice());

    // A wrong verifier is not a grant.
    let resp = server
        .get(&format!(
            "/files/{file}/download?download_frd=1&verifier=not-the-uuid"
        ))
        .await;
    assert_eq!(
        resp.status_code(),
        401,
        "no bearer, no verifier: {}",
        resp.text()
    );

    cleanup(&pool, &prefix, &[(file, "downloadable.txt")]).await;
}

/// A missing file is 404 for any caller — Canvas looks the attachment up
/// before it asks any permission question (`files_controller.rb:566-570`).
#[tokio::test]
async fn a_missing_file_is_404_before_any_permission_question() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let account = seed_account(&pool, &prefix, "Account").await;
    let course = seed_course_in_account(&pool, &prefix, "Course", account).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let resp = server
        .get("/files/999999999")
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;

    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(
        body["errors"][0]["message"],
        "The specified resource does not exist."
    );

    cleanup(&pool, &prefix, &[]).await;
}
