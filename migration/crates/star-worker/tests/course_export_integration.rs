//! Integration tests for the course content export — the job-backed workflow.
//!
//! The slice this file proves: a request queues a **real** job, the worker
//! runs it, the run produces an **archive** that is downloadable through the
//! authorized path, and the terminal state of the export is the one Canvas
//! reports.
//!
//! Pinned behavior (each test names the property it proves):
//! - `a_request_queues_a_job_and_the_worker_produces_a_downloadable_archive`
//!   — the request queues a job, the worker produces the archive, an
//!   authorized download opens it and it *contains* the course's content, and
//!   an unrelated tenant may not see or download it.
//! - `two_competing_workers_produce_one_archive` — two workers, one job: the
//!   second claim gets nothing and the effect happens once.
//! - `a_job_claimed_by_a_killed_worker_is_recovered_after_the_lease` — the job
//!   of a worker that died is picked up again when its claim expires.
//! - `a_failing_export_stops_at_its_limit_and_is_kept_for_inspection` — the
//!   job uses up its attempts and the failed row is kept (Canvas keeps every
//!   failure that is not a `RecordNotFound`).
//! - `a_job_whose_export_is_gone_is_destroyed` — Canvas destroys the job row
//!   when the record it works on is gone (`on_max_failures`).
//! - `an_interrupted_export_is_retried_without_a_second_artifact` — a run
//!   that died half way leaves one artifact, not two.
//! - `a_repeated_request_does_not_duplicate_the_archive` — the effect of one
//!   export stays one archive.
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
        "cexpw-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

/// The directory the store writes into. The store is a process-wide
/// singleton, so every test in this binary uses the same one.
fn storage_dir() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("star-worker-export-{}", std::process::id()))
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

    // The export routes and the file routes live in the same app, the way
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
fn worker_config(name: &str) -> star_worker::WorkerConfig {
    star_worker::WorkerConfig {
        worker_name: name.to_string(),
        lease: Duration::from_secs(1),
        ..star_worker::WorkerConfig::default()
    }
}

/// Give a claimed row back: this test does not run another suite's work.
///
/// The suites of a shard share one database, so a claim can take a row that
/// another suite seeded. The row is released exactly as it was found.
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

/// Run the export jobs of the port's queue once.
///
/// Only the export jobs of this slice are run; a row of another suite is
/// released again.
async fn run_worker_once(
    pool: &PgPool,
    config: &star_worker::WorkerConfig,
) -> Vec<star_worker::ClaimedJob> {
    let claimed = star_worker::claim(pool, star_worker::Queue::DelayedJobs, config)
        .await
        .expect("claim jobs");
    let mut mine = Vec::new();
    for job in claimed {
        if job.tag.as_deref() == Some(star_jobs::CONTENT_EXPORT_JOB_TAG) {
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

/// The job row of an export.
async fn export_job(
    pool: &PgPool,
    export_id: i64,
) -> Option<(
    i64,
    String,
    Option<String>,
    String,
    Option<String>,
    Option<i64>,
)> {
    sqlx::query_as(
        "SELECT id, tag, handler, workflow_state, context_type, context_id
           FROM delayed_jobs
          WHERE tag = 'ContentExport#export' AND handler LIKE $1
          ORDER BY id DESC
          LIMIT 1",
    )
    .bind(format!("%\"export_id\":{export_id}%"))
    .fetch_optional(pool)
    .await
    .expect("read the job row")
}

/// The archive rows of one export — the observable effect.
async fn artifact_files(pool: &PgPool, course_id: i64) -> Vec<(i64, String, Option<String>, i64)> {
    sqlx::query_as(
        "SELECT id, filename, storage_key, size FROM files
          WHERE course_id = $1 AND filename LIKE 'course_%_export_%.zip'
          ORDER BY id",
    )
    .bind(course_id)
    .fetch_all(pool)
    .await
    .expect("read the artifact rows")
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    // The queue rows of this test's exports. The rows carry the user they
    // were enqueued for, so they are found even when the course they belong
    // to is gone — the failed-export test removes its course on purpose.
    let _ = sqlx::query(
        "DELETE FROM delayed_jobs WHERE user_id IN (SELECT id FROM users WHERE email LIKE $1)",
    )
    .bind(format!("{prefix}%@test.local"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM delayed_jobs WHERE handler LIKE '%ContentExport#export%' \
         AND context_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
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

/// The request that queues the export.
async fn request_export(
    server: &TestServer,
    teacher: i64,
    course: i64,
) -> (axum::http::StatusCode, Value) {
    let resp = server
        .post(&format!("/courses/{course}/content_exports"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "export_type": "common_cartridge" }))
        .await;
    let status = resp.status_code();
    let body = resp.json::<Value>();
    (status, body)
}

/// The state of an export row.
async fn export_state(pool: &PgPool, export_id: i64) -> (String, i32, Option<Value>) {
    sqlx::query_as("SELECT workflow_state, progress, settings FROM content_exports WHERE id = $1")
        .bind(export_id)
        .fetch_one(pool)
        .await
        .expect("read the export row")
}

// ---------------------------------------------------------------------------
// 1. The whole path: request -> queue -> run -> archive -> download.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_request_queues_a_job_and_the_worker_produces_a_downloadable_archive() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    let teacher = seed_user(&pool, &prefix, "ExportTeacher", "teacher").await;
    let stranger = seed_user(&pool, &prefix, "OtherTenant", "teacher").await;
    let course = seed_course(&pool, &prefix, "ExportCourse").await;
    let other_course = seed_course(&pool, &prefix, "OtherCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, stranger, other_course, "teacher").await;
    let page_id = seed_page(
        &pool,
        course,
        "Welcome to the export course",
        "<p>The body of the exported page.</p>",
    )
    .await;
    let assignment_id = seed_assignment(&pool, course, "The exported assignment").await;

    // --- the request queues a job ------------------------------------------------
    let (status, export) = request_export(&server, teacher, course).await;
    assert_eq!(status, 200, "body: {export}");
    assert_eq!(export["workflow_state"], "created");
    assert_eq!(export["export_type"], "common_cartridge");
    assert_eq!(export["course_id"], course);
    let export_id = export["id"].as_i64().expect("an export id");

    let job = export_job(&pool, export_id)
        .await
        .expect("the request queued a job");
    assert_eq!(job.1, "ContentExport#export");
    assert!(job.2.as_deref().expect("the handler").contains("export_id"));
    assert_eq!(job.3, "queued");
    assert_eq!(job.4.as_deref(), Some("Course"));
    assert_eq!(job.5, Some(course));

    // --- the worker runs it ------------------------------------------------------
    let claimed = run_worker_once(&pool, &worker_config("export-worker")).await;
    assert!(
        claimed.iter().any(|claimed| claimed.id == job.0),
        "the worker claimed the export job"
    );

    let (state, progress, settings) = export_state(&pool, export_id).await;
    assert_eq!(state, "exported", "Canvas marks the export exported");
    assert_eq!(progress, 100, "Canvas sets the progress to 100");
    let artifact = settings
        .as_ref()
        .and_then(|value| value.get("artifact"))
        .expect("the export records its artifact");
    let file_id = artifact
        .get("file_id")
        .and_then(Value::as_i64)
        .expect("the artifact is a file");

    // The artifact carries the operational facts of the run: the queue age,
    // the attempts, the artifact id and the tenant context.
    assert!(
        artifact
            .get("queue_age_seconds")
            .and_then(Value::as_i64)
            .is_some(),
        "the artifact records the queue age: {artifact}"
    );
    assert_eq!(artifact.get("attempts").and_then(Value::as_i64), Some(0));
    assert_eq!(
        artifact.get("file_id").and_then(Value::as_i64),
        Some(file_id)
    );
    assert_eq!(
        artifact.get("context_type").and_then(Value::as_str),
        Some("Course")
    );
    assert_eq!(
        artifact.get("context_id").and_then(Value::as_i64),
        Some(course)
    );
    assert_eq!(artifact.get("job_id").and_then(Value::as_i64), Some(job.0));

    // --- the archive exists and holds the course's content -----------------------
    let files = artifact_files(&pool, course).await;
    assert_eq!(files.len(), 1, "one archive for one export: {files:?}");
    assert_eq!(files[0].0, file_id);
    assert!(files[0].2.is_some(), "the file row points at the bytes");

    // --- the authorized download opens it and it contains the content ------------
    let resp = server
        .get(&format!("/files/{file_id}/download"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(
        resp.headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/zip")
    );
    let bytes = resp.as_bytes().to_vec();

    let entries = star_worker::zip::read_archive(&bytes).expect("the download is a zip");
    let manifest = star_worker::zip::entry_bytes(&entries, "imsmanifest.xml")
        .expect("the archive holds the cartridge manifest");
    let manifest = String::from_utf8_lossy(manifest);
    assert!(
        manifest.contains("ExportCourse"),
        "the manifest names the course: {manifest}"
    );
    assert!(
        manifest.contains("Welcome to the export course"),
        "the manifest lists the page: {manifest}"
    );
    let page = star_worker::zip::entry_bytes(&entries, &format!("wiki_content/{page_id}.html"))
        .expect("the archive holds the page");
    assert!(
        String::from_utf8_lossy(page).contains("The body of the exported page."),
        "the page body is in the archive"
    );
    let content = star_worker::zip::entry_bytes(&entries, "course_content.json")
        .expect("the archive holds the course content");
    let content = String::from_utf8_lossy(content);
    assert!(
        content.contains("The exported assignment"),
        "the assignment is in the archive: {content}"
    );
    assert!(
        content.contains(&assignment_id.to_string()),
        "the assignment id is in the archive"
    );

    // --- an unrelated tenant may not download it ---------------------------------
    let resp = server
        .get(&format!("/files/{file_id}/download"))
        .add_header(axum::http::header::AUTHORIZATION, auth(stranger, "teacher"))
        .await;
    assert_eq!(
        resp.status_code(),
        403,
        "a teacher of another course may not download the archive: {}",
        resp.text()
    );

    // --- and may not see it ------------------------------------------------------
    let resp = server
        .get(&format!("/courses/{course}/files"))
        .add_header(axum::http::header::AUTHORIZATION, auth(stranger, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "the file list is closed as well");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 2. Two competing workers.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn two_competing_workers_produce_one_archive() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    let teacher = seed_user(&pool, &prefix, "RaceTeacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "RaceCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_page(&pool, course, "Race page", "<p>race</p>").await;

    let (_, export) = request_export(&server, teacher, course).await;
    let export_id = export["id"].as_i64().expect("an export id");
    let job = export_job(&pool, export_id).await.expect("a job row");

    let worker_a = worker_config("worker-a");
    let worker_b = worker_config("worker-b");

    // The first worker takes the row; the second one gets nothing, because the
    // claim is `FOR UPDATE SKIP LOCKED`.
    let first = star_worker::claim(&pool, star_worker::Queue::DelayedJobs, &worker_a)
        .await
        .expect("worker a claims");
    let second = star_worker::claim(&pool, star_worker::Queue::DelayedJobs, &worker_b)
        .await
        .expect("worker b claims");
    assert!(first.iter().any(|claimed| claimed.id == job.0));
    assert!(
        !second.iter().any(|claimed| claimed.id == job.0),
        "the second worker does not get the same row: {second:?}"
    );

    // Worker A runs it. The rows of another suite are given back.
    for other in first.iter().filter(|claimed| claimed.id != job.0) {
        release(&pool, other).await;
    }
    let claimed = first
        .into_iter()
        .find(|claimed| claimed.id == job.0)
        .expect("the row");
    let outcome = star_worker::run_job(&pool, &claimed).await;
    star_worker::finish(&pool, &claimed, outcome, &worker_a)
        .await
        .expect("finish");

    // A duplicate delivery of the same work must not produce a second archive.
    let outcome = star_worker::run_job(&pool, &claimed).await;
    star_worker::finish(&pool, &claimed, outcome, &worker_a)
        .await
        .expect("finish the duplicate");

    let files = artifact_files(&pool, course).await;
    assert_eq!(files.len(), 1, "two workers, one archive: {files:?}");

    let (state, progress, _) = export_state(&pool, export_id).await;
    assert_eq!(state, "exported");
    assert_eq!(progress, 100);

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 3. The worker dies after the claim.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_job_claimed_by_a_killed_worker_is_recovered_after_the_lease() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    let teacher = seed_user(&pool, &prefix, "DeadTeacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "DeadCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_page(&pool, course, "Recovered page", "<p>recovered</p>").await;

    let (_, export) = request_export(&server, teacher, course).await;
    let export_id = export["id"].as_i64().expect("an export id");
    let job = export_job(&pool, export_id).await.expect("a job row");

    // The worker claims the row and dies: the row stays locked.
    let dead = worker_config("dead-worker");
    let claimed = star_worker::claim(&pool, star_worker::Queue::DelayedJobs, &dead)
        .await
        .expect("the dead worker claims");
    let _claimed = claimed
        .iter()
        .find(|claimed| claimed.id == job.0)
        .expect("the row");
    let locked_by: Option<String> =
        sqlx::query_scalar("SELECT locked_by FROM delayed_jobs WHERE id = $1")
            .bind(job.0)
            .fetch_one(&pool)
            .await
            .expect("read the lock");
    assert_eq!(locked_by.as_deref(), Some("dead-worker"));

    // While the claim is alive, no other worker takes the row.
    let other = worker_config("live-worker");
    let taken = star_worker::claim(&pool, star_worker::Queue::DelayedJobs, &other)
        .await
        .expect("the live worker claims");
    assert!(
        !taken.iter().any(|claimed| claimed.id == job.0),
        "a live claim is not taken over"
    );

    // After the lease the row is recovered.
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    let taken = star_worker::claim(&pool, star_worker::Queue::DelayedJobs, &other)
        .await
        .expect("the live worker claims again");
    for other_row in taken.iter().filter(|claimed| claimed.id != job.0) {
        release(&pool, other_row).await;
    }
    let row = taken
        .into_iter()
        .find(|claimed| claimed.id == job.0)
        .expect("the expired claim is recovered");

    let outcome = star_worker::run_job(&pool, &row).await;
    star_worker::finish(&pool, &row, outcome, &other)
        .await
        .expect("finish");

    let (state, _, _) = export_state(&pool, export_id).await;
    assert_eq!(state, "exported", "the recovered job produced the archive");
    let files = artifact_files(&pool, course).await;
    assert_eq!(files.len(), 1, "the recovery leaves one archive: {files:?}");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 4. The job runs out of attempts.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_failing_export_stops_at_its_limit_and_is_kept_for_inspection() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    let teacher = seed_user(&pool, &prefix, "FailTeacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "FailCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let (_, export) = request_export(&server, teacher, course).await;
    let export_id = export["id"].as_i64().expect("an export id");
    let job = export_job(&pool, export_id).await.expect("a job row");

    // The course is gone, so the export can never succeed. The export row
    // itself stays: the worker finds it and fails the work.
    sqlx::query("UPDATE content_exports SET course_id = NULL WHERE id = $1")
        .bind(export_id)
        .execute(&pool)
        .await
        .expect("detach the export from its course");
    sqlx::query("DELETE FROM courses WHERE id = $1")
        .bind(course)
        .execute(&pool)
        .await
        .expect("remove the course");

    let config = worker_config("failing-worker");
    run_worker_once(&pool, &config).await;

    // The job used up its attempts and the failed row is kept for inspection.
    let row: (
        String,
        i32,
        Option<String>,
        Option<chrono::DateTime<chrono::Utc>>,
    ) = sqlx::query_as(
        "SELECT workflow_state, attempts, last_error, failed_at::timestamptz FROM delayed_jobs WHERE id = $1",
    )
    .bind(job.0)
    .fetch_one(&pool)
    .await
    .expect("the job row is kept");
    assert_eq!(row.0, "failed");
    assert_eq!(row.1, 1, "Canvas' export job runs once (max_attempts: 1)");
    assert!(row.3.is_some(), "the failed row carries failed_at");
    let error = row.2.expect("the failure is recorded");
    assert!(
        error.contains(&format!("course {course}")),
        "the error names the course: {error}"
    );

    // The export row is marked failed, like Canvas' `mark_failed`.
    let (state, _, _) = export_state(&pool, export_id).await;
    assert_eq!(state, "failed");

    // Nothing was archived.
    let files = artifact_files(&pool, course).await;
    assert!(files.is_empty(), "a failed export leaves no archive");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 5. The record the job works on is gone: Canvas destroys the row.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_job_whose_export_is_gone_is_destroyed() {
    let Some((_server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    // A job for an export that does not exist.
    let job = star_jobs::enqueue_content_export(&pool, None, 424_242, 987_654)
        .await
        .expect("enqueue");

    let config = worker_config("discarding-worker");
    let claimed = star_worker::claim(&pool, star_worker::Queue::DelayedJobs, &config)
        .await
        .expect("claim");
    let row = claimed
        .into_iter()
        .find(|claimed| claimed.id == job.id)
        .expect("the row");
    let outcome = star_worker::run_job(&pool, &row).await;
    star_worker::finish(&pool, &row, outcome, &config)
        .await
        .expect("finish");

    // Canvas destroys the row (`on_max_failures`), it does not keep it.
    let left: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT workflow_state, last_error FROM delayed_jobs WHERE id = $1")
            .bind(job.id)
            .fetch_optional(&pool)
            .await
            .expect("read the job row");
    assert!(
        left.is_none(),
        "the job row is destroyed, not kept for inspection: {left:?}"
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 6. The run was interrupted half way.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_interrupted_export_is_retried_without_a_second_artifact() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    let teacher = seed_user(&pool, &prefix, "InterruptedTeacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "InterruptedCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_page(&pool, course, "Interrupted page", "<p>interrupted</p>").await;

    let (_, export) = request_export(&server, teacher, course).await;
    let export_id = export["id"].as_i64().expect("an export id");
    let job = export_job(&pool, export_id).await.expect("a job row");

    // The interrupted run left the file row behind but never stored the bytes.
    let filename = format!("course_{course}_export_{export_id}.zip");
    sqlx::query(
        "INSERT INTO files (course_id, uploader_id, filename, display_name, content_type,
                            size, folder, file_state, context_type, context_id)
         VALUES ($1, $2, $3, $3, 'application/zip', 0, 'unfiled', 'available', 'Course', $1)",
    )
    .bind(course)
    .bind(teacher)
    .bind(&filename)
    .execute(&pool)
    .await
    .expect("leave the interrupted file row");

    let config = worker_config("interrupted-worker");
    run_worker_once(&pool, &config).await;

    let files = artifact_files(&pool, course).await;
    assert_eq!(
        files.len(),
        1,
        "the retry reuses the file row of the interrupted run: {files:?}"
    );
    assert!(files[0].2.is_some(), "the bytes are stored now");

    let (state, progress, _) = export_state(&pool, export_id).await;
    assert_eq!(state, "exported");
    assert_eq!(progress, 100);

    let job_left: Option<(String,)> =
        sqlx::query_as("SELECT workflow_state FROM delayed_jobs WHERE id = $1")
            .bind(job.0)
            .fetch_optional(&pool)
            .await
            .expect("read the job row");
    // Canvas destroys the queue row when the work ran: the row is the
    // pending-work record, not a history.
    assert!(
        job_left.is_none(),
        "the queue row is gone once the work ran: {job_left:?}"
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 7. The request is repeated.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_repeated_request_does_not_duplicate_the_archive() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    let teacher = seed_user(&pool, &prefix, "RepeatTeacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "RepeatCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_page(&pool, course, "Repeat page", "<p>repeat</p>").await;

    // Canvas creates a new export for every request
    // (`content_exports_api_controller.rb:158`), so the request is not
    // deduplicated — but the effect of one export stays one archive.
    let (status, first) = request_export(&server, teacher, course).await;
    assert_eq!(status, 200);
    let (status, second) = request_export(&server, teacher, course).await;
    assert_eq!(status, 200);
    let first_id = first["id"].as_i64().expect("an export id");
    let second_id = second["id"].as_i64().expect("an export id");
    assert_ne!(first_id, second_id);

    // Two exports, two jobs.
    assert!(export_job(&pool, first_id).await.is_some());
    assert!(export_job(&pool, second_id).await.is_some());

    let config = worker_config("repeat-worker");
    run_worker_once(&pool, &config).await;

    // One archive per export.
    let files = artifact_files(&pool, course).await;
    assert_eq!(files.len(), 2, "one archive per export: {files:?}");
    for export_id in [first_id, second_id] {
        let (_, _, settings) = export_state(&pool, export_id).await;
        let artifact = settings
            .as_ref()
            .and_then(|value| value.get("artifact"))
            .expect("the export records its artifact");
        assert!(artifact.get("file_id").and_then(Value::as_i64).is_some());
    }

    // Running the work again changes nothing.
    run_worker_once(&pool, &config).await;
    let files_again = artifact_files(&pool, course).await;
    assert_eq!(
        files_again.len(),
        2,
        "a repeated run does not duplicate the archive: {files_again:?}"
    );

    cleanup(&pool, &prefix).await;
}
