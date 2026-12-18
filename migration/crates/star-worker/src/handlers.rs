//! The handler registry — the `handler` string names the work to do.
//!
//! Canvas stores the object that performs the work in the `handler` column
//! (`canvas-src/db/migrate/20101216224513_create_delayed_jobs.rb:31-32`) and
//! the human-readable `Class#method` name in `tag` (`:49`). The port writes
//! the `Class#method` string into both columns, so the worker's tag is the
//! `handler` string when it is set and the `tag` otherwise.
//!
//! A handler that the port cannot run yet must still exist and must report
//! the work as **not implemented** — a job that silently succeeds is a lie
//! the Jobs API then shows as a completed export.
//!
//! # The course content export
//!
//! The course content export runs for real now. The three pieces the seam
//! needed are in place:
//!
//! 1. **Producer (star-content).** `POST /courses/{courseId}/content_exports`
//!    writes a `content_exports` row with `workflow_state = 'created'`
//!    (`crates/star-content/src/content_exports.rs`) and enqueues the export
//!    job through `star_jobs::enqueue_content_export` — the one canonical
//!    enqueue entry point. Canvas runs the export through delayed job
//!    (`canvas-src/app/models/content_export.rb:172`:
//!    `handle_asynchronously :export, priority: Delayed::LOW_PRIORITY,
//!    max_attempts: 1, on_permanent_failure: :fail_with_error!`), so the tag
//!    is `ContentExport#export` (the method `:export`) and the handler payload
//!    names the export row.
//! 2. **Archive writer.** `crate::course_export` builds the archive — a ZIP
//!    holding the course's content and the cartridge manifest
//!    `imsmanifest.xml` (`canvas-src/lib/cc/cc_helper.rb:90`) — and stores it
//!    through `star-storage`.
//! 3. **Artifact target.** The archive is a file in the course's context, so
//!    the download goes through the authorized path of every other course
//!    file (`star-files`: `GET /api/v1/files/{id}/download`) and the export
//!    row records the artifact in its `settings`.
//!
//! # The course copy
//!
//! The course copy runs for real too. Canvas copies a course through a
//! `ContentMigration` (`canvas-src/app/controllers/courses_controller.rb:3013-3095`)
//! whose job is `ContentMigration#import_content`
//! (`canvas-src/app/models/content_migration.rb:430`); the port runs the same
//! tag in `crate::course_copy`, and the copy consumes the archive the course
//! export already produced instead of building an export of its own.

use serde_json::Value;
use sqlx::PgPool;

/// Why a handler failed.
#[derive(Debug)]
pub enum JobError {
    /// The work failed but may succeed on a later attempt.
    Retryable(String),
    /// The work can never succeed as it was requested.
    Permanent(String),
    /// The record the work was on is gone, so the work can never succeed and
    /// the job row is destroyed instead of being kept for inspection.
    ///
    /// Canvas destroys such a row: `Delayed::Worker.on_max_failures` returns
    /// true when the failure is a `Delayed::Backend::RecordNotFound`
    /// (`canvas-src/config/initializers/delayed_job.rb:113-118`).
    Discard(String),
}

impl JobError {
    /// The message recorded in `last_error`.
    pub fn message(&self) -> &str {
        match self {
            Self::Retryable(message) | Self::Permanent(message) | Self::Discard(message) => message,
        }
    }
}

/// The context a handler runs in.
pub struct JobCtx<'a> {
    /// The database the handler works against.
    pub db: &'a PgPool,
    /// The id of the job row.
    pub job_id: i64,
    /// The queue table the row came from.
    pub queue: &'static str,
    /// The resolved job tag, e.g. `AccountReport#generate`.
    pub tag: String,
    /// The user the job was enqueued for.
    pub user_id: Option<i64>,
    /// The Canvas context type the job belongs to (`AccountReport`, …).
    pub context_type: Option<String>,
    /// The Canvas context id the job belongs to.
    pub context_id: Option<i64>,
    /// The handler payload, parsed from the arguments after the tag.
    pub payload: Value,
}

impl JobCtx<'_> {
    /// The id the handler works on: the job's context id, or the `id` in the
    /// payload.
    pub fn target_id(&self) -> Option<i64> {
        self.context_id
            .or_else(|| self.payload.get("id").and_then(Value::as_i64))
    }
}

/// Run the handler the tag names.
///
/// The registry is an explicit match rather than a map so that every tag the
/// port knows about — runnable or not — is visible in one place.
pub async fn dispatch(ctx: &JobCtx<'_>) -> Result<(), JobError> {
    match ctx.tag.as_str() {
        "AccountReport#delete_account_report_rows" => delete_account_report_rows(ctx).await,
        "OutcomeImport::run" => outcome_import_run(ctx).await,
        // Canvas' tag for the account report job:
        // `handle_asynchronously :run_report`
        // (`canvas-src/app/models/account_report.rb:131`).
        "AccountReport#run_report" => crate::account_report::run_report(ctx).await,
        // Canvas' tag for the course content export:
        // `handle_asynchronously :export`
        // (`canvas-src/app/models/content_export.rb:172`).
        "ContentExport#export" => crate::course_export::export_content(ctx).await,
        // Canvas' tag for the course copy:
        // `delay(**queue_opts, on_permanent_failure: :fail_with_error!).import_content`
        // (`canvas-src/app/models/content_migration.rb:430`). The tag is the
        // same string as `crate::course_copy::CONTENT_MIGRATION_IMPORT_TAG` —
        // the registry's unit test keeps the two in step.
        "ContentMigration#import_content" => crate::course_copy::import_content(ctx).await,
        // Canvas' tag for the course report:
        // `progress.process_job(report, :run_report, ...)`
        // (`canvas-src/app/controllers/course_reports_controller.rb:130-136`).
        "CourseReport#run_report" => crate::course_report::run_report(ctx).await,
        // Canvas' tag for the grade posting:
        // `progress.process_job(assignment, :post_submissions, ...)`
        // (`canvas-src/app/graphql/mutations/post_assignment_grades.rb:73`).
        "AbstractAssignment#post_submissions" => crate::grading::post_submissions(ctx).await,
        // Canvas' tag for the grade hiding:
        // `progress.process_job(assignment, :hide_submissions, ...)`
        // (`canvas-src/app/graphql/mutations/hide_assignment_grades.rb:62`).
        "AbstractAssignment#hide_submissions" => crate::grading::hide_submissions(ctx).await,
        // Canvas' tag for the bulk grade update:
        // `progress.process_job(self, :process_bulk_update, ...)`
        // (`canvas-src/app/models/submission.rb:3387`).
        "Submission#process_bulk_update" => crate::grading::process_bulk_update(ctx).await,
        other => Err(not_implemented(other)),
    }
}

/// The failure a tag that the port cannot run produces.
///
/// The message is stored in `last_error`, so the Jobs API shows exactly what
/// is missing instead of a job that looks finished.
pub fn not_implemented(tag: &str) -> JobError {
    let detail = match tag {
        "AccountReport#generate" => {
            "the port runs the account report under Canvas' tag AccountReport#run_report"
        }
        "ContentMigration#import_content" => {
            "the port runs the course copy under Canvas' tag ContentMigration#import_content"
        }
        "ContentExport#export_content" => {
            "the port runs the course content export under Canvas' tag ContentExport#export"
        }
        // Canvas' tag for the SIS import is `SisBatch.process_all_for_account`
        // — a dot, because the job runs a class method
        // (`canvas-src/app/models/sis_batch.rb:181`; delayed job's
        // `Delayed::PerformableMethod#display_name` writes `Class.method` for a
        // module and `Class#method` for an instance).
        "SisBatch.process_all_for_account" | "SisBatch#process_all_for_account" => {
            "star-lms has no SIS CSV importer and no file byte storage"
        }
        "AccountNotification#create_alert" => {
            "star-lms has no notification delivery (no mailer)"
        }
        "BounceNotificationProcessor#process" => {
            "star-lms has no notification delivery (no mailer)"
        }
        "Delayed::Job" => {
            "the Delayed::Job queue record is not executable work; star-lms has no periodic job runner"
        }
        "PeriodicJobs" => "star-lms has no periodic job scheduler",
        _ => "no handler is registered for this job tag",
    };

    JobError::Permanent(format!("not implemented: {tag} ({detail})"))
}

/// `AccountReport#delete_account_report_rows`
///
/// Canvas (`canvas-src/app/models/account_report.rb:94-96`) deletes the rows
/// of the report in batches of 10 000. The port has the `account_report_rows`
/// table, so this handler runs for real.
async fn delete_account_report_rows(ctx: &JobCtx<'_>) -> Result<(), JobError> {
    let report_id = ctx.target_id().ok_or_else(|| {
        JobError::Permanent(
            "AccountReport#delete_account_report_rows has no account report id in the job row"
                .to_string(),
        )
    })?;

    sqlx::query("DELETE FROM account_report_rows WHERE account_report_id = $1")
        .bind(report_id)
        .execute(ctx.db)
        .await
        .map_err(|error| {
            JobError::Retryable(format!("deleting account report rows failed: {error}"))
        })?;

    Ok(())
}

/// `OutcomeImport::run`
///
/// The port processes an outcome import synchronously when it is created
/// (`crates/star-outcomes/src/outcomes_api.rs:824` writes the row with
/// `workflow_state = 'processed'`), so the job row is the record of work that
/// is already done. The handler verifies that and completes the job; an
/// import that is not processed yet fails as not implemented rather than
/// claiming success.
async fn outcome_import_run(ctx: &JobCtx<'_>) -> Result<(), JobError> {
    let import_id = ctx.target_id().ok_or_else(|| {
        JobError::Permanent(
            "OutcomeImport::run has no outcome import id in the job row".to_string(),
        )
    })?;

    let row: Option<(String,)> =
        sqlx::query_as("SELECT workflow_state FROM outcome_imports WHERE id = $1")
            .bind(import_id)
            .fetch_optional(ctx.db)
            .await
            .map_err(|error| {
                JobError::Retryable(format!(
                    "reading outcome import {import_id} failed: {error}"
                ))
            })?;

    match row {
        Some((state,)) if state == "processed" => Ok(()),
        Some((state,)) => Err(JobError::Permanent(format!(
            "not implemented: OutcomeImport::run (outcome import {import_id} is '{state}'; \
             star-lms imports outcomes synchronously at request time and has no background \
             outcome importer)"
        ))),
        None => Err(JobError::Permanent(format!(
            "not implemented: OutcomeImport::run (outcome import {import_id} does not exist)"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_tags_report_not_implemented() {
        let error = not_implemented("AccountReport#generate");
        assert!(matches!(error, JobError::Permanent(_)));
        assert!(error
            .message()
            .starts_with("not implemented: AccountReport#generate"));
    }

    #[test]
    fn the_sis_import_is_named_the_way_canvas_names_it() {
        // Canvas runs the SIS import as a class method, so delayed job's tag
        // is `SisBatch.process_all_for_account` — with a dot.
        let error = not_implemented("SisBatch.process_all_for_account");
        assert!(error.message().contains("star-lms has no SIS CSV importer"));
    }

    #[test]
    fn unknown_tags_report_not_implemented() {
        let error = not_implemented("Some::Unknown#method");
        assert!(matches!(error, JobError::Permanent(_)));
        assert!(error.message().contains("no handler is registered"));
    }
}
