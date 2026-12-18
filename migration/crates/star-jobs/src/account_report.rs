//! The account report queue — the one canonical enqueue entry point.
//!
//! Canvas runs an account report through delayed job:
//!
//! ```ruby
//! handle_asynchronously :run_report,
//!                       priority: Delayed::LOW_PRIORITY,
//!                       n_strand: proc { |ar| ["account_reports", ar.account.root_account.global_id] },
//!                       on_permanent_failure: :mark_as_errored
//! ```
//! (`canvas-src/app/models/account_report.rb:131-135`). delayed job's tag is
//! `Class#method` (`canvas-src/db/migrate/20101216224513_create_delayed_jobs.rb:49`),
//! so the tag of the report job is `AccountReport#run_report` — the method is
//! `:run_report`, not `:generate`.
//!
//! The strand is the second half of `n_strand`: the gem builds
//! `"#{strand_name}/#{ext}"` where `ext` is the root account's global id
//! (`canvas-src/gems/.../inst-jobs-3.3.2/lib/delayed/backend/base.rb:82-96`),
//! so the strand of the report job of root account 1 is
//! `account_reports/account_1`. `max_concurrent` stays 1, so one report runs
//! per root account at a time; the queue's strand triggers
//! (`migration 0284`) hold the rest back.
//!
//! The port keeps that one string in one place so the producer (the
//! `POST /accounts/{accountId}/reports/{report}` request) and the worker
//! (`star-worker`'s handler registry) cannot drift apart.

use serde_json::json;
use sqlx::PgPool;

use crate::{ApiError, Job};

/// Canvas' tag for the account report job.
///
/// `handle_asynchronously :run_report`
/// (`canvas-src/app/models/account_report.rb:131`) gives the delayed-job tag
/// `AccountReport#run_report`.
pub const ACCOUNT_REPORT_JOB_TAG: &str = "AccountReport#run_report";

/// Canvas' `Delayed::LOW_PRIORITY`.
///
/// The gem's priority numbers count the other way round: the LOWER the
/// priority, the HIGHER the number
/// (`delayed_job.rb:4-10`: `HIGH_PRIORITY = 0`, `NORMAL_PRIORITY = 10`,
/// `LOW_PRIORITY = 20`, `LOWER_PRIORITY = 50`). A report job is a
/// `Delayed::LOW_PRIORITY` job, so its row carries 20.
pub const LOW_PRIORITY: i32 = 20;

/// Canvas' `max_attempts` for the report job.
///
/// `Delayed::Settings.max_attempts = 1`
/// (`canvas-src/config/initializers/delayed_job.rb:77`) and
/// `handle_asynchronously :run_report` does not raise it, so the report runs
/// once. A failure is permanent: `on_permanent_failure: :mark_as_errored`.
pub const ACCOUNT_REPORT_MAX_ATTEMPTS: i32 = 1;

/// The strand of the report job of a root account.
///
/// Canvas' `n_strand: proc { |ar| ["account_reports", ar.account.root_account.global_id] }`
/// (`canvas-src/app/models/account_report.rb:134`) becomes the strand
/// `account_reports/<global id of the root account>` — the gem joins the two
/// parts with a slash.
///
/// The global id of a Canvas record is `(shard id * 10000000000000) + local id`
/// (`canvas-src/app/controllers/page_views_controller.rb:568`); the port has
/// one shard, so the global id of an account is `10000000000000 + id`. The
/// pinned Canvas answers `account_reports/10000000000006` for the report of
/// root account 6.
pub fn account_report_strand(root_account_id: i64) -> String {
    format!("account_reports/{}", account_global_id(root_account_id))
}

/// The Canvas global id of an account.
///
/// `(shard id * 10000000000000) + local id`
/// (`canvas-src/app/controllers/page_views_controller.rb:568`), with the
/// port's single shard.
pub fn account_global_id(account_id: i64) -> i64 {
    10_000_000_000_000 + account_id
}

/// The handler string of a report job: the tag and the payload that names the
/// report row.
pub fn account_report_handler(report_id: i64) -> String {
    format!(
        "{ACCOUNT_REPORT_JOB_TAG} {}",
        json!({ "report_id": report_id })
    )
}

/// The report id a handler string names.
pub fn account_report_id(handler: &str) -> Option<i64> {
    let (tag, rest) = handler.trim().split_once(' ')?;
    // The tag is part of the identity of the handler: a payload that happens
    // to carry a `report_id` under some other handler's tag is that other
    // handler's payload, not this one's.
    if tag != ACCOUNT_REPORT_JOB_TAG {
        return None;
    }
    let payload: serde_json::Value = serde_json::from_str(rest.trim()).ok()?;
    payload.get("report_id").and_then(serde_json::Value::as_i64)
}

/// Enqueue the account report job for a report row.
///
/// The row is durable: it is the record that the report is pending. The
/// `star-worker` process claims it, runs `AccountReport#run_report` and
/// produces the report's CSV.
///
/// * `user_id` — the user the report was requested for.
/// * `report_id` — the `account_reports` row the job works on.
/// * `root_account_id` — the root account of the report's account; it names
///   the strand, and with it the concurrency the job runs under.
pub async fn enqueue_account_report(
    db: &PgPool,
    user_id: Option<i64>,
    report_id: i64,
    root_account_id: i64,
) -> Result<Job, ApiError> {
    let handler = account_report_handler(report_id);
    let strand = account_report_strand(root_account_id);

    let job: Job = sqlx::query_as(
        r#"
        INSERT INTO jobs (tag, workflow_state, progress, user_id, context_type, context_id,
                          handler, strand, singleton, max_concurrent, priority,
                          attempts, max_attempts, run_at, queue)
        VALUES ($1, 'queued', 0, $2, 'AccountReport', $3, $4, $5, NULL, 1, $6, 0, $7, now(), 'canvas_queue')
        RETURNING id, tag, workflow_state, progress, created_at, updated_at,
                  user_id, context_type, context_id
        "#,
    )
    .bind(ACCOUNT_REPORT_JOB_TAG)
    .bind(user_id)
    .bind(report_id)
    .bind(&handler)
    .bind(&strand)
    .bind(LOW_PRIORITY)
    .bind(ACCOUNT_REPORT_MAX_ATTEMPTS)
    .fetch_one(db)
    .await?;

    Ok(job)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_handler_names_the_tag_and_the_report() {
        let handler = account_report_handler(42);
        assert_eq!(handler, "AccountReport#run_report {\"report_id\":42}");
        assert_eq!(account_report_id(&handler), Some(42));
    }

    #[test]
    fn a_handler_without_a_payload_names_no_report() {
        assert_eq!(account_report_id(ACCOUNT_REPORT_JOB_TAG), None);
        assert_eq!(account_report_id("Other#tag {\"report_id\":7}"), None);
    }

    #[test]
    fn the_tag_is_the_canvas_tag() {
        // Canvas' tag is `AccountReport#run_report` — the method
        // `handle_asynchronously :run_report` names
        // (`canvas-src/app/models/account_report.rb:131`).
        assert_eq!(ACCOUNT_REPORT_JOB_TAG, "AccountReport#run_report");
    }

    #[test]
    fn the_strand_is_the_canvas_strand() {
        // The pinned Canvas queues the report of root account 6 with the
        // strand `account_reports/10000000000006`.
        assert_eq!(account_report_strand(6), "account_reports/10000000000006");
    }

    #[test]
    fn the_priority_is_canvas_low_priority() {
        // The gem counts the other way round: LOW_PRIORITY is 20.
        assert_eq!(LOW_PRIORITY, 20);
    }
}
