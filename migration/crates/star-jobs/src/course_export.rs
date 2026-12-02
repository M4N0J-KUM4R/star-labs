//! The course content export queue — the one canonical enqueue entry point.
//!
//! Canvas runs a course content export through delayed job:
//!
//! ```ruby
//! handle_asynchronously :export, priority: Delayed::LOW_PRIORITY,
//!                        max_attempts: 1, on_permanent_failure: :fail_with_error!
//! ```
//! (`canvas-src/app/models/content_export.rb:172`). delayed job's tag is
//! `Class#method` (`canvas-src/db/migrate/20101216224513_create_delayed_jobs.rb:49`),
//! so the tag of the export job is `ContentExport#export` — the method is
//! `:export`, not `:export_content`.
//!
//! The row goes into Canvas' `delayed_jobs` table, which is the queue the
//! worker drains with Canvas' semantics: ready when `run_at <= now` and the
//! row is not locked and is next in its strand, claimed in the order
//! `(priority, run_at, id)` with `FOR UPDATE SKIP LOCKED`, a failure
//! incrementing `attempts` and moving `run_at` by `attempts^4 + 5` seconds,
//! and a permanent failure kept for inspection — or destroyed, when the
//! record the work was on is gone (`on_max_failures`,
//! `canvas-src/config/initializers/delayed_job.rb:113-118`).
//!
//! The port keeps that one string in one place so the producer (the
//! `POST /courses/{courseId}/content_exports` request) and the worker
//! (`star-worker`'s handler registry) cannot drift apart.
//!
//! The job carries the export row it works on in its handler payload, the way
//! the port's other handlers do (`AccountReport#delete_account_report_rows
//! {"id": 12}` — `star-worker`'s `parse_handler`).
//!
//! The queue row is the *pending work* record; the effect (the archive) is
//! produced by the worker and recorded on the export row and in the course's
//! files. A row alone is not an effect.

use serde_json::json;
use sqlx::PgPool;

use crate::{ApiError, Job};

/// Canvas' tag for the course content export job.
///
/// `handle_asynchronously :export` (`canvas-src/app/models/content_export.rb:172`)
/// gives the delayed-job tag `ContentExport#export`.
pub const CONTENT_EXPORT_JOB_TAG: &str = "ContentExport#export";

/// Canvas' `max_attempts: 1` for the export
/// (`canvas-src/app/models/content_export.rb:172`): the export runs once and
/// a failure is permanent (`on_permanent_failure: :fail_with_error!`).
pub const CONTENT_EXPORT_MAX_ATTEMPTS: i32 = 1;

/// Canvas' queue name (`canvas-src/config/initializers/delayed_job.rb:80`).
pub const CONTENT_EXPORT_QUEUE: &str = "canvas_queue";

/// The handler string of an export job: the tag and the payload that names
/// the export row.
pub fn content_export_handler(export_id: i64) -> String {
    format!(
        "{CONTENT_EXPORT_JOB_TAG} {}",
        json!({ "export_id": export_id })
    )
}

/// The export id a handler string names.
pub fn content_export_id(handler: &str) -> Option<i64> {
    let (tag, rest) = handler.trim().split_once(' ')?;
    // The tag is part of the identity of the handler: a payload that
    // happens to carry an `export_id` under some other handler's tag is
    // that other handler's payload, not this one's.
    if tag != CONTENT_EXPORT_JOB_TAG {
        return None;
    }
    let payload: serde_json::Value = serde_json::from_str(rest.trim()).ok()?;
    payload.get("export_id").and_then(serde_json::Value::as_i64)
}

/// Enqueue the course content export job for an export row.
///
/// The row is durable: it is the record that the export is pending. The
/// `star-worker` process claims it, runs `ContentExport#export` and records
/// the result on the export row.
///
/// * `user_id` — the user the export was requested for; Canvas' delayed job
///   rows carry the user the job was enqueued for.
/// * `course_id` — the Canvas context the job belongs to
///   (`context_type = 'Course'`), the course the export copies.
///
/// The row goes into Canvas' `delayed_jobs` table — the queue Canvas runs the
/// export in — with the tag, the handler payload and `max_attempts: 1`.
pub async fn enqueue_content_export(
    db: &PgPool,
    user_id: Option<i64>,
    course_id: i64,
    export_id: i64,
) -> Result<Job, ApiError> {
    let handler = content_export_handler(export_id);

    let job: Job = sqlx::query_as(
        r#"
        INSERT INTO delayed_jobs (tag, handler, queue, workflow_state, progress,
                                  user_id, context_type, context_id, max_attempts, priority)
        VALUES ($1, $2, $3, 'queued', 0, $4, 'Course', $5, $6, 0)
        RETURNING id, tag, workflow_state, progress, created_at::timestamptz,
                  updated_at::timestamptz, user_id, context_type, context_id
        "#,
    )
    .bind(CONTENT_EXPORT_JOB_TAG)
    .bind(&handler)
    .bind(CONTENT_EXPORT_QUEUE)
    .bind(user_id)
    .bind(course_id)
    .bind(CONTENT_EXPORT_MAX_ATTEMPTS)
    .fetch_one(db)
    .await?;

    Ok(job)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_handler_names_the_tag_and_the_export() {
        let handler = content_export_handler(42);
        assert_eq!(handler, "ContentExport#export {\"export_id\":42}");
        assert_eq!(content_export_id(&handler), Some(42));
    }

    #[test]
    fn a_handler_without_a_payload_names_no_export() {
        assert_eq!(content_export_id(CONTENT_EXPORT_JOB_TAG), None);
        assert_eq!(content_export_id("Other#tag {\"export_id\":7}"), None);
    }

    #[test]
    fn the_tag_is_canvas_tag() {
        // Canvas' tag is `ContentExport#export` — the method `handle_asynchronously
        // :export` names (`canvas-src/app/models/content_export.rb:172`).
        assert_eq!(CONTENT_EXPORT_JOB_TAG, "ContentExport#export");
    }
}
