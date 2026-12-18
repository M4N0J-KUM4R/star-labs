//! The SIS import queue — the one canonical enqueue entry point.
//!
//! Canvas runs a SIS import through delayed job. The account job is enqueued
//! by `SisBatch.queue_job_for_account`:
//!
//! ```ruby
//! def self.queue_job_for_account(account, run_at = nil)
//!   job_args = { priority: Delayed::LOW_PRIORITY,
//!                max_attempts: 1,
//!                singleton: strand_for_account(account) }
//!   ...
//!   work = SisBatch::Work.new(SisBatch, :process_all_for_account, args: [account])
//!   Delayed::Job.enqueue(work, **job_args)
//! end
//! ```
//! (`canvas-src/app/models/sis_batch.rb:167-182`).
//!
//! `SisBatch::Work` inherits `Delayed::PerformableMethod`, so delayed job
//! writes the tag of the **target** and the method it runs
//! (`canvas-src/delayed/performable_method.rb:22-28`): a class method is
//! written with a DOT, so the tag is `SisBatch.process_all_for_account` — not
//! `SisBatch#process_all_for_account`.
//!
//! The singleton is Canvas' `strand_for_account(account)`
//! (`canvas-src/app/models/sis_batch.rb:260-262`):
//! `"sis_batch:account:#{account.id}"`. A singleton has at most one unlocked
//! row, so two imports of the same account never run at the same time
//! (`canvas-src/db/migrate/20101216224513_create_delayed_jobs.rb:103-243`,
//! ported by migration `0284`).
//!
//! The row is the *pending work* record. The effect — the users, courses,
//! sections and enrollments that are written, the batch's terminal state and
//! the downloadable errors report — is produced by the `star-worker` handler
//! for this tag. A row alone is not an effect.

use serde_json::json;
use sqlx::PgPool;

use crate::{ApiError, Job};

/// Canvas' tag for the SIS import job.
///
/// `SisBatch::Work.new(SisBatch, :process_all_for_account, args: [account])`
/// (`canvas-src/app/models/sis_batch.rb:181`) is a `Delayed::PerformableMethod`
/// of a **class method**, so the delayed-job tag is
/// `SisBatch.process_all_for_account` (a dot, not a hash).
pub const SIS_IMPORT_JOB_TAG: &str = "SisBatch.process_all_for_account";

/// Canvas' `max_attempts: 1` for the account job
/// (`canvas-src/app/models/sis_batch.rb:169`).
///
/// The import itself retries: Canvas' parallel importer re-enqueues a failed
/// segment with `max_attempts: 5` (`canvas-src/lib/sis/csv/import_refactored.rb:345`).
/// The account job that starts the import runs once; a failure of it is
/// permanent.
pub const SIS_IMPORT_MAX_ATTEMPTS: i32 = 1;

/// Canvas' `Delayed::LOW_PRIORITY` for the SIS import
/// (`canvas-src/app/models/sis_batch.rb:168`).
///
/// The gem counts the other way round: `HIGH_PRIORITY = 0`, `NORMAL_PRIORITY =
/// 10`, `LOW_PRIORITY = 20` (`delayed_job.rb:4-10`), so the lower the number
/// the higher the priority — a SIS import carries 20.
pub const SIS_IMPORT_PRIORITY: i32 = 20;

/// The singleton of the SIS import job of an account.
///
/// Canvas `SisBatch.strand_for_account(account)`
/// (`canvas-src/app/models/sis_batch.rb:260-262`).
pub fn sis_import_singleton(account_id: i64) -> String {
    format!("sis_batch:account:{account_id}")
}

/// The handler string of a SIS import job: the tag and the payload that names
/// the account.
///
/// Canvas' work carries the **account**, not the batch:
/// `SisBatch::Work.new(SisBatch, :process_all_for_account, args: [account])`
/// (`canvas-src/app/models/sis_batch.rb:181`). The job processes the account's
/// pending batches, not one named batch
/// (`canvas-src/app/models/sis_batch.rb:268-284`).
pub fn sis_import_handler(account_id: i64) -> String {
    format!(
        "{SIS_IMPORT_JOB_TAG} {}",
        json!({ "account_id": account_id })
    )
}

/// The account id a handler string names.
pub fn sis_import_account_id(handler: &str) -> Option<i64> {
    let (tag, rest) = handler.trim().split_once(' ')?;
    // The tag is part of the identity of the handler: a payload that happens
    // to carry an `account_id` under some other handler's tag is that other
    // handler's payload, not this one's.
    if tag != SIS_IMPORT_JOB_TAG {
        return None;
    }
    let payload: serde_json::Value = serde_json::from_str(rest.trim()).ok()?;
    payload
        .get("account_id")
        .and_then(serde_json::Value::as_i64)
}

/// Enqueue the SIS import job of an account.
///
/// The row is durable: it is the record that the import is pending. The
/// `star-worker` process claims it, runs `SisBatch.process_all_for_account`
/// and writes the import's effect.
///
/// * `user_id` — the user the import was requested for.
/// * `account_id` — the account the import belongs to; it names the singleton,
///   and with it the concurrency the job runs under.
pub async fn enqueue_sis_import(
    db: &PgPool,
    user_id: Option<i64>,
    account_id: i64,
) -> Result<Job, ApiError> {
    let handler = sis_import_handler(account_id);
    let singleton = sis_import_singleton(account_id);

    let job: Job = sqlx::query_as(
        r#"
        INSERT INTO jobs (tag, workflow_state, progress, user_id, context_type, context_id,
                          handler, strand, singleton, max_concurrent, priority,
                          attempts, max_attempts, run_at, queue)
        VALUES ($1, 'queued', 0, $2, 'Account', $3, $4, NULL, $5, 1, $6, 0, $7, now(), 'canvas_queue')
        RETURNING id, tag, workflow_state, progress, created_at, updated_at,
                  user_id, context_type, context_id
        "#,
    )
    .bind(SIS_IMPORT_JOB_TAG)
    .bind(user_id)
    .bind(account_id)
    .bind(&handler)
    .bind(&singleton)
    .bind(SIS_IMPORT_PRIORITY)
    .bind(SIS_IMPORT_MAX_ATTEMPTS)
    .fetch_one(db)
    .await?;

    Ok(job)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_handler_names_the_tag_and_the_account() {
        let handler = sis_import_handler(6);
        assert_eq!(
            handler,
            "SisBatch.process_all_for_account {\"account_id\":6}"
        );
        assert_eq!(sis_import_account_id(&handler), Some(6));
    }

    #[test]
    fn a_handler_without_a_payload_names_no_account() {
        assert_eq!(sis_import_account_id(SIS_IMPORT_JOB_TAG), None);
        assert_eq!(sis_import_account_id("Other#tag {\"account_id\":7}"), None);
    }

    #[test]
    fn the_tag_is_the_canvas_tag_with_a_dot() {
        // Canvas runs the import as a class method, so delayed job's tag is
        // `SisBatch.process_all_for_account` — with a dot.
        assert_eq!(SIS_IMPORT_JOB_TAG, "SisBatch.process_all_for_account");
    }

    #[test]
    fn the_singleton_is_the_canvas_singleton() {
        assert_eq!(sis_import_singleton(6), "sis_batch:account:6");
    }
}
