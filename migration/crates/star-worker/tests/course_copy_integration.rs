//! Integration tests for the course copy — the job-backed workflow.
//!
//! The slice this file proves: a teacher imports the archive the course
//! export already delivered into a **second course**, the content and the
//! **file bytes** appear there, a worker that dies half way through the copy
//! leaves no duplicate behind when the job is retried, and an unrelated
//! tenant sees none of it.
//!
//! Pinned behavior (each test names the property it proves):
//! - `a_teacher_imports_the_delivered_archive_into_a_second_course` — the
//!   request queues a job, the worker imports the archive, the second course
//!   holds the pages, the assignments and the files **with the archive's
//!   bytes**, and an unrelated tenant may not see or download them.
//! - `a_repeated_delivery_of_the_copy_does_not_duplicate_anything` — the same
//!   job delivered twice applies every effect once.
//! - `an_interrupted_copy_is_retried_without_a_second_page_or_file` — a copy
//!   that is interrupted half way leaves a prefix, and the retry completes it
//!   without a second page, assignment or file.
//!
//! The kill of a whole worker process is proved in CI, against the binaries
//! the release ships (`migration/tools/parity/course_copy_check.py`); here the
//! interruption is the handler's own future being dropped in the middle of the
//! copy, which rolls the open transaction back and leaves the committed
//! prefix behind.
//!
//! Skipped cleanly when DATABASE_URL is not set. Run with:
//! DATABASE_URL=postgres://... cargo test -p star-worker

use std::time::Duration;

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use star_common::AppState;

const JWT_SECRET: &str = "test-jwt-secret";

/// The worker tests share one queue: they are serialized, so a claim in one
/// test cannot take the job of another.
static WORKER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "ccopyw-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

/// The directory the store writes into. The store is a process-wide
/// singleton, so every test in this binary uses the same one.
fn storage_dir() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("star-worker-copy-{}", std::process::id()))
}

async fn setup() -> Option<(TestServer, PgPool, String)> {
    let db_url = std::env::var("DATABASE_URL").ok()?;

    // The store reads its root out of the environment when it is first used.
    std::env::set_var("STAR_STORAGE_DIR", storage_dir());

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(10))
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

    // The migration routes and the file routes live in the same app, the way
    // `star-http` merges them.
    let app = star_content::router()
        .merge(star_files::router())
        .with_state(state);
    let server = TestServer::new(app).expect("build TestServer");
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
        .bind(format!("{prefix}-{name}"))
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

async fn seed_page(pool: &PgPool, course_id: i64, title: &str, body: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO pages (course_id, title, body) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(course_id)
    .bind(title)
    .bind(body)
    .fetch_one(pool)
    .await
    .expect("seed page")
}

async fn seed_assignment(pool: &PgPool, course_id: i64, title: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO assignments (course_id, title, points_possible) VALUES ($1, $2, 10) RETURNING id",
    )
    .bind(course_id)
    .bind(title)
    .fetch_one(pool)
    .await
    .expect("seed assignment")
}

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, JWT_SECRET).expect("mint token");
    format!("Bearer {token}")
}

/// A worker configuration with a short lease, so the recovery test does not
/// have to wait minutes.
///
/// The batch is bigger than Canvas' 20 rows: the suites of a shard share one
/// database, and a claim that leaves this slice's job outside the batch would
/// never run it.
fn worker_config(name: &str) -> star_worker::WorkerConfig {
    star_worker::WorkerConfig {
        worker_name: name.to_string(),
        lease: Duration::from_secs(1),
        batch_size: 100,
        ..star_worker::WorkerConfig::default()
    }
}

/// Give a claimed row back: this test does not run another suite's work.
async fn release(pool: &PgPool, job: &star_worker::ClaimedJob) {
    let _ = sqlx::query(
        "UPDATE delayed_jobs
            SET locked_at = NULL, locked_by = NULL, workflow_state = 'queued', updated_at = now()
          WHERE id = $1",
    )
    .bind(job.id)
    .execute(pool)
    .await;
}

/// Run the jobs of one tag once.
///
/// Only the jobs of this slice are run; a row of another suite is released
/// again.
async fn run_worker_once(
    pool: &PgPool,
    config: &star_worker::WorkerConfig,
    tag: &str,
) -> Vec<star_worker::ClaimedJob> {
    let claimed = star_worker::claim(pool, star_worker::Queue::DelayedJobs, config)
        .await
        .expect("claim jobs");
    let mut mine = Vec::new();
    for job in claimed {
        if job.tag.as_deref() == Some(tag) {
            let outcome = star_worker::run_job(pool, &job).await;
            star_worker::finish(pool, &job, outcome, config)
                .await
                .expect("finish job");
            mine.push(job);
        } else {
            release(pool, &job).await;
        }
    }
    mine
}

/// The job row of a copy.
async fn copy_job(
    pool: &PgPool,
    migration_id: i64,
) -> Option<(i64, String, Option<String>, String)> {
    sqlx::query_as(
        "SELECT id, tag, handler, workflow_state
           FROM delayed_jobs
          WHERE tag = $1 AND handler LIKE $2
          ORDER BY id DESC
          LIMIT 1",
    )
    .bind(star_content::content_migrations::COURSE_COPY_JOB_TAG)
    .bind(format!("%\"content_migration_id\":{migration_id}%"))
    .fetch_optional(pool)
    .await
    .expect("read the job row")
}

/// The job row of an export.
async fn export_job(pool: &PgPool, export_id: i64) -> Option<i64> {
    sqlx::query_scalar(
        "SELECT id FROM delayed_jobs
          WHERE tag = $1 AND handler LIKE $2
          ORDER BY id DESC
          LIMIT 1",
    )
    .bind(star_jobs::CONTENT_EXPORT_JOB_TAG)
    .bind(format!("%\"export_id\":{export_id}%"))
    .fetch_optional(pool)
    .await
    .expect("read the job row")
}

/// Claim one row and give the rows of another suite back.
async fn claim_one(
    pool: &PgPool,
    config: &star_worker::WorkerConfig,
    job_id: i64,
) -> star_worker::ClaimedJob {
    let claimed = star_worker::claim(pool, star_worker::Queue::DelayedJobs, config)
        .await
        .expect("claim");
    let mut mine = None;
    for row in claimed {
        if row.id == job_id {
            mine = Some(row);
        } else {
            release(pool, &row).await;
        }
    }
    mine.expect("the job is claimed")
}

/// The pages of a course.
async fn course_pages(pool: &PgPool, course_id: i64) -> Vec<(i64, String, Option<String>)> {
    sqlx::query_as(
        "SELECT id, title, body FROM pages
          WHERE course_id = $1 AND workflow_state <> 'deleted'
          ORDER BY id",
    )
    .bind(course_id)
    .fetch_all(pool)
    .await
    .expect("read the pages")
}

/// The assignments of a course.
async fn course_assignments(
    pool: &PgPool,
    course_id: i64,
) -> Vec<(i64, String, Option<String>, Option<f64>)> {
    sqlx::query_as(
        "SELECT id, title, description, points_possible::float8 FROM assignments
          WHERE course_id = $1
          ORDER BY id",
    )
    .bind(course_id)
    .fetch_all(pool)
    .await
    .expect("read the assignments")
}

/// The files of a course, with the digest of their bytes.
async fn course_files(
    pool: &PgPool,
    course_id: i64,
) -> Vec<(i64, String, Option<String>, Option<String>)> {
    sqlx::query_as(
        "SELECT id, display_name, storage_key, md5 FROM files
          WHERE course_id = $1 AND workflow_state <> 'deleted'
          ORDER BY id",
    )
    .bind(course_id)
    .fetch_all(pool)
    .await
    .expect("read the files")
}

/// The state of a migration row.
async fn migration_state(pool: &PgPool, migration_id: i64) -> String {
    sqlx::query_scalar("SELECT workflow_state FROM content_migrations WHERE id = $1")
        .bind(migration_id)
        .fetch_one(pool)
        .await
        .expect("read the migration row")
}

/// The request that queues the export of a course.
async fn request_export(server: &TestServer, teacher: i64, course: i64) -> (u16, Value) {
    let resp = server
        .post(&format!("/courses/{course}/content_exports"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "export_type": "common_cartridge" }))
        .await;
    let status = resp.status_code().as_u16();
    (status, resp.json::<Value>())
}

/// The request that queues the copy of a course into another course.
async fn request_copy(
    server: &TestServer,
    teacher: i64,
    target_course: i64,
    source_course: i64,
    export_id: i64,
) -> (u16, Value) {
    let resp = server
        .post(&format!("/courses/{target_course}/content_migrations"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({
            "migration_type": "course_copy_importer",
            "settings": {
                "source_course_id": source_course,
                "source_export_id": export_id
            }
        }))
        .await;
    let status = resp.status_code().as_u16();
    (status, resp.json::<Value>())
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query(
        "DELETE FROM delayed_jobs WHERE user_id IN (SELECT id FROM users WHERE email LIKE $1)",
    )
    .bind(format!("{prefix}%@test.local"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM delayed_jobs WHERE handler LIKE '%ContentMigration#import_content%' \
         AND context_id IN (SELECT id FROM content_migrations WHERE course_id IN \
             (SELECT id FROM courses WHERE course_code LIKE $1))",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM content_migrations WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM content_exports WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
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
        "DELETE FROM pages WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM assignments WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM enrollments WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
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
}

// ---------------------------------------------------------------------------
// 0. The producer and the worker name the same job.
// ---------------------------------------------------------------------------

#[test]
fn the_producer_and_the_worker_name_the_same_job() {
    // The producer enqueues the tag (star-content) and the worker runs it
    // (star-worker); the two strings must not drift apart.
    assert_eq!(
        star_content::content_migrations::COURSE_COPY_JOB_TAG,
        star_worker::course_copy::CONTENT_MIGRATION_IMPORT_TAG
    );
}

// ---------------------------------------------------------------------------
// 1. The whole path: export -> copy -> the content and the bytes.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_teacher_imports_the_delivered_archive_into_a_second_course() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    let teacher = seed_user(&pool, &prefix, "CopyTeacher", "teacher").await;
    let stranger = seed_user(&pool, &prefix, "CopyStranger", "teacher").await;
    let source = seed_course(&pool, &prefix, "CopySource").await;
    let second = seed_course(&pool, &prefix, "CopyTarget").await;
    let other = seed_course(&pool, &prefix, "CopyOther").await;
    seed_enrollment(&pool, teacher, source, "teacher").await;
    seed_enrollment(&pool, teacher, second, "teacher").await;
    seed_enrollment(&pool, stranger, other, "teacher").await;
    let page_id = seed_page(
        &pool,
        source,
        "Welcome to the copied course",
        "<p>The body of the copied page.</p>",
    )
    .await;
    seed_page(&pool, source, "A second page", "<p>Another body.</p>").await;
    let assignment_id = seed_assignment(&pool, source, "The copied assignment").await;

    // --- the delivered archive ------------------------------------------------
    let (status, export) = request_export(&server, teacher, source).await;
    assert_eq!(status, 200, "body: {export}");
    let export_id = export["id"].as_i64().expect("an export id");
    let export_job_id = export_job(&pool, export_id)
        .await
        .expect("the export request queued a job");
    let config = worker_config("copy-worker");
    let claimed = run_worker_once(&pool, &config, star_jobs::CONTENT_EXPORT_JOB_TAG).await;
    assert!(
        claimed.iter().any(|job| job.id == export_job_id),
        "the worker claimed the export job"
    );

    let archive_file: Option<(i64, String)> = sqlx::query_as(
        "SELECT id, filename FROM files
          WHERE course_id = $1 AND filename LIKE 'course_%_export_%.zip'
          ORDER BY id",
    )
    .bind(source)
    .fetch_optional(&pool)
    .await
    .expect("the archive of the export");
    let (archive_file_id, archive_name) = archive_file.expect("the export wrote an archive");

    // The bytes of the archive, read through the authorized path.
    let resp = server
        .get(&format!("/files/{archive_file_id}/download"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let archive_bytes = resp.as_bytes().to_vec();
    let entries = star_worker::zip::read_archive(&archive_bytes).expect("the archive reads back");
    // The manifest, a file per page and the course content.
    assert_eq!(
        entries.len(),
        4,
        "the archive holds the manifest, the pages and the content"
    );
    let page = star_worker::zip::entry_bytes(&entries, &format!("wiki_content/{page_id}.html"))
        .expect("the archive holds the page");
    assert!(
        String::from_utf8_lossy(page).contains("The body of the copied page."),
        "the page body is in the archive"
    );
    let content = star_worker::zip::entry_bytes(&entries, "course_content.json")
        .expect("the archive holds the course content");
    assert!(
        String::from_utf8_lossy(content).contains("The copied assignment"),
        "the assignment is in the archive"
    );
    assert!(
        String::from_utf8_lossy(content).contains(&assignment_id.to_string()),
        "the assignment id is in the archive"
    );

    // --- the copy request queues a job ---------------------------------------
    let (status, copy) = request_copy(&server, teacher, second, source, export_id).await;
    assert_eq!(status, 200, "body: {copy}");
    assert_eq!(copy["migration_type"], "course_copy_importer");
    assert_eq!(copy["workflow_state"], "running");
    let migration_id = copy["id"].as_i64().expect("a migration id");

    let job = copy_job(&pool, migration_id)
        .await
        .expect("the copy request queued a job");
    assert_eq!(job.1, star_content::content_migrations::COURSE_COPY_JOB_TAG);
    assert_eq!(job.3, "queued");

    // --- the worker imports it ------------------------------------------------
    let claimed = run_worker_once(
        &pool,
        &config,
        star_content::content_migrations::COURSE_COPY_JOB_TAG,
    )
    .await;
    assert!(
        claimed.iter().any(|claimed_job| claimed_job.id == job.0),
        "the worker claimed the copy job"
    );
    assert_eq!(
        migration_state(&pool, migration_id).await,
        "imported",
        "Canvas marks the copy imported"
    );

    // --- the content is in the second course ----------------------------------
    let pages = course_pages(&pool, second).await;
    assert_eq!(pages.len(), 2, "both pages are copied: {pages:?}");
    assert!(
        pages
            .iter()
            .any(|(_, title, body)| title == "Welcome to the copied course"
                && body.as_deref() == Some("<p>The body of the copied page.</p>")),
        "the body of the page is the byte the archive carried: {pages:?}"
    );
    assert!(
        pages.iter().any(|(_, title, _)| title == "A second page"),
        "the second page is copied: {pages:?}"
    );

    let assignments = course_assignments(&pool, second).await;
    assert_eq!(
        assignments.len(),
        1,
        "the assignment is copied: {assignments:?}"
    );
    assert_eq!(assignments[0].1, "The copied assignment");
    assert_eq!(assignments[0].3, Some(10.0));

    // --- the bytes are in the second course -----------------------------------
    let files = course_files(&pool, second).await;
    // The four files of the archive and the archive itself.
    assert_eq!(
        files.len(),
        5,
        "every file of the archive is copied: {files:?}"
    );
    assert!(
        files.iter().any(|(_, name, _, _)| name == &archive_name),
        "the archive itself is in the second course: {files:?}"
    );

    for entry in &entries {
        let copied = files
            .iter()
            .find(|(_, name, _, _)| name.as_str() == entry.name.as_str());
        let (file_id, _, _, digest) = copied.unwrap_or_else(|| {
            panic!(
                "the archive file {} is not in the second course",
                entry.name
            )
        });
        // The digest of the copied file is the digest of the archive's bytes.
        assert_eq!(
            digest.as_deref(),
            Some(star_storage::md5_hex(&entry.bytes).as_str()),
            "the digest of {} is the digest of the archive's bytes",
            entry.name
        );
        // And the bytes themselves come back through the authorized path.
        let resp = server
            .get(&format!("/files/{file_id}/download"))
            .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
            .await;
        assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
        assert_eq!(
            resp.as_bytes(),
            entry.bytes.as_slice(),
            "the bytes of {} are the bytes of the archive",
            entry.name
        );
    }

    // The archive of the second course is byte for byte the delivered one.
    let copied_archive = files
        .iter()
        .find(|(_, name, _, _)| name.as_str() == archive_name.as_str())
        .expect("the archive is copied");
    let resp = server
        .get(&format!("/files/{}/download", copied_archive.0))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(
        resp.as_bytes(),
        archive_bytes.as_slice(),
        "the copied archive is byte for byte the delivered archive"
    );

    // --- an unrelated tenant sees nothing -------------------------------------
    let resp = server
        .get(&format!("/courses/{second}/files"))
        .add_header(axum::http::header::AUTHORIZATION, auth(stranger, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "the file list is closed as well");

    let resp = server
        .get(&format!("/courses/{second}/pages"))
        .add_header(axum::http::header::AUTHORIZATION, auth(stranger, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "the page list is closed as well");

    for (file_id, name, _, _) in &files {
        let resp = server
            .get(&format!("/files/{file_id}/download"))
            .add_header(axum::http::header::AUTHORIZATION, auth(stranger, "teacher"))
            .await;
        assert_eq!(
            resp.status_code(),
            403,
            "a teacher of another course may not download {name}"
        );
    }

    // The other tenant's own course is untouched.
    let other_files = course_files(&pool, other).await;
    assert!(other_files.is_empty(), "the other tenant has no files");
    let other_pages = course_pages(&pool, other).await;
    assert!(other_pages.is_empty(), "the other tenant has no pages");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 2. The same job delivered twice.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_repeated_delivery_of_the_copy_does_not_duplicate_anything() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    let teacher = seed_user(&pool, &prefix, "TwiceTeacher", "teacher").await;
    let source = seed_course(&pool, &prefix, "TwiceSource").await;
    let second = seed_course(&pool, &prefix, "TwiceTarget").await;
    seed_enrollment(&pool, teacher, source, "teacher").await;
    seed_enrollment(&pool, teacher, second, "teacher").await;
    seed_page(&pool, source, "Twice page", "<p>twice</p>").await;
    seed_assignment(&pool, source, "Twice assignment").await;

    let (_, export) = request_export(&server, teacher, source).await;
    let export_id = export["id"].as_i64().expect("an export id");
    let config = worker_config("twice-worker");
    run_worker_once(&pool, &config, star_jobs::CONTENT_EXPORT_JOB_TAG).await;

    let (_, copy) = request_copy(&server, teacher, second, source, export_id).await;
    let migration_id = copy["id"].as_i64().expect("a migration id");
    let job = copy_job(&pool, migration_id).await.expect("a job row");

    // The worker runs the job and finishes it.
    let row = claim_one(&pool, &config, job.0).await;
    let outcome = star_worker::run_job(&pool, &row).await;
    star_worker::finish(&pool, &row, outcome, &config)
        .await
        .expect("finish");

    let pages_after_first = course_pages(&pool, second).await.len();
    let assignments_after_first = course_assignments(&pool, second).await.len();
    let files_after_first = course_files(&pool, second).await.len();

    // The same job, delivered again, changes nothing.
    let outcome = star_worker::run_job(&pool, &row).await;
    star_worker::finish(&pool, &row, outcome, &config)
        .await
        .expect("finish the duplicate");

    assert_eq!(
        course_pages(&pool, second).await.len(),
        pages_after_first,
        "no second page"
    );
    assert_eq!(
        course_assignments(&pool, second).await.len(),
        assignments_after_first,
        "no second assignment"
    );
    assert_eq!(
        course_files(&pool, second).await.len(),
        files_after_first,
        "no second file"
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 3. The copy is interrupted and retried.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_interrupted_copy_is_retried_without_a_second_page_or_file() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    let teacher = seed_user(&pool, &prefix, "KillTeacher", "teacher").await;
    let source = seed_course(&pool, &prefix, "KillSource").await;
    let second = seed_course(&pool, &prefix, "KillTarget").await;
    seed_enrollment(&pool, teacher, source, "teacher").await;
    seed_enrollment(&pool, teacher, second, "teacher").await;
    seed_page(&pool, source, "Kill page one", "<p>one</p>").await;
    seed_page(&pool, source, "Kill page two", "<p>two</p>").await;
    seed_assignment(&pool, source, "Kill assignment").await;

    let (_, export) = request_export(&server, teacher, source).await;
    let export_id = export["id"].as_i64().expect("an export id");
    let config = worker_config("kill-worker");
    run_worker_once(&pool, &config, star_jobs::CONTENT_EXPORT_JOB_TAG).await;

    let (_, copy) = request_copy(&server, teacher, second, source, export_id).await;
    let migration_id = copy["id"].as_i64().expect("a migration id");
    let job = copy_job(&pool, migration_id).await.expect("a job row");

    let row = claim_one(&pool, &config, job.0).await;

    // The copy is interrupted: the handler's future is dropped in the middle
    // of it. The pause between two items makes the interruption land between
    // two committed items.
    std::env::set_var("STAR_COURSE_COPY_ITEM_PAUSE_MS", "200");
    let interrupted = tokio::time::timeout(
        Duration::from_millis(350),
        star_worker::run_job(&pool, &row),
    )
    .await;
    std::env::remove_var("STAR_COURSE_COPY_ITEM_PAUSE_MS");
    assert!(
        interrupted.is_err(),
        "the copy was interrupted before it finished"
    );
    assert_ne!(
        migration_state(&pool, migration_id).await,
        "imported",
        "an interrupted copy is not imported"
    );

    let pages_after_kill = course_pages(&pool, second).await.len();
    assert!(
        pages_after_kill < 2,
        "the interrupted copy left a prefix, not the whole copy: {pages_after_kill}"
    );

    // The retry runs the same handler.
    let outcome = star_worker::run_job(&pool, &row).await;
    star_worker::finish(&pool, &row, outcome, &config)
        .await
        .expect("finish");

    assert_eq!(
        migration_state(&pool, migration_id).await,
        "imported",
        "the retry finishes the copy"
    );

    // Every effect happened exactly once.
    let pages = course_pages(&pool, second).await;
    assert_eq!(pages.len(), 2, "two pages, not three: {pages:?}");
    let assignments = course_assignments(&pool, second).await;
    assert_eq!(assignments.len(), 1, "one assignment: {assignments:?}");
    let files = course_files(&pool, second).await;
    assert_eq!(
        files.len(),
        5,
        "the manifest, the two pages, the content and the archive: {files:?}"
    );

    cleanup(&pool, &prefix).await;
}
