//! Integration tests for the file-bytes slice: the upload handshake, the
//! download and the attachment JWT.
//!
//! Pins ACTUAL handler behavior:
//! - POST /courses/{courseId}/files is the **preflight** of Canvas' upload
//!   handshake: it answers the signed upload parameters, not a file
//!   (`Api::V1::Attachment#api_attachment_preflight`,
//!   `lib/api/v1/attachment.rb:301-470`).
//! - POST /files_api takes the bytes with that policy and stores them under
//!   the key Canvas derives from the attachment id
//!   (`0000/<id>/<filename>`), recording the digest, the size and the state
//!   (`files#api_create`, `app/controllers/files_controller.rb:1051-1079`).
//! - POST /files/{id}/create_success finalises the upload and answers the
//!   attachment (`files#api_create_success`,
//!   `app/controllers/files_controller.rb:1228-1246`).
//! - GET /files/{id}/download serves the bytes with the content type, the
//!   length and the disposition Canvas sends, and answers a byte range with
//!   `206 Partial Content`.
//! - The attachment JWT stands in for the API token: a request that carries
//!   only the JWT is served the file.
//! - POST /files/update_word_count accepts the attachment JWT and records the
//!   word count.
//!
//! Skipped cleanly when DATABASE_URL is not set. Run with:
//! DATABASE_URL=postgres://... cargo test -p star-files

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
        "bytesint-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

/// The directory the store writes into. The store is a process-wide
/// singleton, so every test in this binary uses the same one.
fn storage_dir() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("star-files-bytes-{}", std::process::id()))
}

async fn setup() -> Option<(TestServer, PgPool, String)> {
    let db_url = std::env::var("DATABASE_URL").ok()?;

    // The store reads its root out of the environment when it is first used.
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

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, JWT_SECRET).expect("mint token");
    format!("Bearer {token}")
}

/// The key Canvas derives from an attachment id
/// (`("%08d" % attachment_path_id).scan(/..../)`,
/// `gems/attachment_fu/lib/attachment_fu/backends/file_system_backend.rb:57`).
fn canvas_key(attachment_id: i64, filename: &str) -> String {
    let id = format!("{attachment_id:08}");
    let chunks: Vec<&str> = id
        .as_bytes()
        .chunks(4)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or("0000"))
        .collect();
    format!("{}/{filename}", chunks.join("/"))
}

/// The row of an uploaded file.
#[derive(Debug, sqlx::FromRow)]
struct FileRow {
    storage_key: Option<String>,
    md5: Option<String>,
    size: i64,
    content_type: String,
    file_state: String,
    filename: Option<String>,
    display_name: Option<String>,
}

/// The answer of the upload preflight.
#[derive(Debug, Clone)]
struct Preflight {
    file_param: String,
    params: Vec<(String, String)>,
}

/// The attachment the upload redirect names.
///
/// The redirect is the success url — `/api/v1/files/<id>/create_success?uuid=…`
/// — so the id is the segment behind the last `/files/`.
fn attachment_id_from_location(location: &str) -> i64 {
    location
        .split("/files/")
        .last()
        .and_then(|rest| rest.split(['/', '?']).next())
        .and_then(|id| id.parse().ok())
        .unwrap_or_else(|| panic!("the redirect names the attachment: {location}"))
}

/// The first step of the upload handshake: ask where the bytes go.
async fn preflight(
    server: &TestServer,
    course: i64,
    teacher: i64,
    filename: &str,
    content_type: &str,
    size: usize,
) -> Preflight {
    let resp = server
        .post(&format!("/courses/{course}/files"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .content_type("application/x-www-form-urlencoded")
        .bytes(axum::body::Bytes::from(format!(
            "filename={filename}&content_type={content_type}&size={size}"
        )))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let json: Value = resp.json();
    assert_eq!(
        json["file_param"], "attachment[uploaded_data]",
        "the file param is the one Canvas answers"
    );
    assert!(
        json["upload_url"]
            .as_str()
            .unwrap_or_default()
            .ends_with("/files_api"),
        "the upload url is the one Canvas answers: {json}"
    );
    let params = json["upload_params"]
        .as_object()
        .expect("the upload params")
        .iter()
        .map(|(key, value)| (key.clone(), value.as_str().unwrap_or_default().to_string()))
        .collect();
    Preflight {
        file_param: json["file_param"].as_str().unwrap_or_default().to_string(),
        params,
    }
}

/// The second step of the upload handshake: send the bytes.
async fn upload_bytes(
    server: &TestServer,
    preflight: &Preflight,
    filename: &str,
    content_type: &str,
    bytes: &[u8],
) -> axum_test::TestResponse {
    let boundary = "starboundary";
    let mut body = Vec::new();
    for (key, value) in &preflight.params {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{key}\"\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(value.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"{}\"; filename=\"{filename}\"\r\n",
            preflight.file_param
        )
        .as_bytes(),
    );
    body.extend_from_slice(format!("Content-Type: {content_type}\r\n\r\n").as_bytes());
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    server
        .post("/files_api")
        .content_type("multipart/form-data; boundary=starboundary")
        .bytes(axum::body::Bytes::from(body))
        .await
}

/// The third step of the upload handshake: finalise the upload.
async fn create_success(
    server: &TestServer,
    file: i64,
    uuid: &str,
    teacher: i64,
) -> axum_test::TestResponse {
    server
        .post(&format!("/files/{file}/create_success"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .add_query_param("uuid", uuid)
        .await
}

/// The whole handshake: preflight, upload, finalise.
async fn upload(
    server: &TestServer,
    course: i64,
    teacher: i64,
    filename: &str,
    content_type: &str,
    bytes: &[u8],
) -> (i64, String) {
    let pre = preflight(server, course, teacher, filename, content_type, bytes.len()).await;
    let resp = upload_bytes(server, &pre, filename, content_type, bytes).await;
    assert_eq!(resp.status_code(), 302, "body: {}", resp.text());
    let location = resp
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .expect("the upload redirects to the success url")
        .to_string();
    // The redirect carries the id and the uuid of the pending attachment.
    let file = attachment_id_from_location(&location);
    let uuid = location
        .split("uuid=")
        .nth(1)
        .expect("the redirect carries the uuid")
        .to_string();
    let resp = create_success(server, file, &uuid, teacher).await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    (file, uuid)
}

/// The whole handshake for a file that replaces one of the same name.
///
/// Canvas' default for the preflight is `overwrite`
/// (`infer_on_duplicate`, `lib/api/v1/attachment.rb:294-295`).
async fn upload_over(
    server: &TestServer,
    course: i64,
    teacher: i64,
    filename: &str,
    bytes: &[u8],
) -> i64 {
    let (file, _uuid) = upload(server, course, teacher, filename, "text/plain", bytes).await;
    file
}

async fn cleanup(pool: &PgPool, prefix: &str, files: &[(i64, &str)]) {
    let _ = sqlx::query(
        "DELETE FROM files WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM usage_rights WHERE context_type = 'Course' \
         AND context_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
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
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
    // Only this test's objects: the store is shared by the whole binary.
    for (file, filename) in files {
        let _ = std::fs::remove_file(storage_dir().join(canvas_key(*file, filename)));
    }
}

/// The bytes outlive the process that wrote them.
///
/// A restarted port opens the same store over the same directory and finds
/// the bytes the upload put there — the row records where they are and what
/// they are, and the store holds them outside the process's memory. Canvas
/// keeps them outside the process as well: in the configured store, under the
/// key the attachment id derives
/// (`gems/attachment_fu/lib/attachment_fu/backends/file_system_backend.rb:38-58`).
#[tokio::test]
async fn the_bytes_outlive_the_process_that_wrote_them() {
    use star_storage::ObjectStore as _;

    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "RestartTeacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "RestartCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let contents = b"the bytes that survive a restart";
    let (file, _uuid) = upload(
        &server,
        course,
        teacher,
        "durable.txt",
        "text/plain",
        contents,
    )
    .await;

    let row: FileRow = sqlx::query_as(
        "SELECT storage_key, md5, size, content_type, file_state, filename, display_name \
         FROM files WHERE id = $1",
    )
    .bind(file)
    .fetch_one(&pool)
    .await
    .expect("read the file row");
    let key = row
        .storage_key
        .clone()
        .expect("the file records where its bytes are");
    let filename = row.filename.clone().unwrap_or_default();

    // A NEW store over the same directory is what a restarted process gets.
    let store = star_storage::LocalFileStore::new(storage_dir());
    let bytes = store
        .get(&key)
        .await
        .expect("a restarted store finds the bytes the upload left");
    assert_eq!(bytes.as_slice(), contents.as_slice());
    // And the digest is the one the row recorded, the way Canvas' `attachments.md5`.
    assert_eq!(
        star_storage::md5_hex(&bytes),
        star_storage::md5_hex(contents)
    );
    assert_eq!(
        row.md5.as_deref(),
        Some(star_storage::md5_hex(contents).as_str())
    );

    cleanup(&pool, &prefix, &[(file, filename.as_str())]).await;
}

#[tokio::test]
async fn uploaded_bytes_come_back_on_download() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "BytesTeacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "BytesCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let contents = b"hello canvas";
    let (file, _uuid) = upload(
        &server,
        course,
        teacher,
        "report.txt",
        "text/plain",
        contents,
    )
    .await;

    // The row records where the bytes are and what they are.
    let row: FileRow = sqlx::query_as(
        "SELECT storage_key, md5, size, content_type, file_state, filename, display_name \
         FROM files WHERE id = $1",
    )
    .bind(file)
    .fetch_one(&pool)
    .await
    .expect("read the file row");

    // Canvas renames the file when the bytes land, so that the bytes of an
    // overwrite never land on the bytes of the file they replace
    // (`gems/attachment_fu/lib/attachment_fu.rb:363-367`).
    let filename = row.filename.clone().expect("the file keeps a name");
    assert!(
        filename.ends_with("__report.txt"),
        "the uploaded name carries the upload prefix: {filename}"
    );
    // The display name stays the name the client asked for.
    let display_name = row
        .display_name
        .clone()
        .expect("the file keeps a display name");
    assert_eq!(display_name, "report.txt");

    // Canvas keys the bytes by the attachment id
    // (`gems/attachment_fu/lib/attachment_fu/backends/file_system_backend.rb:38-58`).
    assert_eq!(
        row.storage_key.as_deref(),
        Some(canvas_key(file, &filename).as_str())
    );
    // The digest is the MD5 of the bytes, like Canvas' `attachments.md5`.
    assert_eq!(
        row.md5.as_deref(),
        Some(star_storage::md5_hex(contents).as_str())
    );
    assert_eq!(row.size, contents.len() as i64);
    assert_eq!(row.content_type, "text/plain");
    assert_eq!(row.file_state, "available");

    // The download serves the bytes with the headers Canvas sends.
    let resp = server
        .get(&format!("/files/{file}/download"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(
        resp.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("text/plain; charset=UTF-8")
    );
    assert_eq!(
        resp.headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok()),
        Some(contents.len().to_string().as_str())
    );
    let disposition = resp
        .headers()
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    // Canvas sends the display name in the disposition
    // (`send_file(..., filename: attachment.display_name)`,
    // `app/helpers/attachment_helper.rb:228`).
    assert!(
        disposition.contains(&format!("filename=\"{display_name}\"")),
        "{disposition}"
    );
    assert_eq!(resp.text(), String::from_utf8_lossy(contents));

    cleanup(&pool, &prefix, &[(file, &filename)]).await;
}

#[tokio::test]
async fn a_byte_range_answers_the_slice() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "RangeTeacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "RangeCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let contents = b"0123456789abcdef";
    let (file, _uuid) = upload(
        &server,
        course,
        teacher,
        "range.txt",
        "text/plain",
        contents,
    )
    .await;

    let resp = server
        .get(&format!("/files/{file}/download"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .add_header(axum::http::header::RANGE, "bytes=0-3")
        .await;
    assert_eq!(resp.status_code(), 206, "body: {}", resp.text());
    assert_eq!(resp.text(), "0123");
    assert_eq!(
        resp.headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok()),
        Some(format!("bytes 0-3/{}", contents.len()).as_str())
    );

    // A range past the end is not satisfiable.
    let resp = server
        .get(&format!("/files/{file}/download"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .add_header(axum::http::header::RANGE, "bytes=100-200")
        .await;
    assert_eq!(resp.status_code(), 416, "body: {}", resp.text());

    let row: (Option<String>,) = sqlx::query_as("SELECT filename FROM files WHERE id = $1")
        .bind(file)
        .fetch_one(&pool)
        .await
        .expect("read the file row");
    let filename = row.0.unwrap_or_default();
    cleanup(&pool, &prefix, &[(file, &filename)]).await;
}

#[tokio::test]
async fn an_upload_over_the_quota_changes_nothing() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "QuotaTeacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "QuotaCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM files WHERE course_id = $1")
        .bind(course)
        .fetch_one(&pool)
        .await
        .expect("count the files");

    // The course quota is 50 MB by default; an upload of 600 MB is refused.
    let resp = server
        .post(&format!("/courses/{course}/files"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .content_type("application/x-www-form-urlencoded")
        .bytes(axum::body::Bytes::from(
            "filename=over-quota.txt&content_type=text/plain&size=600000000",
        ))
        .await;
    assert_eq!(resp.status_code(), 400, "body: {}", resp.text());
    assert_eq!(resp.json::<Value>()["message"], "file size exceeds quota");

    // A refused upload leaves no trace.
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM files WHERE course_id = $1")
        .bind(course)
        .fetch_one(&pool)
        .await
        .expect("count the files");
    assert_eq!(before, after, "a refused upload creates no file");

    cleanup(&pool, &prefix, &[]).await;
}

#[tokio::test]
async fn the_success_route_refuses_a_file_that_is_not_pending() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "PendingTeacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "PendingCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    // An ordinary file is not a pending upload: Canvas answers a bare 400
    // (`head :bad_request`, `app/controllers/files_controller.rb:1230`).
    let file: i64 = sqlx::query_scalar(
        "INSERT INTO files (course_id, uploader_id, filename, display_name, content_type, size, \
         file_state, workflow_state) \
         VALUES ($1, $2, 'done.txt', 'done.txt', 'text/plain', 4, 'available', 'processed') \
         RETURNING id",
    )
    .bind(course)
    .bind(teacher)
    .fetch_one(&pool)
    .await
    .expect("seed a finished file");

    let resp = server
        .post(&format!("/files/{file}/create_success"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 400, "body: {}", resp.text());
    assert_eq!(resp.text(), "", "Canvas answers a bare 400");

    cleanup(&pool, &prefix, &[]).await;
}

#[tokio::test]
async fn a_replaced_file_keeps_its_history() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "ReplaceTeacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "ReplaceCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let (first, _uuid) = upload(
        &server,
        course,
        teacher,
        "same.txt",
        "text/plain",
        b"first version",
    )
    .await;

    // The second upload of the same name replaces the first one.
    let pre = preflight(&server, course, teacher, "same.txt", "text/plain", 14).await;
    let resp = upload_bytes(&server, &pre, "same.txt", "text/plain", b"second version").await;
    assert_eq!(resp.status_code(), 302, "body: {}", resp.text());
    let location = resp
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .expect("the upload redirects")
        .to_string();
    let second = attachment_id_from_location(&location);
    let uuid = location
        .split("uuid=")
        .nth(1)
        .expect("the uuid")
        .to_string();
    let resp = create_success(&server, second, &uuid, teacher).await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    // The replaced file is not dropped: it is marked deleted and points at
    // its replacement (`app/models/attachment.rb:879-902`).
    let row: (Option<i64>, Option<String>) =
        sqlx::query_as("SELECT replacement_attachment_id, workflow_state FROM files WHERE id = $1")
            .bind(first)
            .fetch_one(&pool)
            .await
            .expect("read the replaced file");
    assert_eq!(
        row.0,
        Some(second),
        "the replaced file points at its replacement"
    );
    assert_eq!(row.1.as_deref(), Some("deleted"));

    let names: Vec<String> = sqlx::query_scalar("SELECT filename FROM files WHERE id = ANY($1)")
        .bind(vec![first, second])
        .fetch_all(&pool)
        .await
        .expect("read the files");
    for name in &names {
        cleanup(&pool, &prefix, &[(first, name), (second, name)]).await;
    }
    cleanup(&pool, &prefix, &[]).await;
}

/// The replacement chain survives the process that wrote it.
///
/// Canvas keeps the history of an overwritten file: the replaced file is
/// marked deleted and points at its replacement, and the files that pointed
/// at the replaced file are re-pointed at the new one — at most fifty of
/// them (`app/models/attachment.rb:879-902`). The chain lives in the row,
/// so a restarted port reads it back from the database, the same place it
/// reads the bytes from.
#[tokio::test]
async fn the_replacement_chain_survives_the_process_that_wrote_it() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "ChainTeacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "ChainCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    // The first version of the file.
    let (first, _uuid) = upload(
        &server,
        course,
        teacher,
        "chain.txt",
        "text/plain",
        b"first version",
    )
    .await;

    // The second version replaces it: the replaced file is marked deleted and
    // points at its replacement.
    let second = upload_over(&server, course, teacher, "chain.txt", b"second version").await;
    let (replaced_by, state): (Option<i64>, Option<String>) =
        sqlx::query_as("SELECT replacement_attachment_id, workflow_state FROM files WHERE id = $1")
            .bind(first)
            .fetch_one(&pool)
            .await
            .expect("read the replaced file");
    assert_eq!(
        replaced_by,
        Some(second),
        "the replaced file points at its replacement"
    );
    assert_eq!(state.as_deref(), Some("deleted"));

    // The third version replaces the second. The file that pointed at the
    // second now points at the third, so the chain stays connected to the
    // newest file.
    let third = upload_over(&server, course, teacher, "chain.txt", b"third version").await;
    assert_ne!(third, second);

    // A NEW connection, the way a restarted process opens its own: the chain
    // is in the database, not in this process's memory.
    let db_url = std::env::var("DATABASE_URL").expect("the database url");
    let fresh = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&db_url)
        .await
        .expect("a fresh connection");
    let (first_points_at, second_points_at): (Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT \
            (SELECT replacement_attachment_id FROM files WHERE id = $1), \
            (SELECT replacement_attachment_id FROM files WHERE id = $2)",
    )
    .bind(first)
    .bind(second)
    .fetch_one(&fresh)
    .await
    .expect("read the chain back");
    assert_eq!(
        second_points_at,
        Some(third),
        "the replaced file points at the file that replaced it"
    );
    assert_eq!(
        first_points_at,
        Some(third),
        "the file that pointed at the replaced file is re-pointed at the newest one \
         (`app/models/attachment.rb:891-897`)"
    );

    let names: Vec<String> = sqlx::query_scalar("SELECT filename FROM files WHERE id = ANY($1)")
        .bind(vec![first, second, third])
        .fetch_all(&pool)
        .await
        .expect("read the files");
    for name in &names {
        cleanup(
            &pool,
            &prefix,
            &[(first, name), (second, name), (third, name)],
        )
        .await;
    }
    cleanup(&pool, &prefix, &[]).await;
}

#[tokio::test]
async fn the_attachment_jwt_stands_in_for_the_api_token() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "JwtTeacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "JwtCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let contents = b"jwt bytes";
    let (file, _uuid) = upload(
        &server,
        course,
        teacher,
        "notes.txt",
        "text/plain",
        contents,
    )
    .await;

    // The token is minted for the file.
    let resp = server
        .post(&format!("/files/{file}/attachment_jwt"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let token = resp.json::<Value>()["attachment_jwt"]
        .as_str()
        .expect("a token")
        .to_string();

    // A request that carries only the token is served the file.
    let resp = server
        .get(&format!("/files/{file}/download"))
        .add_query_param("attachment_jwt", token.clone())
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(resp.text(), String::from_utf8_lossy(contents));

    // The token also carries the word count back to Canvas.
    let resp = server
        .post("/files/update_word_count")
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&serde_json::json!({ "attachment_jwt": token, "word_count": 42 }))
        .await;
    assert_eq!(resp.status_code(), 204, "body: {}", resp.text());

    let word_count: Option<i32> = sqlx::query_scalar("SELECT word_count FROM files WHERE id = $1")
        .bind(file)
        .fetch_one(&pool)
        .await
        .expect("read the word count");
    assert_eq!(word_count, Some(42));

    let row: (Option<String>,) = sqlx::query_as("SELECT filename FROM files WHERE id = $1")
        .bind(file)
        .fetch_one(&pool)
        .await
        .expect("read the file row");
    let filename = row.0.unwrap_or_default();
    cleanup(&pool, &prefix, &[(file, &filename)]).await;
}
