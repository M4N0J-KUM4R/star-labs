//! Integration tests for the worker's real persisted effect.
//!
//! The worker is only useful when a claimed row turns into a change in the
//! database, so this test drives the worker exactly the way the process does
//! — `claim` → `run_job` → `finish` — against a real Postgres and then
//! asserts on the rows that are left behind, not on the queue row alone.
//!
//! Pinned behavior:
//! - `AccountReport#delete_account_report_rows` deletes the rows of the
//!   account report the job row names (Canvas
//!   `canvas-src/app/models/account_report.rb:94-96` deletes the report rows
//!   in batches of 10 000) and only those rows: the rows of another report
//!   stay untouched;
//! - a successful run destroys the queue row, which is Canvas' delayed-job
//!   semantics (`Delayed::Job` is destroyed when the work ran);
//! - a handler the port cannot run fails permanently: the queue row survives
//!   with `failed_at`, the attempt count and the reason, and nothing was
//!   deleted.
//!
//! The queue name is per-test so a run on a shared database cannot claim a
//! row another test seeded; the claim order, the batch and the failure
//! handling are the ones the worker uses in production.
//!
//! Skipped cleanly when DATABASE_URL is unset.

use sqlx::PgPool;
use star_worker::{claim, finish, run_job, Outcome, Queue, WorkerConfig};

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "wrkr-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

async fn setup() -> Option<PgPool> {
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

    Some(pool)
}

async fn seed_user(pool: &PgPool, prefix: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO users (name, email, password_hash, role) \
         VALUES ($1, $2, $3, 'teacher') RETURNING id",
    )
    .bind(format!("{prefix}-teacher"))
    .bind(format!("{prefix}-teacher@test.local"))
    .bind("pw-test-1234")
    .fetch_one(pool)
    .await
    .expect("seed user")
}

async fn seed_account(pool: &PgPool, prefix: &str) -> i64 {
    sqlx::query_scalar("INSERT INTO accounts (name) VALUES ($1) RETURNING id")
        .bind(format!("{prefix}-account"))
        .fetch_one(pool)
        .await
        .expect("seed account")
}

/// An account report with one runner and one report row.
async fn seed_report(pool: &PgPool, user_id: i64, account_id: i64) -> i64 {
    let report_id: i64 = sqlx::query_scalar(
        "INSERT INTO account_reports (user_id, account_id, report_type) \
         VALUES ($1, $2, 'grade_export') RETURNING id",
    )
    .bind(user_id)
    .bind(account_id)
    .fetch_one(pool)
    .await
    .expect("seed account report");

    let runner_id: i64 = sqlx::query_scalar(
        "INSERT INTO account_report_runners (account_report_id) VALUES ($1) RETURNING id",
    )
    .bind(report_id)
    .fetch_one(pool)
    .await
    .expect("seed account report runner");

    sqlx::query(
        "INSERT INTO account_report_rows (account_report_id, account_report_runner_id, row_number) \
         VALUES ($1, $2, 1)",
    )
    .bind(report_id)
    .bind(runner_id)
    .execute(pool)
    .await
    .expect("seed account report row");

    report_id
}

async fn count_report_rows(pool: &PgPool, report_id: i64) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM account_report_rows WHERE account_report_id = $1")
        .bind(report_id)
        .fetch_one(pool)
        .await
        .expect("count account report rows")
}

/// A queue row in Canvas' `delayed_jobs` table.
async fn seed_job(pool: &PgPool, queue: &str, tag: &str, context_id: i64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO delayed_jobs (queue, tag, handler, context_type, context_id, run_at) \
         VALUES ($1, $2, $2, 'AccountReport', $3, now()::timestamp) RETURNING id",
    )
    .bind(queue)
    .bind(tag)
    .bind(context_id)
    .fetch_one(pool)
    .await
    .expect("seed job row")
}

/// The queue row a failed job leaves behind.
///
/// A named row keeps the read out of `clippy::type_complexity`; the
/// columns are the ones the worker's failure path writes.
#[derive(Debug, sqlx::FromRow)]
struct FailedJobRow {
    attempts: i32,
    last_error: Option<String>,
    failed_at: Option<chrono::NaiveDateTime>,
    workflow_state: Option<String>,
}

async fn cleanup(pool: &PgPool, queue: &str, report_ids: &[i64], user_id: i64, account_id: i64) {
    for report_id in report_ids {
        sqlx::query("DELETE FROM account_report_rows WHERE account_report_id = $1")
            .bind(report_id)
            .execute(pool)
            .await
            .expect("clean account report rows");
        sqlx::query("DELETE FROM account_report_runners WHERE account_report_id = $1")
            .bind(report_id)
            .execute(pool)
            .await
            .expect("clean account report runners");
        sqlx::query("DELETE FROM account_reports WHERE id = $1")
            .bind(report_id)
            .execute(pool)
            .await
            .expect("clean account report");
    }

    sqlx::query("DELETE FROM delayed_jobs WHERE queue = $1")
        .bind(queue)
        .execute(pool)
        .await
        .expect("clean job rows");

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(pool)
        .await
        .expect("clean user");

    sqlx::query("DELETE FROM accounts WHERE id = $1")
        .bind(account_id)
        .execute(pool)
        .await
        .expect("clean account");
}

#[tokio::test]
async fn the_worker_deletes_the_rows_of_the_report_the_job_names_and_nothing_else() {
    let Some(pool) = setup().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };

    let prefix = run_prefix();
    let queue = format!("canvas_queue-{prefix}");

    let user_id = seed_user(&pool, &prefix).await;
    let account_id = seed_account(&pool, &prefix).await;
    let report_a = seed_report(&pool, user_id, account_id).await;
    let report_b = seed_report(&pool, user_id, account_id).await;

    let job_id = seed_job(
        &pool,
        &queue,
        "AccountReport#delete_account_report_rows",
        report_a,
    )
    .await;

    let config = WorkerConfig {
        queue: queue.clone(),
        ..WorkerConfig::default()
    };

    let claimed = claim(&pool, Queue::DelayedJobs, &config)
        .await
        .expect("claim the due row");
    assert_eq!(claimed.len(), 1, "the worker claims the due row");
    let job = &claimed[0];
    assert_eq!(job.id, job_id);
    assert_eq!(job.queue, Queue::DelayedJobs);

    let outcome = run_job(&pool, job).await;
    assert!(
        matches!(&outcome, Outcome::Success),
        "the handler ran: {outcome:?}"
    );

    finish(&pool, job, outcome, &config)
        .await
        .expect("record the result");

    assert_eq!(
        count_report_rows(&pool, report_a).await,
        0,
        "the rows of the report the job names are deleted"
    );
    assert_eq!(
        count_report_rows(&pool, report_b).await,
        1,
        "the rows of another report are untouched"
    );

    // Canvas destroys the queue row when the work ran.
    let left: Option<(i64,)> = sqlx::query_as("SELECT id FROM delayed_jobs WHERE id = $1")
        .bind(job_id)
        .fetch_optional(&pool)
        .await
        .expect("read the queue row");
    assert!(left.is_none(), "the queue row is destroyed after the run");

    cleanup(&pool, &queue, &[report_a, report_b], user_id, account_id).await;
}

#[tokio::test]
async fn a_handler_the_port_cannot_run_fails_permanently_and_deletes_nothing() {
    let Some(pool) = setup().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };

    let prefix = run_prefix();
    let queue = format!("canvas_queue-{prefix}");

    let user_id = seed_user(&pool, &prefix).await;
    let account_id = seed_account(&pool, &prefix).await;
    let report_id = seed_report(&pool, user_id, account_id).await;

    let job_id = seed_job(&pool, &queue, "AccountReport#generate", report_id).await;

    let config = WorkerConfig {
        queue: queue.clone(),
        ..WorkerConfig::default()
    };

    let claimed = claim(&pool, Queue::DelayedJobs, &config)
        .await
        .expect("claim the due row");
    assert_eq!(claimed.len(), 1, "the worker claims the due row");
    let job = &claimed[0];

    let outcome = run_job(&pool, job).await;
    let message = match &outcome {
        Outcome::Permanent(message) => message.clone(),
        other => panic!("expected a permanent failure, got {other:?}"),
    };
    assert!(
        message.contains("not implemented: AccountReport#generate"),
        "the reason names the missing handler: {message}"
    );

    finish(&pool, job, outcome, &config)
        .await
        .expect("record the result");

    let row: Option<FailedJobRow> = sqlx::query_as(
        "SELECT attempts, last_error, failed_at, workflow_state FROM delayed_jobs WHERE id = $1",
    )
    .bind(job_id)
    .fetch_optional(&pool)
    .await
    .expect("read the queue row");

    let FailedJobRow {
        attempts,
        last_error,
        failed_at,
        workflow_state,
    } = row
        .expect("a permanent failure keeps the queue row, so the Jobs API can report it as failed");
    assert_eq!(attempts, 1, "the failed attempt is counted");
    assert!(failed_at.is_some(), "the row is marked as failed");
    assert_eq!(workflow_state.as_deref(), Some("failed"));
    assert!(
        last_error
            .as_deref()
            .unwrap_or_default()
            .contains("not implemented: AccountReport#generate"),
        "the reason is stored in last_error: {last_error:?}"
    );

    assert_eq!(
        count_report_rows(&pool, report_id).await,
        1,
        "a handler that never ran deletes nothing"
    );

    cleanup(&pool, &queue, &[report_id], user_id, account_id).await;
}
