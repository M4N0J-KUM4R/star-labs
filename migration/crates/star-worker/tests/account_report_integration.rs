//! Integration tests for the account report job — the job-backed workflow.
//!
//! The slice this file proves: a request queues a **real** job, the worker
//! runs it, the run produces a **report** — the CSV with the report's rows,
//! the attachment that holds it and the notification that tells the user —
//! and the terminal state of the report is the one Canvas reports.
//!
//! Pinned behavior (each test names the property it proves):
//! - `a_request_queues_a_job_and_the_worker_produces_the_report` — the request
//!   queues a job with Canvas' tag and strand, the worker produces the CSV
//!   with the report's rows, the report is `complete` and the user is told.
//! - `two_competing_workers_produce_one_report` — two workers, one job: the
//!   second claim gets nothing and the effect happens once.
//! - `an_interrupted_report_is_retried_without_a_second_file` — a run that
//!   died half way leaves one file, not two.
//! - `a_report_the_port_cannot_build_fails_the_report` — a report type the
//!   port has no builder for fails the report the way Canvas fails a report
//!   it cannot build, and tells the user.
//! - `a_report_that_was_aborted_is_not_generated` — an aborted report keeps
//!   its state, is not generated, and the user is told.
//!
//! Skipped cleanly when DATABASE_URL is not set. Run with:
//! DATABASE_URL=postgres://... cargo test -p star-worker

use std::time::Duration;

use axum_test::TestServer;
use serde_json::Value;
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
        "arepw-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

/// The directory the store writes into. The store is a process-wide
/// singleton, so every test in this binary uses the same one.
fn storage_dir() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("star-worker-report-{}", std::process::id()))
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

    // The report routes live in their own crate, the way `star-http` merges
    // them.
    let app = star_account_reports::router().with_state(state);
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

/// A root account — the report's account and, with it, the report's strand.
async fn seed_root_account(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO accounts (name, workflow_state, default_time_zone)
         VALUES ($1, 'active', 'UTC') RETURNING id",
    )
    .bind(format!("{prefix}-{name}"))
    .fetch_one(pool)
    .await
    .expect("seed account")
}

/// A course of the account, the way Canvas records it: the course belongs to
/// the account and carries the root account.
async fn seed_course(
    pool: &PgPool,
    prefix: &str,
    account_id: i64,
    name: &str,
    is_public: bool,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO courses (name, course_code, account_id, root_account_id, workflow_state, is_public)
         VALUES ($1, $2, $3, $3, 'available', $4) RETURNING id",
    )
    .bind(name)
    .bind(format!("{prefix}-{name}"))
    .bind(account_id)
    .bind(is_public)
    .fetch_one(pool)
    .await
    .expect("seed course")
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
        "UPDATE jobs
            SET locked_at = NULL, locked_by = NULL, workflow_state = 'queued', updated_at = now()
          WHERE id = $1",
    )
    .bind(job.id)
    .execute(pool)
    .await;
}

/// Claim the report job of one report.
///
/// Only the job of `report_id` is run; every other row the claim brought is
/// released again, so a test never runs another test's work.
async fn claim_report_job(
    pool: &PgPool,
    config: &star_worker::WorkerConfig,
    report_id: i64,
) -> Option<star_worker::ClaimedJob> {
    let claimed = star_worker::claim(pool, star_worker::Queue::Jobs, config)
        .await
        .expect("claim jobs");
    let mut mine = None;
    for job in claimed {
        let is_this_report = job.tag.as_deref() == Some(star_jobs::ACCOUNT_REPORT_JOB_TAG)
            && job.context_id == Some(report_id);
        if is_this_report && mine.is_none() {
            mine = Some(job);
        } else {
            release(pool, &job).await;
        }
    }
    mine
}

/// Run the report job of one report once.
async fn run_worker_once(
    pool: &PgPool,
    config: &star_worker::WorkerConfig,
    report_id: i64,
) -> Vec<i64> {
    let Some(job) = claim_report_job(pool, config, report_id).await else {
        return Vec::new();
    };
    let id = job.id;
    let outcome = star_worker::run_job(pool, &job).await;
    star_worker::finish(pool, &job, outcome, config)
        .await
        .expect("finish job");
    vec![id]
}

/// The job row of a report.
async fn report_job(
    pool: &PgPool,
    report_id: i64,
) -> Option<(i64, String, Option<String>, i32, i32)> {
    sqlx::query_as(
        "SELECT id, tag, strand, priority, max_attempts
           FROM jobs
          WHERE tag = $1 AND context_type = 'AccountReport' AND context_id = $2
          ORDER BY id DESC
          LIMIT 1",
    )
    .bind(star_jobs::ACCOUNT_REPORT_JOB_TAG)
    .bind(report_id)
    .fetch_optional(pool)
    .await
    .expect("read the job row")
}

/// Ask for a report.
async fn request_report(
    server: &TestServer,
    admin: i64,
    account_id: i64,
    report_type: &str,
) -> (axum::http::StatusCode, Value) {
    let resp = server
        .post(&format!("/accounts/{account_id}/reports/{report_type}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    let status = resp.status_code();
    let body = resp.json::<Value>();
    (status, body)
}

/// The state of a report row.
async fn report_state(pool: &PgPool, report_id: i64) -> (String, i32, Option<i64>, Option<String>) {
    sqlx::query_as(
        "SELECT workflow_state, progress, attachment_id, message
           FROM account_reports WHERE id = $1",
    )
    .bind(report_id)
    .fetch_one(pool)
    .await
    .expect("read the report row")
}

/// The attachment rows of a report — the observable effect.
async fn report_attachments(
    pool: &PgPool,
    account_id: i64,
) -> Vec<(i64, String, Option<String>, i64)> {
    sqlx::query_as(
        "SELECT id, filename, storage_key, size FROM attachments
          WHERE context_type = 'Account' AND context_id = $1
          ORDER BY id",
    )
    .bind(account_id)
    .fetch_all(pool)
    .await
    .expect("read the attachment rows")
}

/// The notifications the report sent to the user.
async fn report_notifications(pool: &PgPool, user_id: i64) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT subject, body FROM notifications
          WHERE user_id = $1 ORDER BY id",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .expect("read the notifications")
}

/// The bytes of the report's file.
async fn report_bytes(attachment_id: i64, filename: &str) -> Vec<u8> {
    let store = star_storage::global_store().expect("the byte store");
    let key = store.attachment_key(attachment_id, filename);
    store.get(&key).await.expect("the report bytes")
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ =
        sqlx::query("DELETE FROM jobs WHERE user_id IN (SELECT id FROM users WHERE email LIKE $1)")
            .bind(format!("{prefix}%@test.local"))
            .execute(pool)
            .await;
    let _ = sqlx::query(
        "DELETE FROM notifications WHERE user_id IN (SELECT id FROM users WHERE email LIKE $1)",
    )
    .bind(format!("{prefix}%@test.local"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM attachments WHERE context_type = 'Account' \
         AND context_id IN (SELECT id FROM accounts WHERE name LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM account_reports WHERE account_id IN (SELECT id FROM accounts WHERE name LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM accounts WHERE name LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
}

// ---------------------------------------------------------------------------
// 1. The whole path: request -> queue -> run -> report -> notification.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_request_queues_a_job_and_the_worker_produces_the_report() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    let admin = seed_user(&pool, &prefix, "ReportAdmin", "admin").await;
    let account = seed_root_account(&pool, &prefix, "ReportAccount").await;
    let course = seed_course(&pool, &prefix, account, "PublicCourse", true).await;

    let (status, report) = request_report(&server, admin, account, "public_courses_csv").await;
    assert_eq!(status, 200, "the report request answered: {report}");
    let report_id = report["id"].as_i64().expect("a report id");
    // Canvas reports the report's state under `status`
    // (`account_reports_controller.rb:353`), and the port does the same.
    assert_eq!(report["status"], "created");

    // The job row is Canvas' job: the tag of `handle_asynchronously :run_report`
    // and the strand of the root account.
    let (job_id, tag, strand, priority, max_attempts) =
        report_job(&pool, report_id).await.expect("a job row");
    assert_eq!(tag, "AccountReport#run_report");
    let expected_strand = format!("account_reports/{}", 10_000_000_000_000_i64 + account);
    assert_eq!(
        strand.as_deref(),
        Some(expected_strand.as_str()),
        "the strand is the root account's: {strand:?}"
    );
    assert_eq!(priority, 20, "Canvas runs the report at LOW_PRIORITY");
    assert_eq!(max_attempts, 1, "Canvas runs the report once");

    // The worker does the work.
    let ran = run_worker_once(&pool, &worker_config("report-worker"), report_id).await;
    assert_eq!(ran, vec![job_id], "the worker ran the report job");

    // The effect: the report is complete and holds the CSV.
    let (state, progress, attachment_id, message) = report_state(&pool, report_id).await;
    assert_eq!(state, "complete", "the report finished: {message:?}");
    assert_eq!(progress, 100);
    let attachment_id = attachment_id.expect("the report has an attachment");

    // The bytes hold the report's rows.
    let attachments = report_attachments(&pool, account).await;
    assert_eq!(attachments.len(), 1, "one file: {attachments:?}");
    let (id, filename, storage_key, size) = attachments[0].clone();
    assert_eq!(id, attachment_id);
    assert_eq!(
        filename,
        format!(
            "public_courses_csv_{}_{report_id}.csv",
            chrono::Utc::now().format("%d_%b_%Y")
        )
    );
    assert!(storage_key.is_some(), "the file points at the bytes");
    assert!(size > 0);

    let bytes = report_bytes(id, &filename).await;
    let csv = String::from_utf8_lossy(&bytes);
    let mut lines = csv.lines();
    assert_eq!(
        lines.next(),
        Some("id,sis id,short name,name,start date,end date"),
        "the CSV holds Canvas' headers: {csv}"
    );
    let row = lines.next().expect("a row");
    assert!(
        row.starts_with(&course.to_string()),
        "the course is in the report: {row}"
    );
    assert!(
        row.contains("PublicCourse"),
        "the course's name is in the report: {row}"
    );
    assert!(lines.next().is_none(), "the report holds one row: {csv}");

    // The user is told the report was generated.
    let notifications = report_notifications(&pool, admin).await;
    assert_eq!(
        notifications.len(),
        1,
        "one notification: {notifications:?}"
    );
    assert_eq!(notifications[0].0, "Report Generated");
    assert!(
        notifications[0]
            .1
            .contains("Public Courses Csv report successfully generated"),
        "the notification carries the report's message: {notifications:?}"
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 2. Two workers, one job.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn two_competing_workers_produce_one_report() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    let admin = seed_user(&pool, &prefix, "TwoWorkerAdmin", "admin").await;
    let account = seed_root_account(&pool, &prefix, "TwoWorkerAccount").await;
    seed_course(&pool, &prefix, account, "TwoWorkerCourse", true).await;

    let (status, report) = request_report(&server, admin, account, "public_courses_csv").await;
    assert_eq!(status, 200);
    let report_id = report["id"].as_i64().expect("a report id");

    // Two workers claim at the same time.
    let first = worker_config("worker-one");
    let second = worker_config("worker-two");
    let (one, two) = tokio::join!(
        claim_report_job(&pool, &first, report_id),
        claim_report_job(&pool, &second, report_id)
    );
    let claimed = one.is_some() as usize + two.is_some() as usize;
    assert_eq!(claimed, 1, "exactly one worker claimed the job");

    // The worker that claimed it does the work.
    for job in one.into_iter().chain(two) {
        let outcome = star_worker::run_job(&pool, &job).await;
        star_worker::finish(&pool, &job, outcome, &first)
            .await
            .expect("finish job");
    }

    // The effect happened once.
    let attachments = report_attachments(&pool, account).await;
    assert_eq!(attachments.len(), 1, "one file: {attachments:?}");
    let notifications = report_notifications(&pool, admin).await;
    assert_eq!(
        notifications.len(),
        1,
        "one notification: {notifications:?}"
    );
    let (state, _, _, _) = report_state(&pool, report_id).await;
    assert_eq!(state, "complete");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 3. The run was interrupted.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_interrupted_report_is_retried_without_a_second_file() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    let admin = seed_user(&pool, &prefix, "InterruptedAdmin", "admin").await;
    let account = seed_root_account(&pool, &prefix, "InterruptedAccount").await;
    seed_course(&pool, &prefix, account, "InterruptedCourse", true).await;

    let (status, report) = request_report(&server, admin, account, "public_courses_csv").await;
    assert_eq!(status, 200);
    let report_id = report["id"].as_i64().expect("a report id");

    // The interrupted run left the attachment row behind but never stored the
    // bytes — the file name carries the report id, so the retry finds it.
    let filename = format!(
        "public_courses_csv_{}_{report_id}.csv",
        chrono::Utc::now().format("%d_%b_%Y")
    );
    sqlx::query(
        "INSERT INTO attachments (context_id, context_type, size, content_type, filename, uuid,
                                  display_name, created_at, updated_at, workflow_state, user_id,
                                  file_state, category, visibility_level)
         VALUES ($1, 'Account', 0, 'text/csv', $2, gen_random_uuid()::text, $2, now(), now(),
                 'available', $3, 'available', 'uncategorized', 'inherit')",
    )
    .bind(account)
    .bind(&filename)
    .bind(admin)
    .execute(&pool)
    .await
    .expect("leave the interrupted attachment row");

    let ran = run_worker_once(
        &pool,
        &worker_config("interrupted-report-worker"),
        report_id,
    )
    .await;
    assert_eq!(ran.len(), 1, "the worker ran the report job");

    // The retry wrote the same file, not a second one.
    let attachments = report_attachments(&pool, account).await;
    assert_eq!(
        attachments.len(),
        1,
        "the retry reuses the attachment row of the interrupted run: {attachments:?}"
    );
    assert!(attachments[0].2.is_some(), "the bytes are stored now");

    let (state, progress, _, _) = report_state(&pool, report_id).await;
    assert_eq!(state, "complete");
    assert_eq!(progress, 100);

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 4. The report type the port cannot build.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_report_the_port_cannot_build_fails_the_report() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    let admin = seed_user(&pool, &prefix, "UnbuildableAdmin", "admin").await;
    let account = seed_root_account(&pool, &prefix, "UnbuildableAccount").await;

    let (status, report) = request_report(&server, admin, account, "sis_export_csv").await;
    assert_eq!(status, 200, "the report request answered: {report}");
    let report_id = report["id"].as_i64().expect("a report id");

    let ran = run_worker_once(
        &pool,
        &worker_config("unbuildable-report-worker"),
        report_id,
    )
    .await;
    assert_eq!(ran.len(), 1, "the worker ran the report job");

    // Canvas fails a report it cannot build: the report is in error and the
    // user is told the report failed.
    let (state, progress, attachment_id, message) = report_state(&pool, report_id).await;
    assert_eq!(state, "error", "the report failed: {message:?}");
    assert_eq!(progress, 100);
    assert!(attachment_id.is_none(), "a failed report has no file");
    let message = message.expect("a message");
    assert!(
        message.contains("Generating the report, Sis Export Csv, failed."),
        "the message is Canvas': {message}"
    );

    let notifications = report_notifications(&pool, admin).await;
    assert_eq!(
        notifications.len(),
        1,
        "one notification: {notifications:?}"
    );
    assert_eq!(notifications[0].0, "Report Generation Failed");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 5. The report was aborted while it was queued.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_report_that_was_aborted_is_not_generated() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let _guard = WORKER.lock().await;

    let admin = seed_user(&pool, &prefix, "AbortedAdmin", "admin").await;
    let account = seed_root_account(&pool, &prefix, "AbortedAccount").await;
    seed_course(&pool, &prefix, account, "AbortedCourse", true).await;

    let (status, report) = request_report(&server, admin, account, "public_courses_csv").await;
    assert_eq!(status, 200);
    let report_id = report["id"].as_i64().expect("a report id");

    // The user aborts the report before the worker gets to it.
    let resp = server
        .put(&format!(
            "/accounts/{account}/reports/public_courses_csv/{report_id}/abort"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "the abort request answered");

    let ran = run_worker_once(&pool, &worker_config("aborted-report-worker"), report_id).await;
    assert_eq!(ran.len(), 1, "the worker ran the report job");

    // The report keeps its state and is not generated.
    let (state, _, attachment_id, message) = report_state(&pool, report_id).await;
    assert_eq!(state, "aborted", "the report keeps its state: {message:?}");
    assert!(attachment_id.is_none(), "an aborted report has no file");
    let message = message.expect("a message");
    assert!(
        message.contains("Generating the report, Public Courses Csv, stopped."),
        "the message is Canvas': {message}"
    );

    let notifications = report_notifications(&pool, admin).await;
    assert_eq!(
        notifications.len(),
        1,
        "one notification: {notifications:?}"
    );
    assert_eq!(notifications[0].0, "Report Generation Failed");

    cleanup(&pool, &prefix).await;
}
