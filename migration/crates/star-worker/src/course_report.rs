//! The course report job — Canvas' `CourseReport#run_report`.
//!
//! Canvas runs the report through delayed job, so the tag is
//! `CourseReport#run_report`. The enqueue is in the **controller**, not on
//! the model: `progress.process_job(report, :run_report, { priority:
//! Delayed::LOW_PRIORITY, strand: })`
//! (`canvas-src/app/controllers/course_reports_controller.rb:130-136`).
//! `Progress#process_job` (`canvas-src/app/models/progress.rb:124-136`)
//! writes a `Progress::Work` — a `Delayed::PerformableMethod` over the
//! report and the method `:run_report` — so the delayed-job tag names the
//! target's class and the method.
//!
//! (`course_report.rb` had `handle_asynchronously :run_report` until upstream
//! commit `90797b3d` — "add progress modal to course pace download",
//! 2025-04-22 — replaced it with the progress job. At this pin there is no
//! `handle_asynchronously` left in `app/models/course_report.rb`.)
//!
//! The port enqueues that same tag
//! (`crates/star-account-reports/src/course_reports_api.rs:206-213`); this
//! module is the consume side — the handler that turns a queued row into the
//! report's file.
//!
//! # What Canvas does at the pin
//!
//! `CourseReport#run_report` (`course_report.rb:64-70`) calls `generate_report`
//! (`course_report.rb:80-96`):
//!
//! ```text
//! progress.start
//! update(workflow_state: "running", start_at: now)
//! case report_type
//! when "course_pace_docx"
//!   CoursePaceDocxGenerator.new(self, section_ids, enrollment_ids).generate(progress)
//! end
//! update(workflow_state: "complete", end_at: now)
//! progress.update_completion!(100)
//! ```
//!
//! A failure inside the generator is rescued into `workflow_state: "error"`,
//! an `end_at` and a `message` — and the job itself still succeeds
//! (`course_report.rb:92-95`). A failure outside that block is rescued by
//! `mark_as_errored` (`course_report.rb:72-78`), which sets the same `error`
//! state without an `end_at`.
//!
//! # What the generator produces
//!
//! `CoursePaceDocxGenerator`
//! (`canvas-src/lib/course_pace_docx_generator.rb:30-87`) writes one DOCX per
//! section and one per enrollment, names them `{section name}_Section_Pace`
//! and `{user name}'s_Pace`, and delivers:
//!
//! * one file — the DOCX itself;
//! * more than one — a `course_pace.zip` that holds the DOCX files;
//! * none — a failure, because with no file the generator builds its
//!   attachment from a `nil` body (`course_pace_docx_generator.rb:61-85`).
//!
//! # What the port produces — and what it does not
//!
//! The port writes **its own** DOCX: a real OOXML document, built here,
//! because Canvas fills a binary template with `docx_replace`
//! (`canvas-src/app/presenters/course_pace_presenter.rb:55-92`,
//! `course_pace_presenter.rb:402-408`) and the port has no copy of those
//! templates. **The bytes are therefore not Canvas' DOCX bytes.** What the
//! port does reproduce is the effect:
//!
//! * the report reaches a terminal state — `complete` with the file attached,
//!   or `error` with the reason;
//! * a file carrying the pace's own data is stored and attached to the report;
//! * that file is downloadable by the report's owner through the authorized
//!   file path (`star-files`: `GET /api/v1/files/{id}/download`).
//!
//! The `progress` column is the port's own — `course_reports.progress` is not
//! a Canvas column (migration 0241 adds it) — so the port sets it to 100 in
//! every terminal state, the way `crate::account_report` does.

use std::collections::HashSet;

use chrono::{Datelike, Duration, NaiveDate, Utc, Weekday};
use serde_json::Value;
use sqlx::PgPool;

use crate::handlers::{JobCtx, JobError};
use crate::zip::ZipBuilder;

/// Canvas' tag for the course report job.
pub const COURSE_REPORT_RUN_TAG: &str = "CourseReport#run_report";

/// The only report type Canvas' course report generator builds
/// (`canvas-src/app/models/course_report.rb:86-89`).
const COURSE_PACE_DOCX: &str = "course_pace_docx";

/// The content type of a Word document (OOXML).
const DOCX_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

/// The content type of a ZIP archive.
const ZIP_CONTENT_TYPE: &str = "application/zip";

/// Canvas' date format in the report
/// (`canvas-src/app/presenters/course_pace_presenter.rb:29`).
const DATE_FORMAT: &str = "%m/%d/%Y";

/// The report the job runs on (`course_reports`).
#[derive(Debug, sqlx::FromRow)]
struct ReportRow {
    id: i64,
    course_id: i64,
    user_id: i64,
    report_type: String,
    parameters: Option<String>,
}

/// The course the report is about (`courses`).
#[derive(Debug, sqlx::FromRow)]
struct CourseRow {
    id: i64,
    name: String,
    enrollment_term_id: Option<i64>,
    start_at: Option<NaiveDate>,
    settings: Option<String>,
}

/// A section of the course (`course_sections`).
#[derive(Debug, sqlx::FromRow)]
struct SectionRow {
    id: i64,
    name: String,
}

/// An enrollment of the course (`enrollments`).
#[derive(Debug, sqlx::FromRow)]
struct EnrollmentRow {
    user_id: i64,
    course_section_id: Option<i64>,
    start_at: Option<NaiveDate>,
    effective_start_at: Option<NaiveDate>,
    created_at: Option<NaiveDate>,
    user_name: String,
}

/// A course pace (`course_paces`).
#[derive(Debug, sqlx::FromRow)]
struct PaceRow {
    id: i64,
    course_section_id: Option<i64>,
    user_id: Option<i64>,
    exclude_weekends: bool,
    selected_days_to_skip: Vec<String>,
    root_account_id: i64,
}

/// One item of a pace's plan (`course_pace_module_items`).
#[derive(Debug, Clone, sqlx::FromRow)]
struct PaceItemRow {
    id: i64,
    duration: i32,
    module_id: i64,
    module_name: String,
    title: String,
    points: Option<f64>,
    published: bool,
}

/// A blackout date of the course (`blackout_dates`).
#[derive(Debug, sqlx::FromRow)]
struct BlackoutRow {
    title: String,
    start_date: NaiveDate,
    end_date: NaiveDate,
}

/// One produced file: the entry name inside the archive and the bytes.
struct Artifact {
    entry_name: String,
    bytes: Vec<u8>,
}

/// The days of the week the pace counts on.
///
/// Canvas `CoursePacesDateHelpers.business_time_config`
/// (`canvas-src/lib/course_paces_date_helpers.rb:58-77`): when the account's
/// `course_paces_skip_selected_days` feature is on the work week is the week
/// minus the skipped days, and otherwise it is the plain weekday rule
/// (`exclude_weekends`).
#[derive(Debug, Clone)]
struct WorkWeek {
    enabled: [bool; 7],
}

impl WorkWeek {
    /// Every day of the week.
    fn all_days() -> Self {
        WorkWeek { enabled: [true; 7] }
    }

    /// Monday through Friday.
    fn weekdays() -> Self {
        WorkWeek {
            enabled: [true, true, true, true, true, false, false],
        }
    }

    /// The week without the skipped days (Canvas'
    /// `%i[sun mon tue wed thu fri sat] - selected_days_to_skip`).
    fn from_skipped(skipped: &[String]) -> Self {
        let mut week = WorkWeek::all_days();
        for day in skipped {
            let index = match day.trim().to_ascii_lowercase().as_str() {
                "mon" => Some(0),
                "tue" => Some(1),
                "wed" => Some(2),
                "thu" => Some(3),
                "fri" => Some(4),
                "sat" => Some(5),
                "sun" => Some(6),
                _ => None,
            };
            if let Some(index) = index {
                week.enabled[index] = false;
            }
        }
        week
    }

    /// Is the date on a day the pace counts on?
    fn is_work_day(&self, date: NaiveDate) -> bool {
        let index = match date.weekday() {
            Weekday::Mon => 0,
            Weekday::Tue => 1,
            Weekday::Wed => 2,
            Weekday::Thu => 3,
            Weekday::Fri => 4,
            Weekday::Sat => 5,
            Weekday::Sun => 6,
        };
        self.enabled[index]
    }
}

/// A holiday is a blackout date day.
type Holidays = HashSet<NaiveDate>;

/// Is the date a day the pace counts on (a work day that is not a blackout)?
fn is_business_day(date: NaiveDate, week: &WorkWeek, holidays: &Holidays) -> bool {
    week.is_work_day(date) && !holidays.contains(&date)
}

/// Canvas `CoursePacesDateHelpers.add_days` (BusinessTime
/// `duration.business_days.after(start_date)`).
fn add_business_days(
    start: NaiveDate,
    days: i64,
    week: &WorkWeek,
    holidays: &Holidays,
) -> NaiveDate {
    if days <= 0 {
        return start;
    }
    let mut date = start;
    let mut remaining = days;
    while remaining > 0 {
        date += Duration::days(1);
        if is_business_day(date, week, holidays) {
            remaining -= 1;
        }
    }
    date
}

/// Canvas `CoursePacesDateHelpers.first_enabled_day`.
fn first_enabled_day(start: NaiveDate, week: &WorkWeek, holidays: &Holidays) -> NaiveDate {
    let mut date = start;
    while !is_business_day(date, week, holidays) {
        date += Duration::days(1);
    }
    date
}

/// Run the course report job.
///
/// The report reaches a terminal state either way: `complete` with the file
/// attached, or `error` with the reason — Canvas' own shape
/// (`canvas-src/app/models/course_report.rb:80-96`). The job itself succeeds
/// in both cases, because Canvas rescues the generator's failure inside
/// `generate_report` and the report — not the job — is what failed.
pub async fn run_report(ctx: &JobCtx<'_>) -> Result<(), JobError> {
    let report_id = ctx.target_id().ok_or_else(|| {
        JobError::Permanent(
            "CourseReport#run_report has no course report id in the job row".to_string(),
        )
    })?;

    let report = load_report(ctx.db, report_id).await?;
    let Some(report) = report else {
        // Canvas destroys the job row when the record is gone: delayed job's
        // `on_max_failures` returns true for a `RecordNotFound`
        // (`canvas-src/config/initializers/delayed_job.rb:113-118`).
        return Err(JobError::Discard(format!(
            "the course report {report_id} is gone"
        )));
    };

    // `update(workflow_state: "running", start_at: Time.zone.now)`
    // (`course_report.rb:83`).
    if let Err(error) = mark_running(ctx.db, &report).await {
        // A failure outside the generator's block is rescued by
        // `mark_as_errored` (`course_report.rb:72-78`): the error state
        // without an `end_at`.
        let _ = mark_errored(ctx.db, &report, None).await;
        return Err(error);
    }

    match generate(ctx.db, &report).await {
        Ok(()) => Ok(()),
        Err(failure) => {
            // Canvas' inner rescue (`course_report.rb:92-95`): the report goes
            // to `error` with its `end_at` and a message, and the job
            // succeeds.
            mark_failed(ctx.db, &report, &failure).await?;
            Ok(())
        }
    }
}

/// The report row, or `None` when the report is gone.
async fn load_report(db: &PgPool, report_id: i64) -> Result<Option<ReportRow>, JobError> {
    sqlx::query_as(
        "SELECT id, course_id, user_id, report_type, parameters \
         FROM course_reports WHERE id = $1",
    )
    .bind(report_id)
    .fetch_optional(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!("reading course report {report_id} failed: {error}"))
    })
}

/// `update(workflow_state: "running", start_at: now)`.
async fn mark_running(db: &PgPool, report: &ReportRow) -> Result<(), JobError> {
    sqlx::query(
        "UPDATE course_reports \
         SET workflow_state = 'running', start_at = now(), updated_at = now() \
         WHERE id = $1",
    )
    .bind(report.id)
    .execute(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "marking course report {} running failed: {error}",
            report.id
        ))
    })?;
    Ok(())
}

/// `update(workflow_state: "complete", end_at: now)` plus the file and the
/// port's own `progress`.
async fn mark_complete(
    db: &PgPool,
    report: &ReportRow,
    attachment_id: i64,
) -> Result<(), JobError> {
    sqlx::query(
        "UPDATE course_reports \
         SET workflow_state = 'complete', end_at = now(), progress = 100, \
             attachment_id = $2, updated_at = now() \
         WHERE id = $1",
    )
    .bind(report.id)
    .bind(attachment_id)
    .execute(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "completing course report {} failed: {error}",
            report.id
        ))
    })?;
    Ok(())
}

/// The inner rescue of `generate_report` (`course_report.rb:92-95`): the
/// report goes to `error` with its `end_at` and a message.
async fn mark_failed(db: &PgPool, report: &ReportRow, failure: &str) -> Result<(), JobError> {
    let message = format!(
        "Generating the report, {}, failed\n{failure}",
        report.report_type
    );
    sqlx::query(
        "UPDATE course_reports \
         SET workflow_state = 'error', end_at = now(), progress = 100, \
             message = $2, updated_at = now() \
         WHERE id = $1",
    )
    .bind(report.id)
    .bind(&message)
    .execute(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "marking course report {} errored failed: {error}",
            report.id
        ))
    })?;
    Ok(())
}

/// `mark_as_errored` (`course_report.rb:72-78`): the error state, without an
/// `end_at`.
async fn mark_errored(
    db: &PgPool,
    report: &ReportRow,
    failure: Option<&str>,
) -> Result<(), JobError> {
    sqlx::query(
        "UPDATE course_reports \
         SET workflow_state = 'error', progress = 100, updated_at = now() \
         WHERE id = $1",
    )
    .bind(report.id)
    .execute(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "marking course report {} errored failed: {error}",
            report.id
        ))
    })?;
    if let Some(failure) = failure {
        tracing::warn!(
            report = report.id,
            reason = failure,
            "the course report failed"
        );
    }
    Ok(())
}

/// `generate_report` (`course_report.rb:80-96`): build the file, store it and
/// attach it.
async fn generate(db: &PgPool, report: &ReportRow) -> Result<(), String> {
    if report.report_type != COURSE_PACE_DOCX {
        // Canvas' `case` has no other arm (`course_report.rb:86-89`): the
        // report completes with no file. The port's API only creates
        // `course_pace_docx` reports
        // (`crates/star-account-reports/src/course_reports_api.rs:65-71`).
        return Ok(());
    }

    let artifacts = build_artifacts(db, report).await?;
    if artifacts.is_empty() {
        // Canvas' generator with no file builds its attachment from a `nil`
        // body and fails (`course_pace_docx_generator.rb:61-85`).
        return Err(
            "the generator has no file to write: the report names no section and no enrollment"
                .to_string(),
        );
    }

    let (filename, bytes, content_type) = if artifacts.len() == 1 {
        let artifact = &artifacts[0];
        (
            format!("{}.docx", artifact.entry_name),
            artifact.bytes.clone(),
            DOCX_CONTENT_TYPE,
        )
    } else {
        // More than one file — Canvas writes a `course_pace.zip`
        // (`course_pace_docx_generator.rb:64-81`).
        let mut zip = ZipBuilder::new();
        for artifact in &artifacts {
            zip.add(
                format!("{}.docx", artifact.entry_name),
                artifact.bytes.clone(),
            );
        }
        (
            "course_pace.zip".to_string(),
            zip.build(Utc::now().timestamp()),
            ZIP_CONTENT_TYPE,
        )
    };

    let attachment_id = store_artifact(db, report, &filename, &bytes, content_type)
        .await
        .map_err(|error| error.message().to_string())?;
    mark_complete(db, report, attachment_id)
        .await
        .map_err(|error| error.message().to_string())
}

/// The generator: one file per section and one per enrollment
/// (`course_pace_docx_generator.rb:30-59`).
async fn build_artifacts(db: &PgPool, report: &ReportRow) -> Result<Vec<Artifact>, String> {
    let course = load_course(db, report.course_id).await?;
    let parameters = report_parameters(report);
    let section_ids = id_list(parameters.get("section_ids"));
    let enrollment_ids = id_list(parameters.get("enrollment_ids"));

    let mut artifacts: Vec<Artifact> = Vec::new();

    for section in load_sections(db, report.course_id, &section_ids).await? {
        let pace = pace_for_section(db, report.course_id, section.id).await?;
        let Some(pace) = pace else {
            return Err(format!(
                "the course {} has no pace for the section {}",
                course.name, section.name
            ));
        };
        let bytes = build_docx(db, &course, &pace, Some(&section), None).await?;
        push_artifact(
            &mut artifacts,
            format!("{}_Section_Pace", section.name),
            bytes,
        );
    }

    for enrollment in load_enrollments(db, report.course_id, &enrollment_ids).await? {
        let pace = pace_for_enrollment(db, report.course_id, &enrollment).await?;
        let Some(pace) = pace else {
            return Err(format!(
                "the course {} has no pace for the enrollment of {}",
                course.name, enrollment.user_name
            ));
        };
        let bytes = build_docx(db, &course, &pace, None, Some(&enrollment)).await?;
        push_artifact(
            &mut artifacts,
            format!("{}'s_Pace", enrollment.user_name),
            bytes,
        );
    }

    Ok(artifacts)
}

/// Add a file to the produced files.
///
/// Canvas keys the files by name (`course_pace_docx_generator.rb:44`,
/// `:58`), so a second file with the same name replaces the first one in
/// place.
fn push_artifact(artifacts: &mut Vec<Artifact>, entry_name: String, bytes: Vec<u8>) {
    if let Some(existing) = artifacts
        .iter_mut()
        .find(|artifact| artifact.entry_name == entry_name)
    {
        existing.bytes = bytes;
        return;
    }
    artifacts.push(Artifact { entry_name, bytes });
}

/// The ids of a permitted parameter (`enrollment_ids[]`, `section_ids[]`).
fn id_list(value: Option<&Value>) -> Vec<i64> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| match item {
            Value::Number(number) => number.as_i64(),
            Value::String(text) => text.parse().ok(),
            _ => None,
        })
        .collect()
}

/// The report's parameters (`course_reports.parameters`).
fn report_parameters(report: &ReportRow) -> Value {
    let Some(text) = report.parameters.as_deref() else {
        return Value::Null;
    };
    serde_json::from_str(text).unwrap_or(Value::Null)
}

/// The course the report is about.
async fn load_course(db: &PgPool, course_id: i64) -> Result<CourseRow, String> {
    sqlx::query_as(
        "SELECT id, name, enrollment_term_id, start_at::date AS start_at, \
                settings::text AS settings \
         FROM courses WHERE id = $1",
    )
    .bind(course_id)
    .fetch_optional(db)
    .await
    .map_err(|error| format!("reading the course {course_id} failed: {error}"))?
    .ok_or_else(|| format!("the course {course_id} is gone"))
}

/// Canvas `Course#restrict_enrollments_to_course_dates` — the course's
/// setting, which is true unless the course says otherwise
/// (`app/models/course.rb:449`). The port reads the same setting the pacing
/// API reads (`star-modules`: the course's `settings` JSON).
fn restrict_enrollments_to_course_dates(course: &CourseRow) -> bool {
    let Some(settings) = course.settings.as_deref() else {
        return true;
    };
    let Ok(settings) = serde_json::from_str::<Value>(settings) else {
        return true;
    };
    match settings.get("restrict_enrollments_to_course_dates") {
        Some(Value::Bool(flag)) => *flag,
        _ => true,
    }
}

/// The sections the report names (`course.course_sections.where(id: ...)`).
async fn load_sections(
    db: &PgPool,
    course_id: i64,
    section_ids: &[i64],
) -> Result<Vec<SectionRow>, String> {
    if section_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT id, name FROM course_sections WHERE course_id = $1 AND id = ANY($2) \
         ORDER BY id",
    )
    .bind(course_id)
    .bind(section_ids)
    .fetch_all(db)
    .await
    .map_err(|error| format!("reading the course {course_id} sections failed: {error}"))
}

/// The enrollments the report names (`course.enrollments.where(id: ...)`).
async fn load_enrollments(
    db: &PgPool,
    course_id: i64,
    enrollment_ids: &[i64],
) -> Result<Vec<EnrollmentRow>, String> {
    if enrollment_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT e.user_id, e.course_section_id, \
                e.start_at::date AS start_at, \
                COALESCE(e.start_at::date, cs.start_at::date, c.start_at::date, \
                         t.start_at::date, cs.created_at::date, c.created_at::date) \
                    AS effective_start_at, \
                e.created_at::date AS created_at, \
                COALESCE(u.sortable_name, u.name) AS user_name \
         FROM enrollments e \
         JOIN users u ON u.id = e.user_id \
         LEFT JOIN course_sections cs ON cs.id = e.course_section_id \
         LEFT JOIN courses c ON c.id = e.course_id \
         LEFT JOIN terms t ON t.id = c.enrollment_term_id \
         WHERE e.course_id = $1 AND e.id = ANY($2) \
         ORDER BY e.id",
    )
    .bind(course_id)
    .bind(enrollment_ids)
    .fetch_all(db)
    .await
    .map_err(|error| format!("reading the course {course_id} enrollments failed: {error}"))
}

/// The pace of a section (`CoursePace.pace_for_context`,
/// `canvas-src/app/models/course_pace.rb:471-480`): the section's own pace,
/// and the course's primary pace when the section has none.
async fn pace_for_section(
    db: &PgPool,
    course_id: i64,
    section_id: i64,
) -> Result<Option<PaceRow>, String> {
    if let Some(pace) = load_pace(db, "cpm.course_section_id = $2", course_id, section_id).await? {
        return Ok(Some(pace));
    }
    load_primary_pace(db, course_id).await
}

/// The pace of an enrollment (`canvas-src/app/models/course_pace.rb:481-492`):
/// the user's own pace, the section's pace, and the course's primary pace.
async fn pace_for_enrollment(
    db: &PgPool,
    course_id: i64,
    enrollment: &EnrollmentRow,
) -> Result<Option<PaceRow>, String> {
    if let Some(pace) = load_pace(db, "cpm.user_id = $2", course_id, enrollment.user_id).await? {
        return Ok(Some(pace));
    }
    if let Some(section_id) = enrollment.course_section_id {
        if let Some(pace) =
            load_pace(db, "cpm.course_section_id = $2", course_id, section_id).await?
        {
            return Ok(Some(pace));
        }
    }
    load_primary_pace(db, course_id).await
}

/// The course's primary pace — the one with no section and no user
/// (`canvas-src/app/models/course_pace.rb:53`).
async fn load_primary_pace(db: &PgPool, course_id: i64) -> Result<Option<PaceRow>, String> {
    sqlx::query_as(&format!(
        "{PACE_COLUMNS} \
         WHERE cpm.course_id = $1 \
           AND cpm.course_section_id IS NULL AND cpm.user_id IS NULL \
           AND cpm.workflow_state <> 'deleted' \
         ORDER BY (cpm.workflow_state = 'active' AND cpm.published_at IS NOT NULL) DESC, \
                  cpm.id ASC \
         LIMIT 1"
    ))
    .bind(course_id)
    .fetch_optional(db)
    .await
    .map_err(|error| format!("reading the course's primary pace failed: {error}"))
}

/// The first pace of a scope, published first
/// (`published.take || not_deleted.take`,
/// `canvas-src/app/models/course_pace.rb:473-479`).
async fn load_pace(
    db: &PgPool,
    scope: &str,
    course_id: i64,
    scope_id: i64,
) -> Result<Option<PaceRow>, String> {
    sqlx::query_as(&format!(
        "{PACE_COLUMNS} \
         WHERE cpm.course_id = $1 AND ({scope}) AND cpm.workflow_state <> 'deleted' \
         ORDER BY (cpm.workflow_state = 'active' AND cpm.published_at IS NOT NULL) DESC, \
                  cpm.id ASC \
         LIMIT 1"
    ))
    .bind(course_id)
    .bind(scope_id)
    .fetch_optional(db)
    .await
    .map_err(|error| format!("reading a course pace failed: {error}"))
}

/// The columns of a course pace the report reads.
const PACE_COLUMNS: &str = "SELECT cpm.id, cpm.course_section_id, cpm.user_id, \
                            cpm.exclude_weekends, cpm.selected_days_to_skip, \
                            cpm.root_account_id \
                            FROM course_paces cpm";

/// The items of a pace's plan (`course_pace.course_pace_module_items`).
///
/// Canvas orders the items by the module item's position
/// (`canvas-src/app/presenters/course_pace_presenter.rb:365-373`); the port
/// orders them by the module's position and then the item's, which is the
/// order the port's own pacing API publishes.
async fn load_pace_items(db: &PgPool, pace_id: i64) -> Result<Vec<PaceItemRow>, String> {
    sqlx::query_as(
        "SELECT cpmi.id, cpmi.duration, m.id AS module_id, m.name AS module_name, \
                COALESCE(a.title, p.title, 'Item ' || mi.item_id::text) AS title, \
                a.points_possible::float8 AS points, \
                COALESCE(a.workflow_state, p.workflow_state, 'published') = 'published' \
                    AS published \
         FROM course_pace_module_items cpmi \
         JOIN module_items mi ON mi.id = cpmi.module_item_id \
         JOIN modules m ON m.id = mi.module_id \
         LEFT JOIN assignments a ON mi.item_type = 'assignment' AND a.id = mi.item_id \
         LEFT JOIN pages p ON mi.item_type = 'page' AND p.id = mi.item_id \
         WHERE cpmi.course_pace_id = $1 \
         ORDER BY m.position, mi.position, cpmi.id",
    )
    .bind(pace_id)
    .fetch_all(db)
    .await
    .map_err(|error| format!("reading the items of course pace {pace_id} failed: {error}"))
}

/// The blackout dates of the course (`course.blackout_dates`).
///
/// The port models the `blackout_dates` table only — the calendar events that
/// Canvas adds to the blackout list (`canvas-src/lib/course_pace_due_dates_calculator.rb:79-84`)
/// are not modelled, the same gap `star-modules` records.
async fn load_blackout_dates(db: &PgPool, course_id: i64) -> Result<Vec<BlackoutRow>, String> {
    sqlx::query_as(
        "SELECT title, start_date::date AS start_date, end_date::date AS end_date \
         FROM blackout_dates \
         WHERE context_type = 'Course' AND context_id = $1 \
         ORDER BY start_date, id",
    )
    .bind(course_id)
    .fetch_all(db)
    .await
    .map_err(|error| format!("reading the blackout dates of course {course_id} failed: {error}"))
}

/// The days of the week the pace counts on.
async fn work_week(db: &PgPool, pace: &PaceRow) -> WorkWeek {
    if skip_selected_days_enabled(db, pace.root_account_id).await {
        WorkWeek::from_skipped(&pace.selected_days_to_skip)
    } else if pace.exclude_weekends {
        WorkWeek::weekdays()
    } else {
        WorkWeek::all_days()
    }
}

/// Is the account's `course_paces_skip_selected_days` feature on?
///
/// Canvas `CoursePace#skip_selected_days_enabled?`
/// (`canvas-src/app/models/course_pace.rb:459-463`).
async fn skip_selected_days_enabled(db: &PgPool, root_account_id: i64) -> bool {
    let state: Option<(String,)> = sqlx::query_as(
        "SELECT state FROM feature_flags \
         WHERE context_type = 'Account' AND context_id = $1 \
           AND feature = 'course_paces_skip_selected_days' LIMIT 1",
    )
    .bind(root_account_id)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    match state {
        Some((state,)) => matches!(state.as_str(), "on" | "allowed_on" | "enabled"),
        None => false,
    }
}

/// The blackout days of the course.
fn blackout_days(blackout_dates: &[BlackoutRow]) -> Holidays {
    let mut holidays = Holidays::new();
    for blackout in blackout_dates {
        let mut date = blackout.start_date;
        while date <= blackout.end_date {
            holidays.insert(date);
            date += Duration::days(1);
        }
    }
    holidays
}

/// The start date of the pace.
///
/// Canvas `CoursePacePresenter#as_docx`
/// (`canvas-src/app/presenters/course_pace_presenter.rb:68-69`): the
/// enrollment's own start for an enrollment context, and the pace's start
/// date otherwise (`canvas-src/app/models/course_pace.rb:296-316`).
async fn start_date(
    db: &PgPool,
    course: &CourseRow,
    pace: &PaceRow,
    enrollment: Option<&EnrollmentRow>,
) -> Result<Option<NaiveDate>, String> {
    if let Some(enrollment) = enrollment {
        if let Some(date) = enrollment_start_date(enrollment) {
            return Ok(Some(date));
        }
    }

    // The pace's own enrollment, when the pace belongs to a user.
    if let Some(user_id) = pace.user_id {
        if let Some(enrollment) = latest_student_enrollment(db, course.id, user_id).await? {
            if let Some(date) = enrollment_start_date(&enrollment) {
                return Ok(Some(date));
            }
        }
    }

    // The section the pace belongs to.
    if let Some(section_id) = pace.course_section_id {
        let section: Option<(Option<NaiveDate>,)> =
            sqlx::query_as("SELECT start_at::date AS start_at FROM course_sections WHERE id = $1")
                .bind(section_id)
                .fetch_optional(db)
                .await
                .map_err(|error| format!("reading course section {section_id} failed: {error}"))?;
        if let Some((Some(date),)) = section {
            return Ok(Some(date));
        }
    }

    // The course's date range (`CourseDateRange#start_at`,
    // `canvas-src/app/models/course_date_range.rb:27-33`).
    if restrict_enrollments_to_course_dates(course) {
        if let Some(date) = course.start_at {
            return Ok(Some(date));
        }
    }

    // Canvas reads the enrollment term without a guard, so a course without
    // one has no date range at all — and the report fails there. The port
    // says so instead of guessing a date.
    let Some(term_id) = course.enrollment_term_id else {
        return Err(format!(
            "the course {} has no enrollment term, so its pace has no start date",
            course.name
        ));
    };
    let term: Option<(Option<NaiveDate>,)> =
        sqlx::query_as("SELECT start_at::date AS start_at FROM terms WHERE id = $1")
            .bind(term_id)
            .fetch_optional(db)
            .await
            .map_err(|error| format!("reading the enrollment term {term_id} failed: {error}"))?;
    match term {
        Some((Some(date),)) => Ok(Some(date)),
        Some((None,)) => {
            // Canvas counts from today when the date range has no start
            // (`(date || today)`, `canvas-src/app/models/course_pace.rb:313-314`).
            Ok(Some(Utc::now().date_naive()))
        }
        None => Err(format!(
            "the enrollment term {term_id} of the course {} is gone",
            course.name
        )),
    }
}

/// The start of an enrollment (Canvas
/// `enrollment.start_at || max(effective_start_at, created_at)`).
fn enrollment_start_date(enrollment: &EnrollmentRow) -> Option<NaiveDate> {
    if let Some(date) = enrollment.start_at {
        return Some(date);
    }
    match (enrollment.effective_start_at, enrollment.created_at) {
        (Some(effective), Some(created)) => Some(effective.max(created)),
        (Some(effective), None) => Some(effective),
        (None, Some(created)) => Some(created),
        (None, None) => None,
    }
}

/// The course's most recent active student enrollment of a user
/// (`course.student_enrollments.order(created_at: :desc).find_by(user_id:)`,
/// `canvas-src/app/models/course_pace.rb:298`).
async fn latest_student_enrollment(
    db: &PgPool,
    course_id: i64,
    user_id: i64,
) -> Result<Option<EnrollmentRow>, String> {
    sqlx::query_as(
        "SELECT e.user_id, e.course_section_id, \
                e.start_at::date AS start_at, \
                COALESCE(e.start_at::date, cs.start_at::date, c.start_at::date, \
                         t.start_at::date, cs.created_at::date, c.created_at::date) \
                    AS effective_start_at, \
                e.created_at::date AS created_at, \
                COALESCE(u.sortable_name, u.name) AS user_name \
         FROM enrollments e \
         JOIN users u ON u.id = e.user_id \
         LEFT JOIN course_sections cs ON cs.id = e.course_section_id \
         LEFT JOIN courses c ON c.id = e.course_id \
         LEFT JOIN terms t ON t.id = c.enrollment_term_id \
         WHERE e.course_id = $1 AND e.user_id = $2 \
           AND e.role = 'student' \
           AND COALESCE(e.workflow_state, 'active') <> 'deleted' \
         ORDER BY e.created_at DESC, e.id DESC LIMIT 1",
    )
    .bind(course_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
    .map_err(|error| {
        format!("reading the student enrollment of user {user_id} in course {course_id} failed: {error}")
    })
}

/// The due date of every item of the pace.
///
/// Canvas `CoursePaceDueDatesCalculator.get_due_dates`
/// (`canvas-src/lib/course_pace_due_dates_calculator.rb:27-71`): the walk
/// starts on the first day the pace counts on and each item's due date is its
/// duration in business days after the previous one.
fn due_dates(
    items: &[PaceItemRow],
    start: Option<NaiveDate>,
    week: &WorkWeek,
    holidays: &Holidays,
) -> Vec<(i64, NaiveDate)> {
    let mut dates = Vec::new();
    let Some(mut cursor) = start else {
        return dates;
    };
    if !is_business_day(cursor, week, holidays) {
        cursor = first_enabled_day(cursor, week, holidays);
    }
    for item in items {
        let due = add_business_days(cursor, i64::from(item.duration), week, holidays);
        dates.push((item.id, due));
        cursor = due;
    }
    dates
}

/// Build the document for one pace.
///
/// The pace is rendered for one context — a section or an enrollment — and
/// the document names it (`CoursePacePresenter#as_docx`,
/// `canvas-src/app/presenters/course_pace_presenter.rb:55-92`).
async fn build_docx(
    db: &PgPool,
    course: &CourseRow,
    pace: &PaceRow,
    section: Option<&SectionRow>,
    enrollment: Option<&EnrollmentRow>,
) -> Result<Vec<u8>, String> {
    let items = load_pace_items(db, pace.id).await?;
    let blackout_dates = load_blackout_dates(db, course.id).await?;
    let holidays = blackout_days(&blackout_dates);
    let week = work_week(db, pace).await;
    let start = start_date(db, course, pace, enrollment).await?;
    let dates = due_dates(&items, start, &week, &holidays);
    let planned_end = dates.last().map(|(_, date)| *date);

    let mut body = String::new();
    body.push_str(&paragraph(&format!("Course Name: {}", course.name)));

    if let Some(enrollment) = enrollment {
        body.push_str(&paragraph(&format!(
            "Student Name: {}",
            enrollment.user_name
        )));
        body.push_str(&paragraph("On Pace"));
    } else if let Some(section) = section {
        body.push_str(&paragraph(&format!("Section Name: {}", section.name)));
    }

    if let Some(date) = start {
        body.push_str(&paragraph(&format!(
            "Start Date: {}",
            date.format(DATE_FORMAT)
        )));
    }
    if let Some(date) = planned_end {
        body.push_str(&paragraph(&format!(
            "End Date: {}",
            date.format(DATE_FORMAT)
        )));
    }
    body.push_str(&paragraph(&format!("{} Assignments", items.len())));
    if let (Some(start), Some(end)) = (start, planned_end) {
        let days = (end - start).num_days();
        body.push_str(&paragraph(&format!(
            "{} weeks, {} days",
            days.div_euclid(7),
            days.rem_euclid(7)
        )));
    }

    // The module tables (`CoursePacePresenter#make_module_table`,
    // `canvas-src/app/presenters/course_pace_presenter.rb:170-205`).
    for (_module_id, module_name, module_items) in group_by_module(&items) {
        let mut rows = vec![row(vec![cell(&format!("Module: {module_name}"))])];
        rows.push(row(vec![
            cell("Assignment Name"),
            cell("Points"),
            cell("Days"),
            cell("Due Date"),
            cell("State"),
        ]));
        for item in module_items {
            let due = dates
                .iter()
                .find(|(id, _)| *id == item.id)
                .map(|(_, date)| date.format(DATE_FORMAT).to_string());
            rows.push(row(vec![
                cell(&item.title),
                cell(&points_label(item)),
                cell(&item.duration.to_string()),
                cell(due.as_deref().unwrap_or("")),
                cell(if item.published {
                    "Published"
                } else {
                    "Unpublished"
                }),
            ]));
        }
        body.push_str(&table(&rows));
    }

    // The course table (`CoursePacePresenter#make_course_table`,
    // `canvas-src/app/presenters/course_pace_presenter.rb:207-233`).
    let mut course_rows = Vec::new();
    for blackout in &blackout_dates {
        course_rows.push(row(vec![
            cell(&format!("Black Out Dates: {}", blackout.title)),
            cell(&format!(
                "{} - {}",
                blackout.start_date.format(DATE_FORMAT),
                blackout.end_date.format(DATE_FORMAT)
            )),
        ]));
    }
    course_rows.push(row(vec![
        cell("Skipped Dates"),
        cell(&skipped_days_label(pace, &week)),
    ]));
    body.push_str(&table(&course_rows));

    Ok(docx(&body))
}

/// The items of the pace, grouped by their module.
fn group_by_module(items: &[PaceItemRow]) -> Vec<(i64, &str, Vec<&PaceItemRow>)> {
    let mut groups: Vec<(i64, &str, Vec<&PaceItemRow>)> = Vec::new();
    for item in items {
        match groups
            .iter_mut()
            .find(|(module_id, _, _)| *module_id == item.module_id)
        {
            Some((_, _, group)) => group.push(item),
            None => groups.push((item.module_id, item.module_name.as_str(), vec![item])),
        }
    }
    groups
}

/// The points of an item (Canvas `TextHelper.round_if_whole` and
/// `"#{points} #{"Point".pluralize(points)}"`,
/// `canvas-src/app/presenters/course_pace_presenter.rb:186-192`).
fn points_label(item: &PaceItemRow) -> String {
    let Some(points) = item.points else {
        // A page is a page to read, not a page to score.
        return "View".to_string();
    };
    let whole = points.fract().abs() < f64::EPSILON;
    let number = if whole {
        (points as i64).to_string()
    } else {
        format!("{points}")
    };
    let label = if whole && points == 1.0 {
        "Point"
    } else {
        "Points"
    };
    format!("{number} {label}")
}

/// The days the pace skips (Canvas `course_pace.selected_days_to_skip`).
fn skipped_days_label(pace: &PaceRow, week: &WorkWeek) -> String {
    if !pace.selected_days_to_skip.is_empty() {
        return pace
            .selected_days_to_skip
            .iter()
            .map(|day| capitalize(day))
            .collect::<Vec<String>>()
            .join("/");
    }
    // The pace skips no day of its own: the days the work week leaves out are
    // the ones that do not count.
    let names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let skipped: Vec<&str> = names
        .iter()
        .enumerate()
        .filter(|(index, _)| !week.enabled[*index])
        .map(|(_, name)| *name)
        .collect();
    if skipped.is_empty() {
        "None".to_string()
    } else {
        skipped.join("/")
    }
}

/// The first letter in upper case (Ruby's `String#capitalize`).
fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// The XML of a paragraph.
fn paragraph(text: &str) -> String {
    format!(
        "<w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
        xml_escape(text)
    )
}

/// The XML of a table cell.
fn cell(text: &str) -> String {
    format!("<w:tc>{}</w:tc>", paragraph(text))
}

/// The XML of a table row.
fn row(cells: Vec<String>) -> String {
    format!("<w:tr>{}</w:tr>", cells.concat())
}

/// The XML of a table.
fn table(rows: &[String]) -> String {
    format!("<w:tbl>{}</w:tbl>", rows.concat())
}

/// The text of an XML node, escaped.
fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(character),
        }
    }
    out
}

/// The bytes of a Word document with the body.
///
/// A DOCX is a ZIP with three parts: the content types, the package
/// relationships and the document itself (`[Content_Types].xml`,
/// `_rels/.rels`, `word/document.xml`).
fn docx(body: &str) -> Vec<u8> {
    const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;
    const RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

    let document = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
         <w:body>{body}<w:sectPr/></w:body></w:document>"
    );

    let mut zip = ZipBuilder::new();
    zip.add("[Content_Types].xml", CONTENT_TYPES.as_bytes().to_vec());
    zip.add("_rels/.rels", RELS.as_bytes().to_vec());
    zip.add("word/document.xml", document.into_bytes());
    zip.build(Utc::now().timestamp())
}

/// Store the file and attach it to the report.
///
/// Canvas attaches the file to the report
/// (`canvas-src/lib/course_pace_docx_generator.rb:83-86`), so the report's
/// `attachment_id` names an `attachments` row — and the port's foreign key
/// says the same (`fk_course_reports_attachment_id`,
/// `migration/crates/star-db/migrations/0227_canvas_schema_foreign_keys.sql:146`).
///
/// The port keeps two tables for one file: `attachments` carries Canvas'
/// shape and `files` is the table the download path serves (`star-files`:
/// `GET /api/v1/files/{id}/download`). So the file is written to both, the
/// `files` row names the attachment it belongs to, and the bytes are stored
/// once — under the key the attachment id and the file name name, the key
/// Canvas' file store uses.
///
/// # The pair is created once
///
/// Canvas builds a **new** attachment on every run
/// (`course_pace_docx_generator.rb:83-86`) and repoints the report at it, so a
/// second run of the same report leaves the first attachment behind. The port
/// does not: a run that finds the report's attachment already there reuses it
/// and stores the bytes again under the same key. That is what keeps a retried
/// job, a job whose worker died after the claim and a repeated delivery of the
/// same work from leaving **two** downloadable files for **one** report.
///
/// The observable effect is the same either way — the report carries one file
/// and the file is the one the owner downloads — and the port's rows stay one
/// attachment and one file per report.
async fn store_artifact(
    db: &PgPool,
    report: &ReportRow,
    filename: &str,
    bytes: &[u8],
    content_type: &str,
) -> Result<i64, JobError> {
    let md5 = star_storage::md5_hex(bytes);

    let attachment_id = match find_attachment(db, report.id).await? {
        Some(id) => id,
        None => {
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO attachments (context_id, context_type, size, content_type, filename, \
                                         uuid, display_name, created_at, updated_at, workflow_state, \
                                         user_id, file_state, md5, modified_at, category, \
                                         visibility_level) \
         VALUES ($1, 'CourseReport', $2, $3, $4, gen_random_uuid()::text, $4, now(), now(), \
                 'available', $5, 'available', $6, now(), 'uncategorized', 'inherit') \
         RETURNING id",
            )
            .bind(report.id)
            .bind(bytes.len() as i64)
            .bind(content_type)
            .bind(filename)
            .bind(report.user_id)
            .bind(&md5)
            .fetch_one(db)
            .await
            .map_err(|error| {
                JobError::Retryable(format!(
                    "creating the attachment of course report {} failed: {error}",
                    report.id
                ))
            })?;
            id
        }
    };

    // The downloadable file. Its `context_type` is the report, so the file
    // stays out of the course's file listing the way Canvas keeps a
    // report's attachment out of it (`star-files`: the listing answers the
    // course's own attachments).
    let file_id = match find_file(db, attachment_id).await? {
        Some(id) => id,
        None => {
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO files (course_id, uploader_id, filename, display_name, content_type, \
                            size, folder, file_state, context_type, context_id, \
                            attachment_id, modified_at) \
         VALUES ($1, $2, $3, $3, $4, $5, 'unfiled', 'available', 'CourseReport', $6, $7, now()) \
         RETURNING id",
            )
            .bind(report.course_id)
            .bind(report.user_id)
            .bind(filename)
            .bind(content_type)
            .bind(bytes.len() as i64)
            .bind(report.id)
            .bind(attachment_id)
            .fetch_one(db)
            .await
            .map_err(|error| {
                JobError::Retryable(format!(
                    "creating the file of course report {} failed: {error}",
                    report.id
                ))
            })?;
            id
        }
    };

    let store = star_storage::global_store()
        .map_err(|error| JobError::Retryable(format!("the byte store is not usable: {error}")))?;
    let key = store.attachment_key(attachment_id, filename);
    store
        .put(&key, bytes, Some(content_type))
        .await
        .map_err(|error| {
            JobError::Retryable(format!(
                "storing the file of course report {} failed: {error}",
                report.id
            ))
        })?;

    sqlx::query(
        "UPDATE attachments \
         SET storage_key = $2, size = $3, md5 = $4, filename = $5, display_name = $5, \
             content_type = $6, updated_at = now() \
         WHERE id = $1",
    )
    .bind(attachment_id)
    .bind(&key)
    .bind(bytes.len() as i64)
    .bind(&md5)
    .bind(filename)
    .bind(content_type)
    .execute(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "recording the attachment of course report {} failed: {error}",
            report.id
        ))
    })?;

    sqlx::query(
        "UPDATE files \
         SET storage_key = $2, size = $3, md5 = $4, file_state = 'available', \
             filename = $5, display_name = $5, content_type = $6, updated_at = now() \
         WHERE id = $1",
    )
    .bind(file_id)
    .bind(&key)
    .bind(bytes.len() as i64)
    .bind(&md5)
    .bind(filename)
    .bind(content_type)
    .execute(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "recording the file of course report {} failed: {error}",
            report.id
        ))
    })?;

    Ok(attachment_id)
}

/// The report's attachment, when a run already made one.
///
/// The attachment's context is the report (`canvas-src/lib/course_pace_docx_generator.rb:83`),
/// so the report owns it and the port finds it by that context.
///
/// The state is compared NULL-safely: a row whose state was never written is
/// still the report's attachment, and a row that cannot be seen here would be
/// a second attachment for the same report.
async fn find_attachment(db: &PgPool, report_id: i64) -> Result<Option<i64>, JobError> {
    sqlx::query_scalar(
        "SELECT id FROM attachments \
         WHERE context_type = 'CourseReport' AND context_id = $1 \
           AND (workflow_state IS NULL OR workflow_state <> 'deleted') \
         ORDER BY id LIMIT 1",
    )
    .bind(report_id)
    .fetch_optional(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "reading the attachment of course report {report_id} failed: {error}"
        ))
    })
}

/// The file that belongs to an attachment, when a run already made one.
async fn find_file(db: &PgPool, attachment_id: i64) -> Result<Option<i64>, JobError> {
    sqlx::query_scalar(
        "SELECT id FROM files \
         WHERE attachment_id = $1 AND (workflow_state IS NULL OR workflow_state <> 'deleted') \
         ORDER BY id LIMIT 1",
    )
    .bind(attachment_id)
    .fetch_optional(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "reading the file of attachment {attachment_id} failed: {error}"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holidays() -> Holidays {
        Holidays::new()
    }

    #[test]
    fn the_work_week_is_monday_to_friday_without_the_weekends() {
        let week = WorkWeek::weekdays();
        assert!(week.is_work_day(NaiveDate::from_ymd_opt(2026, 1, 5).unwrap()));
        assert!(!week.is_work_day(NaiveDate::from_ymd_opt(2026, 1, 10).unwrap()));
    }

    #[test]
    fn the_skipped_days_come_out_of_the_week() {
        let week = WorkWeek::from_skipped(&["sat".to_string(), "sun".to_string()]);
        assert!(week.is_work_day(NaiveDate::from_ymd_opt(2026, 1, 9).unwrap()));
        assert!(!week.is_work_day(NaiveDate::from_ymd_opt(2026, 1, 10).unwrap()));
        assert!(!week.is_work_day(NaiveDate::from_ymd_opt(2026, 1, 11).unwrap()));
    }

    #[test]
    fn a_blackout_day_is_not_a_day_the_pace_counts_on() {
        let week = WorkWeek::weekdays();
        let mut holidays = holidays();
        holidays.insert(NaiveDate::from_ymd_opt(2026, 1, 7).unwrap());
        assert!(!is_business_day(
            NaiveDate::from_ymd_opt(2026, 1, 7).unwrap(),
            &week,
            &holidays
        ));
    }

    #[test]
    fn the_due_date_is_the_duration_in_business_days() {
        let week = WorkWeek::weekdays();
        let holidays = holidays();
        // Monday + 2 business days is Wednesday.
        let due = add_business_days(
            NaiveDate::from_ymd_opt(2026, 1, 5).unwrap(),
            2,
            &week,
            &holidays,
        );
        assert_eq!(due, NaiveDate::from_ymd_opt(2026, 1, 7).unwrap());
    }

    #[test]
    fn the_due_date_skips_the_weekend() {
        let week = WorkWeek::weekdays();
        let holidays = holidays();
        // Friday + 1 business day is Monday.
        let due = add_business_days(
            NaiveDate::from_ymd_opt(2026, 1, 9).unwrap(),
            1,
            &week,
            &holidays,
        );
        assert_eq!(due, NaiveDate::from_ymd_opt(2026, 1, 12).unwrap());
    }

    #[test]
    fn the_first_enabled_day_moves_past_a_skipped_day() {
        let week = WorkWeek::weekdays();
        let holidays = holidays();
        let first = first_enabled_day(
            NaiveDate::from_ymd_opt(2026, 1, 10).unwrap(),
            &week,
            &holidays,
        );
        assert_eq!(first, NaiveDate::from_ymd_opt(2026, 1, 12).unwrap());
    }

    #[test]
    fn the_due_dates_walk_the_plan_in_order() {
        let week = WorkWeek::weekdays();
        let holidays = holidays();
        let items = vec![
            PaceItemRow {
                id: 1,
                duration: 1,
                module_id: 1,
                module_name: "Module 1".to_string(),
                title: "First".to_string(),
                points: Some(5.0),
                published: true,
            },
            PaceItemRow {
                id: 2,
                duration: 2,
                module_id: 1,
                module_name: "Module 1".to_string(),
                title: "Second".to_string(),
                points: Some(2.5),
                published: false,
            },
        ];
        let dates = due_dates(
            &items,
            Some(NaiveDate::from_ymd_opt(2026, 1, 5).unwrap()),
            &week,
            &holidays,
        );
        assert_eq!(dates.len(), 2);
        assert_eq!(dates[0].1, NaiveDate::from_ymd_opt(2026, 1, 6).unwrap());
        assert_eq!(dates[1].1, NaiveDate::from_ymd_opt(2026, 1, 8).unwrap());
    }

    #[test]
    fn the_points_are_written_the_way_canvas_writes_them() {
        let item = PaceItemRow {
            id: 1,
            duration: 1,
            module_id: 1,
            module_name: "Module 1".to_string(),
            title: "First".to_string(),
            points: Some(5.0),
            published: true,
        };
        assert_eq!(points_label(&item), "5 Points");

        let single = PaceItemRow {
            points: Some(1.0),
            ..item.clone()
        };
        assert_eq!(points_label(&single), "1 Point");

        let half = PaceItemRow {
            points: Some(2.5),
            ..item.clone()
        };
        assert_eq!(points_label(&half), "2.5 Points");

        let page = PaceItemRow {
            points: None,
            ..item
        };
        assert_eq!(points_label(&page), "View");
    }

    #[test]
    fn the_document_is_a_docx_with_the_three_parts() {
        let bytes = docx(&paragraph("Course Name: Example"));
        let entries = crate::zip::read_archive(&bytes).expect("the archive reads");
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["[Content_Types].xml", "_rels/.rels", "word/document.xml"]
        );
        let document = crate::zip::entry_bytes(&entries, "word/document.xml").expect("the part");
        let document = String::from_utf8(document.to_vec()).expect("the part is text");
        assert!(document.contains("Course Name: Example"));
    }

    #[test]
    fn the_text_of_the_document_is_escaped() {
        let body = paragraph("a & b < c");
        assert!(body.contains("a &amp; b &lt; c"));
    }

    #[test]
    fn the_permitted_parameters_are_read_as_id_lists() {
        let parameters = serde_json::json!({
            "enrollment_ids": [1, "2"],
            "section_ids": [7],
        });
        assert_eq!(id_list(parameters.get("enrollment_ids")), vec![1, 2]);
        assert_eq!(id_list(parameters.get("section_ids")), vec![7]);
        assert!(id_list(parameters.get("missing")).is_empty());
    }
}
