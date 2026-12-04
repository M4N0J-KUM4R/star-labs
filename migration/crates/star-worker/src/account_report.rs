//! The account report job — Canvas' `AccountReport#run_report`.
//!
//! Canvas runs an account report through delayed job
//! (`canvas-src/app/models/account_report.rb:131-135`) and the job produces
//! the report:
//!
//! ```ruby
//! def run_report(type = nil, attempt: 1)
//!   …
//!   if AccountReport.available_reports[self.report_type]
//!     begin
//!       AccountReports.generate_report(self, attempt:)
//!     rescue
//!       mark_as_errored
//!     end
//!   else
//!     mark_as_errored
//!   end
//! end
//! ```
//! (`canvas-src/app/models/account_report.rb:114-129`).
//!
//! `AccountReports.generate_report`
//! (`canvas-src/gems/plugins/account_reports/lib/account_reports.rb:110-137`)
//! is the work, and it has three outcomes that a client can observe:
//!
//! - the report ran: the rows are in `account_report_rows`, the CSV is the
//!   report's attachment, the report is `complete` with `progress = 100`, and
//!   the user gets the **"Report Generated"** notification
//!   (`…/account_reports.rb:282-287`);
//! - the report failed: the report is `error`, the message is "Generating the
//!   report, {title}, failed." and the user gets the **"Report Generation
//!   Failed"** notification (`…/account_reports.rb:266-274`);
//! - the report was aborted or deleted while it ran: the report keeps that
//!   state, the message is "Generating the report, {title}, stopped." and the
//!   user gets the **"Report Generation Failed"** notification
//!   (`…/account_reports.rb:113-116,260-262`).
//!
//! The effect of the job is the report — the file, the rows and the
//! notification. The queue row is only the pending-work record.
//!
//! # The report types
//!
//! Canvas registers every report type in `AccountReports::REPORTS`
//! (`canvas-src/gems/plugins/account_reports/lib/account_reports/default.rb:26-118`).
//! The worker runs the two course reports, whose rows the port's own schema
//! holds:
//!
//! - `public_courses_csv` — the root account's public courses
//!   (`…/course_reports.rb:46-47`),
//! - `unpublished_courses_csv` — the root account's courses that are not
//!   published yet (`…/course_reports.rb:50-51`).
//!
//! Every other report type is reported as a failure, exactly as Canvas reports
//! a report it cannot build: the report goes to `error` and the user is told
//! the report failed. The types that are still missing are listed in the
//! ledger.

use chrono::{NaiveDateTime, Utc};
use serde_json::{Map, Value};
use sqlx::PgPool;

use crate::handlers::{JobCtx, JobError};

/// Canvas' CSV content type for a report
/// (`canvas-src/gems/plugins/account_reports/lib/account_reports.rb:196`).
const CSV_CONTENT_TYPE: &str = "text/csv";

/// The report type of the public courses report.
const PUBLIC_COURSES_CSV: &str = "public_courses_csv";

/// The report type of the unpublished courses report.
const UNPUBLISHED_COURSES_CSV: &str = "unpublished_courses_csv";

/// Canvas' subject of the notification that a report was generated
/// (`canvas-src/app/messages/notification_types.yml:225-226`).
const REPORT_GENERATED: &str = "Report Generated";

/// Canvas' subject of the notification that a report failed
/// (`canvas-src/app/messages/notification_types.yml:227-228`).
const REPORT_GENERATION_FAILED: &str = "Report Generation Failed";

/// Canvas' message of a report that ran
/// (`canvas-src/config/locales/en-GB.yml:775`).
const REPORT_MESSAGE: &str = "%{type} report successfully generated with the following settings. Account: %{account}; %{options}";

/// Canvas' message of a report that failed
/// (`canvas-src/gems/plugins/account_reports/lib/account_reports.rb:271`).
const FAILED_MESSAGE: &str = "Generating the report, %{title}, failed.";

/// Canvas' message of a report that was stopped
/// (`canvas-src/gems/plugins/account_reports/lib/account_reports.rb:114`).
const STOPPED_MESSAGE: &str = "Generating the report, %{title}, stopped.";

/// Canvas' extra text of a report that failed
/// (`canvas-src/gems/plugins/account_reports/lib/account_reports.rb:243`).
const FAILED_EXTRA_TEXT: &str = "Failed, the report failed to generate a file. Please try again.";

/// Canvas' extra text of a report that was stopped
/// (`canvas-src/gems/plugins/account_reports/lib/account_reports.rb:261`).
const STOPPED_EXTRA_TEXT: &str = "Report has been aborted";

/// Run `AccountReport#run_report`.
pub async fn run_report(ctx: &JobCtx<'_>) -> Result<(), JobError> {
    let report_id = ctx.target_id().ok_or_else(|| {
        JobError::Permanent(
            "AccountReport#run_report has no account report id in the job row".to_string(),
        )
    })?;

    let report = load_report(ctx.db, report_id).await?;
    let Some(report) = report else {
        // Canvas destroys the job row when the record the work was on is gone
        // (`canvas-src/config/initializers/delayed_job.rb:113-118`).
        return Err(JobError::Discard(format!(
            "the account report {report_id} is gone"
        )));
    };

    // A report that was aborted or deleted keeps that state: Canvas raises
    // `ReportStopped` and `finalize_report` writes only the message
    // (`…/account_reports.rb:113-116,260-262`).
    if report.workflow_state == "aborted" || report.workflow_state == "deleted" {
        finalize_stopped(ctx.db, &report).await?;
        return Ok(());
    }

    // Canvas: `account_report.update(workflow_state: "running", start_at: Time.zone.now)`
    // (`…/account_reports.rb:118`).
    mark_running(ctx.db, report.id).await?;

    match build_report(ctx.db, &report).await {
        Ok(bytes) => finish_report(ctx.db, &report, &bytes).await?,
        Err(reason) => fail_report(ctx.db, &report, &reason).await?,
    }

    Ok(())
}

/// A row of `account_reports`.
#[derive(Debug, sqlx::FromRow)]
struct ReportRow {
    id: i64,
    user_id: i64,
    account_id: i64,
    report_type: String,
    workflow_state: String,
    parameters: Option<String>,
    attachment_id: Option<i64>,
}

/// A course row of a course report.
#[derive(Debug, sqlx::FromRow)]
struct CourseRow {
    id: i64,
    sis_source_id: Option<String>,
    course_code: String,
    name: String,
    start_local: Option<NaiveDateTime>,
    end_local: Option<NaiveDateTime>,
    offset_seconds: Option<i32>,
    restrict_dates: bool,
}

/// Load the report the job works on.
async fn load_report(db: &PgPool, report_id: i64) -> Result<Option<ReportRow>, JobError> {
    sqlx::query_as(
        "SELECT id, user_id, account_id, report_type, workflow_state, parameters, attachment_id
           FROM account_reports
          WHERE id = $1",
    )
    .bind(report_id)
    .fetch_optional(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "reading the account report {report_id} failed: {error}"
        ))
    })
}

/// Mark the report as running.
async fn mark_running(db: &PgPool, report_id: i64) -> Result<(), JobError> {
    sqlx::query(
        "UPDATE account_reports
            SET workflow_state = 'running', start_at = $2, updated_at = $2
          WHERE id = $1",
    )
    .bind(report_id)
    .bind(Utc::now().naive_utc())
    .execute(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "starting the account report {report_id} failed: {error}"
        ))
    })?;
    Ok(())
}

/// Build the report: the rows and the CSV they are written as.
async fn build_report(db: &PgPool, report: &ReportRow) -> Result<Vec<u8>, String> {
    let rows = match report.report_type.as_str() {
        PUBLIC_COURSES_CSV => course_rows(db, report, true).await?,
        UNPUBLISHED_COURSES_CSV => course_rows(db, report, false).await?,
        other => {
            return Err(format!(
                "star-lms has no report builder for the {other} report"
            ))
        }
    };
    Ok(to_csv(&rows))
}

/// Canvas `AccountReports::CourseReports#csv`.
///
/// The headers are `id, sis id, short name, name, start date, end date`
/// (`canvas-src/gems/plugins/account_reports/lib/account_reports/course_reports.rb:96-102`)
/// and the row holds the course's id, its SIS id, its short name, its name and
/// — only when the course restricts enrollment to its dates — its start and
/// end date (`…/course_reports.rb:107-122`).
///
/// `public_only` picks the report: the public courses report is the courses
/// with `is_public` (`…/course_reports.rb:46-47`), the unpublished courses
/// report is the courses whose workflow state is `claimed` or `created`
/// (`…/course_reports.rb:50-51`).
async fn course_rows(
    db: &PgPool,
    report: &ReportRow,
    public_only: bool,
) -> Result<Vec<Vec<String>>, String> {
    let root_id = root_account_id(db, report.account_id).await?;
    let time_zone = account_time_zone(db, root_id).await?;
    let term_id = term_parameter(report);
    let is_root = report.account_id == root_id;

    // The report's own filter: the public courses report lists the public
    // courses, the unpublished courses report the ones that are not published
    // yet.
    let report_scope = if public_only {
        "c.is_public = true AND c.workflow_state <> 'deleted'"
    } else {
        "c.workflow_state IN ('claimed', 'created')"
    };

    // The courses of the account the report runs on: the root account's
    // courses, or — for a sub account — the courses associated with it
    // (`add_course_sub_account_scope`,
    // `canvas-src/gems/plugins/account_reports/lib/account_reports/report_helper.rb:140-152`).
    //
    // The two shapes bind a different number of parameters, so each one gets
    // its own statement: PostgreSQL needs every bound parameter to be used
    // and to have a type it can infer.
    let result: Result<Vec<CourseRow>, sqlx::Error> = if is_root {
        let sql = format!(
            r#"
            WITH RECURSIVE account_tree AS (
                SELECT id FROM accounts WHERE id = $1
                UNION ALL
                SELECT a.id FROM accounts a JOIN account_tree t ON a.parent_account_id = t.id
            )
            SELECT c.id,
                   c.sis_source_id,
                   c.course_code,
                   c.name,
                   c.start_at AT TIME ZONE $3 AS start_local,
                   c.end_at AT TIME ZONE $3 AS end_local,
                   (EXTRACT(EPOCH FROM ((c.start_at AT TIME ZONE $3) - (c.start_at AT TIME ZONE 'UTC')))::int)
                       AS offset_seconds,
                   COALESCE(c.restrict_enrollments_to_course_dates, false) AS restrict_dates
              FROM courses c
             WHERE c.account_id IN (SELECT id FROM account_tree)
               AND ($2::bigint IS NULL OR c.enrollment_term_id = $2)
               AND ({report_scope})
             ORDER BY c.id
            "#
        );
        sqlx::query_as::<_, CourseRow>(&sql)
            .bind(root_id)
            .bind(term_id)
            .bind(&time_zone)
            .fetch_all(db)
            .await
    } else {
        let sql = format!(
            r#"
            SELECT c.id,
                   c.sis_source_id,
                   c.course_code,
                   c.name,
                   c.start_at AT TIME ZONE $3 AS start_local,
                   c.end_at AT TIME ZONE $3 AS end_local,
                   (EXTRACT(EPOCH FROM ((c.start_at AT TIME ZONE $3) - (c.start_at AT TIME ZONE 'UTC')))::int)
                       AS offset_seconds,
                   COALESCE(c.restrict_enrollments_to_course_dates, false) AS restrict_dates
              FROM courses c
             WHERE EXISTS (SELECT 1 FROM course_account_associations caa
                            WHERE caa.course_id = c.id
                              AND caa.account_id = $4
                              AND caa.course_section_id IS NULL)
               AND ($2::bigint IS NULL OR c.enrollment_term_id = $2)
               AND ({report_scope})
             ORDER BY c.id
            "#
        );
        sqlx::query_as::<_, CourseRow>(&sql)
            .bind(root_id)
            .bind(term_id)
            .bind(&time_zone)
            .bind(report.account_id)
            .fetch_all(db)
            .await
    };
    let courses = result
        .map_err(|error| format!("reading the courses of the account report failed: {error}"))?;

    let headers = vec![
        "id".to_string(),
        "sis id".to_string(),
        "short name".to_string(),
        "name".to_string(),
        "start date".to_string(),
        "end date".to_string(),
    ];
    let mut rows = vec![headers];

    for course in courses {
        let (start, end) = if course.restrict_dates {
            (
                iso8601(course.start_local, course.offset_seconds),
                iso8601(course.end_local, course.offset_seconds),
            )
        } else {
            (String::new(), String::new())
        };
        rows.push(vec![
            course.id.to_string(),
            course.sis_source_id.unwrap_or_default(),
            course.course_code,
            course.name,
            start,
            end,
        ]);
    }

    Ok(rows)
}

/// The CSV of the report's rows.
///
/// Canvas writes the report with `ExtendedCSV`
/// (`canvas-src/gems/plugins/account_reports/lib/account_reports/report_helper.rb:343-352`):
/// the headers first, then one line per row.
fn to_csv(rows: &[Vec<String>]) -> Vec<u8> {
    let mut out = String::new();
    for row in rows {
        let cells: Vec<String> = row.iter().map(|cell| csv_cell(cell.as_str())).collect();
        out.push_str(&cells.join(","));
        out.push('\n');
    }
    out.into_bytes()
}

/// One CSV cell.
///
/// A cell that holds a separator, a quote or a line break is quoted and its
/// quotes are doubled, the way Ruby's `CSV` writes it.
fn csv_cell(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') || value.contains('\r') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// Canvas `AccountReport#title` — `report_type.to_s.titleize`.
fn report_title(report_type: &str) -> String {
    report_type
        .split('_')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<String>>()
        .join(" ")
}

/// Canvas `AccountReports.generate_file_name`.
///
/// `"{report_type}_{dd_Mon_yyyy}_{report_id}"`
/// (`canvas-src/gems/plugins/account_reports/lib/account_reports.rb:151-153`).
fn report_filename(report_type: &str, report_id: i64, now: chrono::DateTime<Utc>) -> String {
    format!("{report_type}_{}_{report_id}.csv", now.format("%d_%b_%Y"))
}

/// The report ran: the attachment, the state and the notification.
async fn finish_report(db: &PgPool, report: &ReportRow, bytes: &[u8]) -> Result<(), JobError> {
    let now = Utc::now();
    let filename = report_filename(&report.report_type, report.id, now);
    let attachment_id = store_attachment(db, report, &filename, bytes).await?;

    let account_name = account_name(db, report.account_id).await?;
    let message = REPORT_MESSAGE
        .replace("%{type}", &report_title(&report.report_type))
        .replace("%{account}", &account_name)
        .replace("%{options}", "");

    // Canvas `AccountReports.finalize_report`
    // (`…/account_reports.rb:256-280`): the attachment, the state, the
    // progress and the end time.
    sqlx::query(
        "UPDATE account_reports
            SET workflow_state = 'complete',
                attachment_id = $2,
                message = $3,
                progress = 100,
                end_at = $4,
                updated_at = $4
          WHERE id = $1",
    )
    .bind(report.id)
    .bind(attachment_id)
    .bind(&message)
    .bind(now.naive_utc())
    .execute(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "recording the account report {} failed: {error}",
            report.id
        ))
    })?;

    // Canvas `AccountReports.message_recipient` (`…/account_reports.rb:282-287`):
    // the report has an attachment, so the user is told the report was
    // generated.
    let link = format!(
        "/accounts/{}/files/{attachment_id}/download",
        report.account_id
    );
    notify(db, report, REPORT_GENERATED, &message, Some(&link)).await?;

    Ok(())
}

/// The report failed: the state, the message and the notification.
async fn fail_report(db: &PgPool, report: &ReportRow, reason: &str) -> Result<(), JobError> {
    let now = Utc::now();
    let message = FAILED_MESSAGE.replace("%{title}", &report_title(&report.report_type));
    let parameters = with_extra_text(report.parameters.as_deref(), FAILED_EXTRA_TEXT);

    sqlx::query(
        "UPDATE account_reports
            SET workflow_state = 'error',
                message = $2,
                parameters = $3,
                progress = 100,
                end_at = $4,
                updated_at = $4
          WHERE id = $1",
    )
    .bind(report.id)
    .bind(&message)
    .bind(&parameters)
    .bind(now.naive_utc())
    .execute(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "recording the failed account report {} failed: {error}",
            report.id
        ))
    })?;

    tracing::warn!(report_id = report.id, %reason, "the account report failed");

    notify(db, report, REPORT_GENERATION_FAILED, &message, None).await?;

    Ok(())
}

/// The report was stopped: the state is kept, the message and the notification
/// are written.
async fn finalize_stopped(db: &PgPool, report: &ReportRow) -> Result<(), JobError> {
    let now = Utc::now();
    let message = STOPPED_MESSAGE.replace("%{title}", &report_title(&report.report_type));
    let parameters = with_extra_text(report.parameters.as_deref(), STOPPED_EXTRA_TEXT);

    sqlx::query(
        "UPDATE account_reports
            SET message = $2,
                parameters = $3,
                progress = 100,
                end_at = $4,
                updated_at = $4
          WHERE id = $1",
    )
    .bind(report.id)
    .bind(&message)
    .bind(&parameters)
    .bind(now.naive_utc())
    .execute(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "recording the stopped account report {} failed: {error}",
            report.id
        ))
    })?;

    notify(db, report, REPORT_GENERATION_FAILED, &message, None).await?;

    Ok(())
}

/// Store the report's file and record it as the report's attachment.
///
/// The attachment is created on the report's account, the way Canvas creates
/// it (`canvas-src/gems/plugins/account_reports/lib/account_reports.rb:200-236`).
/// The file name carries the report id, so a report that is retried writes the
/// same name: the retry updates the same attachment instead of leaving a
/// second one behind.
async fn store_attachment(
    db: &PgPool,
    report: &ReportRow,
    filename: &str,
    bytes: &[u8],
) -> Result<i64, JobError> {
    let existing: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM attachments
          WHERE context_type = 'Account'
            AND context_id = $1
            AND filename = $2
            AND COALESCE(workflow_state, 'available') <> 'deleted'
          ORDER BY id
          LIMIT 1",
    )
    .bind(report.account_id)
    .bind(filename)
    .fetch_optional(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "reading the attachment of the account report {} failed: {error}",
            report.id
        ))
    })?;

    let attachment_id = match existing {
        Some(id) => id,
        None => {
            let md5 = star_storage::md5_hex(bytes);
            sqlx::query_scalar(
                "INSERT INTO attachments (context_id, context_type, size, content_type, filename,
                                         uuid, display_name, created_at, updated_at, workflow_state,
                                         user_id, file_state, md5, modified_at, category, visibility_level)
                 VALUES ($1, 'Account', $2, $3, $4, gen_random_uuid()::text, $4, now(), now(),
                         'available', $5, 'available', $6, now(), 'uncategorized', 'inherit')
                 RETURNING id",
            )
            .bind(report.account_id)
            .bind(bytes.len() as i64)
            .bind(CSV_CONTENT_TYPE)
            .bind(filename)
            .bind(report.user_id)
            .bind(&md5)
            .fetch_one(db)
            .await
            .map_err(|error| {
                JobError::Retryable(format!(
                    "creating the attachment of the account report {} failed: {error}",
                    report.id
                ))
            })?
        }
    };

    // The bytes live in the byte store, under the key the attachment id and
    // the file name name — the key Canvas' file store uses.
    let store = star_storage::global_store()
        .map_err(|error| JobError::Retryable(format!("the byte store is not usable: {error}")))?;
    let key = store.attachment_key(attachment_id, filename);
    store
        .put(&key, bytes, Some(CSV_CONTENT_TYPE))
        .await
        .map_err(|error| {
            JobError::Retryable(format!(
                "storing the file of the account report {} failed: {error}",
                report.id
            ))
        })?;

    let md5 = star_storage::md5_hex(bytes);
    sqlx::query(
        "UPDATE attachments
            SET size = $2, md5 = $3, storage_key = $4, updated_at = now()
          WHERE id = $1",
    )
    .bind(attachment_id)
    .bind(bytes.len() as i64)
    .bind(&md5)
    .bind(&key)
    .execute(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "recording the attachment of the account report {} failed: {error}",
            report.id
        ))
    })?;

    Ok(attachment_id)
}

/// Send the user the report's notification.
async fn notify(
    db: &PgPool,
    report: &ReportRow,
    subject: &str,
    body: &str,
    link: Option<&str>,
) -> Result<(), JobError> {
    star_notifications::create_notification(db, report.user_id, subject, body, link)
        .await
        .map_err(|error| {
            JobError::Retryable(format!(
                "notifying the user of the account report {} failed: {error}",
                report.id
            ))
        })?;
    Ok(())
}

/// The report's parameters with the extra text written into them.
///
/// Canvas writes the extra text into the report's parameters
/// (`canvas-src/gems/plugins/account_reports/lib/account_reports.rb:261,242`).
fn with_extra_text(parameters: Option<&str>, extra_text: &str) -> String {
    let mut map: Map<String, Value> = match parameters {
        Some(text) if !text.trim().is_empty() => serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default(),
        _ => Map::new(),
    };
    map.insert(
        "extra_text".to_string(),
        Value::String(extra_text.to_string()),
    );
    Value::Object(map).to_string()
}

/// The enrollment term the report is scoped to.
///
/// Canvas reads the term from the report's parameters
/// (`canvas-src/gems/plugins/account_reports/lib/account_reports/report_helper.rb:75-79`).
fn term_parameter(report: &ReportRow) -> Option<i64> {
    let text = report.parameters.as_deref()?;
    let value: Value = serde_json::from_str(text).ok()?;
    let object = value.as_object()?;
    for key in ["enrollment_term_id", "enrollment_term"] {
        if let Some(term) = object.get(key) {
            match term {
                Value::Number(number) => {
                    if let Some(id) = number.as_i64() {
                        return Some(id);
                    }
                }
                Value::String(text) => {
                    if let Ok(id) = text.trim().parse::<i64>() {
                        return Some(id);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// The root account of an account.
///
/// Canvas walks the account hierarchy up to the root
/// (`app/models/account.rb`), and the report's strand and course scope are
/// the root account's.
async fn root_account_id(db: &PgPool, account_id: i64) -> Result<i64, String> {
    let mut current = account_id;
    for _ in 0..32 {
        let row: Option<(i64, Option<i64>)> =
            sqlx::query_as("SELECT id, parent_account_id FROM accounts WHERE id = $1")
                .bind(current)
                .fetch_optional(db)
                .await
                .map_err(|error| format!("reading the account {current} failed: {error}"))?;
        let Some((id, parent)) = row else {
            return Err(format!("the account {current} does not exist"));
        };
        match parent {
            Some(parent_id) if parent_id != id => current = parent_id,
            _ => return Ok(id),
        }
    }
    Err("the account hierarchy is deeper than the port walks".to_string())
}

/// The time zone the report's dates are written in.
///
/// Canvas writes the dates in the root account's time zone
/// (`canvas-src/gems/plugins/account_reports/lib/account_reports/report_helper.rb:43-50`).
async fn account_time_zone(db: &PgPool, root_account_id: i64) -> Result<String, String> {
    let zone: Option<String> =
        sqlx::query_scalar("SELECT default_time_zone FROM accounts WHERE id = $1")
            .bind(root_account_id)
            .fetch_optional(db)
            .await
            .map_err(|error| {
                format!("reading the time zone of the account {root_account_id} failed: {error}")
            })?;
    Ok(zone.unwrap_or_else(|| "UTC".to_string()))
}

/// The name of an account.
async fn account_name(db: &PgPool, account_id: i64) -> Result<String, JobError> {
    let name: Option<String> = sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_optional(db)
        .await
        .map_err(|error| {
            JobError::Retryable(format!("reading the account {account_id} failed: {error}"))
        })?;
    Ok(name.unwrap_or_default())
}

/// A date in the account's time zone, the way Ruby writes it.
///
/// `Time#iso8601` writes the local time and the offset, and "Z" for UTC.
fn iso8601(local: Option<NaiveDateTime>, offset_seconds: Option<i32>) -> String {
    let (Some(local), Some(offset)) = (local, offset_seconds) else {
        return String::new();
    };
    let stamp = local.format("%Y-%m-%dT%H:%M:%S").to_string();
    if offset == 0 {
        return format!("{stamp}Z");
    }
    let sign = if offset < 0 { '-' } else { '+' };
    let absolute = offset.abs();
    format!(
        "{stamp}{sign}{:02}:{:02}",
        absolute / 3600,
        (absolute % 3600) / 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_csv_cell_with_a_separator_is_quoted() {
        assert_eq!(csv_cell("plain"), "plain");
        assert_eq!(csv_cell("a,b"), "\"a,b\"");
        assert_eq!(csv_cell("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_cell("two\nlines"), "\"two\nlines\"");
    }

    #[test]
    fn the_csv_writes_the_headers_and_the_rows() {
        let rows = vec![
            vec!["id".to_string(), "name".to_string()],
            vec!["1".to_string(), "A, B".to_string()],
        ];
        assert_eq!(
            String::from_utf8(to_csv(&rows)).unwrap(),
            "id,name\n1,\"A, B\"\n"
        );
    }

    #[test]
    fn the_report_title_is_titleized() {
        assert_eq!(report_title("public_courses_csv"), "Public Courses Csv");
        assert_eq!(
            report_title("unpublished_courses_csv"),
            "Unpublished Courses Csv"
        );
    }

    #[test]
    fn the_file_name_carries_the_report_id() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-04T07:39:07Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            report_filename("public_courses_csv", 12, now),
            "public_courses_csv_04_Dec_2026_12.csv"
        );
    }

    #[test]
    fn a_date_is_written_the_way_ruby_writes_it() {
        let local =
            NaiveDateTime::parse_from_str("2026-12-04 01:39:07", "%Y-%m-%d %H:%M:%S").unwrap();
        assert_eq!(iso8601(Some(local), Some(0)), "2026-12-04T01:39:07Z");
        assert_eq!(
            iso8601(Some(local), Some(-21_600)),
            "2026-12-04T01:39:07-06:00"
        );
        assert_eq!(iso8601(None, Some(0)), "");
    }

    #[test]
    fn the_extra_text_is_written_into_the_parameters() {
        let merged = with_extra_text(Some("{\"enrollment_term_id\":3}"), "Failed.");
        assert!(merged.contains("\"extra_text\":\"Failed.\""));
        assert!(merged.contains("\"enrollment_term_id\":3"));
    }
}
