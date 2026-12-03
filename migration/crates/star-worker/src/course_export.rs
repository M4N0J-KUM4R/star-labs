//! `ContentExport#export` — the course content export handler.
//!
//! Canvas runs a course content export through delayed job:
//!
//! ```ruby
//! handle_asynchronously :export, priority: Delayed::LOW_PRIORITY,
//!                        max_attempts: 1, on_permanent_failure: :fail_with_error!
//! ```
//! (`canvas-src/app/models/content_export.rb:172`). The job body is
//! `ContentExport#export` → `export` (`:149-171`) → `export_course`
//! (`:212-238`):
//!
//! * `mark_exporting` (`:191-194`) — `workflow_state = 'exporting'`;
//! * `CC::CCExporter#export` (`canvas-src/lib/cc/cc_exporter.rb:58-103`) — the
//!   archive, which is a ZIP holding the cartridge manifest
//!   `imsmanifest.xml` (`canvas-src/lib/cc/cc_helper.rb:90`);
//! * `self.progress = 100` and `workflow_state = 'exported'` (`:219-227`);
//! * a failure is `add_error` + `mark_failed` (`:231-233`, `:201-204`), i.e.
//!   `workflow_state = 'failed'`.
//!
//! The port runs the same shape:
//!
//! 1. the export row is marked `exporting`;
//! 2. the archive is built from the course's content and stored through
//!    `star-storage`;
//! 3. the artifact is a **file in the course's context**, so the download
//!    goes through the same authorized path as every other course file
//!    (`star-files`: `GET /api/v1/files/{id}/download`, whose read and download
//!    grants are Canvas' `Attachment` policy
//!    `canvas-src/app/models/attachment.rb:1511-1533`);
//! 4. the export row is marked `exported` with `progress = 100`, and the
//!    artifact is recorded in the export's `settings` — the column Canvas
//!    keeps its export settings in (`canvas-src/app/models/content_export.rb:35`,
//!    `serialize :settings`).
//!
//! **Idempotency.** The artifact is named after the export, so a retried run,
//! a run that was interrupted half way and a repeated request all store the
//! bytes again under the *same* key and leave *one* file behind. The effect
//! is observable in three places: the file row in the course, the bytes in the
//! object store and the `exported` state of the export row.
//!
//! **A missing export.** When the export row is gone, Canvas destroys the job
//! row instead of keeping it for inspection
//! (`Delayed::Worker.on_max_failures`,
//! `canvas-src/config/initializers/delayed_job.rb:113-118`: the row is
//! destroyed when the failure is a `Delayed::Backend::RecordNotFound`). The
//! handler reports that as [`JobError::Discard`].

use chrono::Utc;
use serde_json::{json, Value};
use sqlx::PgPool;
use tracing::info;

use crate::handlers::{JobCtx, JobError};
use crate::zip::ZipBuilder;

/// The content type of the archive.
pub const ARCHIVE_CONTENT_TYPE: &str = "application/zip";

/// The file name of the archive of an export.
///
/// The name carries the export id, so the artifact of an export is found
/// again by name — that is what makes a retry reuse the same file instead of
/// creating a second one.
pub fn archive_filename(course_id: i64, export_id: i64) -> String {
    format!("course_{course_id}_export_{export_id}.zip")
}

/// The artifact of a finished export.
#[derive(Debug, Clone)]
pub struct ExportArtifact {
    /// The file row that holds the archive.
    pub file_id: i64,
    /// The file name of the archive.
    pub filename: String,
    /// The uuid of the file row — the verifier of the download URL.
    pub uuid: String,
    /// The size of the archive in bytes.
    pub size: i64,
    /// The MD5 hex digest of the archive.
    pub md5: String,
    /// The key the bytes live under.
    pub storage_key: String,
    /// When the archive was built.
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl ExportArtifact {
    /// The facts of the artifact, as the export's `settings` record them.
    pub fn to_settings(&self) -> Value {
        json!({
            "file_id": self.file_id,
            "filename": self.filename,
            "uuid": self.uuid,
            "content_type": ARCHIVE_CONTENT_TYPE,
            "size": self.size,
            "md5": self.md5,
            "storage_key": self.storage_key,
            "created_at": self.created_at.to_rfc3339(),
        })
    }
}

/// The operational facts of the run that produced the artifact.
///
/// The slice records them with the artifact: how long the job waited in the
/// queue, how many times it ran, which artifact it produced and which tenant
/// the work belongs to.
#[derive(Debug, Clone)]
pub struct RunFacts {
    /// The job row that ran.
    pub job_id: i64,
    /// How long the job waited in the queue before it ran.
    pub queue_age_seconds: i64,
    /// How many attempts the job had used when it ran.
    pub attempts: i32,
    /// The user the work was enqueued for.
    pub user_id: Option<i64>,
    /// The Canvas context type the work belongs to.
    pub context_type: Option<String>,
    /// The Canvas context id the work belongs to.
    pub context_id: Option<i64>,
    /// The account of the course — the tenant the work belongs to.
    pub account_id: Option<i64>,
}

impl RunFacts {
    /// The facts, as the export's `settings` record them.
    pub fn to_settings(&self) -> Value {
        json!({
            "job_id": self.job_id,
            "queue_age_seconds": self.queue_age_seconds,
            "attempts": self.attempts,
            "user_id": self.user_id,
            "context_type": self.context_type,
            "context_id": self.context_id,
            "account_id": self.account_id,
        })
    }
}

/// Read the operational facts of the run: the queue age, the attempts and
/// the tenant of the work.
async fn run_facts(ctx: &JobCtx<'_>, course_id: i64) -> RunFacts {
    // The queue row lives in the table the job came from.
    let job: Option<(chrono::DateTime<chrono::Utc>, i32)> = if ctx.queue == "delayed_jobs" {
        sqlx::query_as("SELECT created_at::timestamptz, attempts FROM delayed_jobs WHERE id = $1")
            .bind(ctx.job_id)
            .fetch_optional(ctx.db)
            .await
            .ok()
            .flatten()
    } else {
        sqlx::query_as("SELECT created_at, attempts FROM jobs WHERE id = $1")
            .bind(ctx.job_id)
            .fetch_optional(ctx.db)
            .await
            .ok()
            .flatten()
    };

    let account_id: Option<i64> =
        sqlx::query_scalar("SELECT account_id FROM courses WHERE id = $1")
            .bind(course_id)
            .fetch_optional(ctx.db)
            .await
            .ok()
            .flatten();

    let (created_at, attempts) = job.unwrap_or_else(|| (Utc::now(), 0));
    let queue_age_seconds = (Utc::now() - created_at).num_seconds().max(0);

    RunFacts {
        job_id: ctx.job_id,
        queue_age_seconds,
        attempts,
        user_id: ctx.user_id,
        context_type: ctx.context_type.clone(),
        context_id: ctx.context_id,
        account_id,
    }
}

/// A row of `content_exports`.
#[derive(Debug, sqlx::FromRow)]
struct ExportRow {
    id: i64,
    course_id: Option<i64>,
    context_type: Option<String>,
    context_id: Option<i64>,
    user_id: Option<i64>,
    export_type: String,
    workflow_state: String,
    settings: Value,
    created_at: chrono::DateTime<chrono::Utc>,
}

/// A row of the course's content.
#[derive(Debug, sqlx::FromRow)]
struct CourseRow {
    id: i64,
    name: String,
    course_code: String,
    description: Option<String>,
}

/// A page of the course.
#[derive(Debug, sqlx::FromRow)]
struct PageRow {
    id: i64,
    title: String,
    body: Option<String>,
}

/// An assignment of the course.
#[derive(Debug, sqlx::FromRow)]
struct AssignmentRow {
    id: i64,
    title: String,
    description: Option<String>,
    points_possible: Option<f64>,
}

/// The export row the job works on.
async fn load_export(db: &PgPool, export_id: i64) -> Result<Option<ExportRow>, JobError> {
    sqlx::query_as(
        "SELECT id, course_id, context_type, context_id, user_id, export_type,
                workflow_state, settings, created_at
           FROM content_exports
          WHERE id = $1",
    )
    .bind(export_id)
    .fetch_optional(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "reading content export {export_id} failed: {error}"
        ))
    })
}

/// The course the export copies.
fn export_course_id(row: &ExportRow) -> Option<i64> {
    match row.context_type.as_deref() {
        Some("Course") => row.context_id.or(row.course_id),
        Some(_) => None,
        None => row.course_id,
    }
}

/// `ContentExport#export` — build the archive of a course export.
pub async fn export_content(ctx: &JobCtx<'_>) -> Result<(), JobError> {
    let export_id = ctx
        .payload
        .get("export_id")
        .and_then(Value::as_i64)
        .or_else(|| ctx.payload.get("id").and_then(Value::as_i64))
        .ok_or_else(|| {
            JobError::Permanent(
                "ContentExport#export has no content export id in the job row".to_string(),
            )
        })?;

    let Some(row) = load_export(ctx.db, export_id).await? else {
        // Canvas destroys the job row when the record it works on is gone
        // (`on_max_failures`, `canvas-src/config/initializers/delayed_job.rb:113-118`).
        return Err(JobError::Discard(format!(
            "ContentExport#export: content export {export_id} does not exist"
        )));
    };

    let Some(course_id) = export_course_id(&row) else {
        return Err(JobError::Permanent(format!(
            "ContentExport#export: content export {export_id} is not a course export \
             (context_type = {:?})",
            row.context_type
        )));
    };

    let Some(user_id) = row.user_id else {
        return Err(JobError::Permanent(format!(
            "ContentExport#export: content export {export_id} has no user"
        )));
    };

    let filename = archive_filename(course_id, export_id);

    // The artifact of an earlier run: the export row records it in its
    // settings. When the file is still there the work is done — the bytes are
    // stored and the file row exists — and the job must not produce a second
    // archive.
    if let Some(file_id) = row
        .settings
        .get("artifact")
        .and_then(|artifact| artifact.get("file_id"))
        .and_then(Value::as_i64)
    {
        let alive: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM files WHERE id = $1 AND workflow_state <> 'deleted'",
        )
        .bind(file_id)
        .fetch_optional(ctx.db)
        .await
        .map_err(|error| {
            JobError::Retryable(format!(
                "reading the artifact of content export {export_id} failed: {error}"
            ))
        })?;

        if alive.is_some() {
            if row.workflow_state == "exported" {
                return Ok(());
            }
            // The artifact is there but the row is not marked exported: the run
            // was interrupted between the two writes. The archive is stored, so
            // the work is done — the row only needs its final state.
            sqlx::query(
                "UPDATE content_exports
                    SET workflow_state = 'exported', progress = 100, updated_at = now()
                  WHERE id = $1",
            )
            .bind(export_id)
            .execute(ctx.db)
            .await
            .map_err(|error| {
                JobError::Retryable(format!(
                    "marking content export {export_id} exported failed: {error}"
                ))
            })?;
            return Ok(());
        }
    }

    // Canvas: `mark_exporting` (`canvas-src/app/models/content_export.rb:191-194`).
    sqlx::query(
        "UPDATE content_exports
            SET workflow_state = 'exporting', progress = 0, updated_at = now()
          WHERE id = $1",
    )
    .bind(export_id)
    .execute(ctx.db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "marking content export {export_id} exporting failed: {error}"
        ))
    })?;

    let archive = match build_archive(ctx.db, course_id, row.created_at.timestamp()).await {
        Ok(archive) => archive,
        Err(error) => {
            // Canvas: `rescue` → `add_error` + `mark_failed`
            // (`canvas-src/app/models/content_export.rb:231-233`).
            mark_failed(ctx.db, export_id, error.message()).await;
            return Err(error);
        }
    };

    let artifact = match store_artifact(ctx.db, course_id, user_id, &filename, &archive).await {
        Ok(artifact) => artifact,
        Err(error) => {
            mark_failed(ctx.db, export_id, error.message()).await;
            return Err(error);
        }
    };

    // Canvas: `self.progress = 100` and `workflow_state = 'exported'`
    // (`canvas-src/app/models/content_export.rb:219-227`).
    let facts = run_facts(ctx, course_id).await;
    let mut settings = artifact.to_settings();
    settings["export_type"] = json!(row.export_type);
    let run = facts.to_settings();
    for (key, value) in run.as_object().expect("an object") {
        settings[key] = value.clone();
    }
    sqlx::query(
        "UPDATE content_exports
            SET workflow_state = 'exported',
                progress = 100,
                settings = settings || jsonb_build_object('artifact', $2::jsonb),
                updated_at = now()
          WHERE id = $1",
    )
    .bind(export_id)
    .bind(&settings)
    .execute(ctx.db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "marking content export {export_id} exported failed: {error}"
        ))
    })?;

    info!(
        export_id = row.id,
        course_id,
        export_type = %row.export_type,
        file_id = artifact.file_id,
        size = artifact.size,
        job_id = facts.job_id,
        queue_age_seconds = facts.queue_age_seconds,
        attempts = facts.attempts,
        account_id = ?facts.account_id,
        "course export finished"
    );

    Ok(())
}

/// Canvas: `mark_failed` (`canvas-src/app/models/content_export.rb:201-204`).
async fn mark_failed(db: &PgPool, export_id: i64, message: &str) {
    let _ = sqlx::query(
        "UPDATE content_exports
            SET workflow_state = 'failed', updated_at = now()
          WHERE id = $1",
    )
    .bind(export_id)
    .execute(db)
    .await;
    let _ = sqlx::query(
        "UPDATE content_exports
            SET settings = settings || jsonb_build_object('error', $2::jsonb)
          WHERE id = $1",
    )
    .bind(export_id)
    .bind(json!({ "message": message }))
    .execute(db)
    .await;
}

/// Build the archive of a course.
///
/// The archive is a ZIP that holds the course's content, the way Canvas'
/// cartridge export does: the manifest `imsmanifest.xml`
/// (`canvas-src/lib/cc/cc_helper.rb:90`), the pages under `wiki_content/`
/// (`WIKI_FOLDER`, same file) and the course's content as JSON.
async fn build_archive(db: &PgPool, course_id: i64, modified: i64) -> Result<Vec<u8>, JobError> {
    let course: CourseRow =
        sqlx::query_as("SELECT id, name, course_code, description FROM courses WHERE id = $1")
            .bind(course_id)
            .fetch_optional(db)
            .await
            .map_err(|error| {
                JobError::Retryable(format!("reading course {course_id} failed: {error}"))
            })?
            .ok_or_else(|| {
                JobError::Retryable(format!(
                    "course {course_id} does not exist, nothing to export"
                ))
            })?;

    let pages: Vec<PageRow> = sqlx::query_as(
        "SELECT id, title, body FROM pages
          WHERE course_id = $1 AND workflow_state <> 'deleted'
          ORDER BY id",
    )
    .bind(course_id)
    .fetch_all(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "reading the pages of course {course_id} failed: {error}"
        ))
    })?;

    let assignments: Vec<AssignmentRow> = sqlx::query_as(
        "SELECT id, title, description, points_possible::float8 FROM assignments
          WHERE course_id = $1
          ORDER BY id",
    )
    .bind(course_id)
    .fetch_all(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "reading the assignments of course {course_id} failed: {error}"
        ))
    })?;

    let mut builder = ZipBuilder::new();
    builder.add(
        "imsmanifest.xml",
        manifest_xml(&course, &pages).into_bytes(),
    );
    for page in &pages {
        builder.add(
            format!("wiki_content/{}.html", page.id),
            page.body.clone().unwrap_or_default().into_bytes(),
        );
    }
    builder.add(
        "course_content.json",
        serde_json::to_vec_pretty(&json!({
            "course": {
                "id": course.id,
                "name": course.name,
                "course_code": course.course_code,
                "description": course.description,
            },
            "pages": pages
                .iter()
                .map(|page| json!({
                    "id": page.id,
                    "title": page.title,
                    "body": page.body,
                    "href": format!("wiki_content/{}.html", page.id),
                }))
                .collect::<Vec<_>>(),
            "assignments": assignments
                .iter()
                .map(|assignment| json!({
                    "id": assignment.id,
                    "title": assignment.title,
                    "description": assignment.description,
                    "points_possible": assignment.points_possible,
                }))
                .collect::<Vec<_>>(),
        }))
        .unwrap_or_else(|_| b"{}".to_vec()),
    );

    Ok(builder.build(modified))
}

/// The cartridge manifest of the export.
///
/// The shape is the Common Cartridge manifest Canvas writes
/// (`canvas-src/lib/cc/cc_helper.rb:90`, `MANIFEST = "imsmanifest.xml"`).
fn manifest_xml(course: &CourseRow, pages: &[PageRow]) -> String {
    let mut resources = String::new();
    let mut items = String::new();
    for page in pages {
        let href = format!("wiki_content/{}.html", page.id);
        resources.push_str(&format!(
            "    <resource identifier=\"i_page_{}\" type=\"webcontent\" href=\"{}\">\n      \
             <file href=\"{}\"/>\n    </resource>\n",
            page.id, href, href
        ));
        items.push_str(&format!(
            "      <item identifier=\"i_page_{}\" identifierref=\"i_page_{}\">\n        \
             <title>{}</title>\n      </item>\n",
            page.id,
            page.id,
            xml_escape(&page.title)
        ));
    }

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <manifest identifier=\"i_{course_id}\" \
         xmlns=\"http://www.imsglobal.org/xsd/imsccv1p3/imscp_v1p1\" \
         xmlns:lom=\"http://www.imsglobal.org/xsd/imsccv1p3/lom_v1p0\">\n\
         \x20 <metadata>\n\
         \x20   <schema>IMS Common Cartridge</schema>\n\
         \x20   <schemaversion>1.3.0</schemaversion>\n\
         \x20   <lom>\n\
         \x20     <general>\n\
         \x20       <identifier>i_{course_id}</identifier>\n\
         \x20       <title>{title}</title>\n\
         \x20       <description>{description}</description>\n\
         \x20     </general>\n\
         \x20   </lom>\n\
         \x20 </metadata>\n\
         \x20 <organizations>\n\
         \x20   <organization identifier=\"i_{course_id}\" structure=\"rooted-hierarchy\">\n\
         {items}\
         \x20   </organization>\n\
         \x20 </organizations>\n\
         \x20 <resources>\n\
         {resources}\
         \x20 </resources>\n\
         </manifest>\n",
        course_id = course.id,
        title = xml_escape(&course.name),
        description = xml_escape(course.description.as_deref().unwrap_or("")),
        items = items,
        resources = resources,
    )
}

/// Escape the characters XML reserves.
fn xml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Store the archive: the file row in the course's context and the bytes.
///
/// The file row is created once per export — a run that finds the row
/// already there stores the bytes again under the same key instead of
/// creating a second file. That is what keeps an interrupted export from
/// leaving two archives behind.
async fn store_artifact(
    db: &PgPool,
    course_id: i64,
    user_id: i64,
    filename: &str,
    archive: &[u8],
) -> Result<ExportArtifact, JobError> {
    let existing: Option<(i64, Option<String>)> = sqlx::query_as(
        "SELECT id, storage_key FROM files
          WHERE course_id = $1 AND filename = $2 AND workflow_state <> 'deleted'
          ORDER BY id
          LIMIT 1",
    )
    .bind(course_id)
    .bind(filename)
    .fetch_optional(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "reading the artifact of course {course_id} failed: {error}"
        ))
    })?;

    let file_id = match existing {
        Some((id, _)) => id,
        None => {
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO files (course_id, uploader_id, filename, display_name,
                                    content_type, size, folder, file_state, context_type,
                                    context_id, modified_at)
                 VALUES ($1, $2, $3, $4, $5, $6, 'unfiled', 'available', 'Course', $1, now())
                 RETURNING id",
            )
            .bind(course_id)
            .bind(user_id)
            .bind(filename)
            .bind(filename)
            .bind(ARCHIVE_CONTENT_TYPE)
            .bind(archive.len() as i64)
            .fetch_one(db)
            .await
            .map_err(|error| {
                JobError::Retryable(format!(
                    "creating the artifact file of course {course_id} failed: {error}"
                ))
            })?;
            id
        }
    };

    let store = star_storage::global_store()
        .map_err(|error| JobError::Retryable(format!("the byte store is not usable: {error}")))?;
    let key = store.attachment_key(file_id, filename);
    let stored = store
        .put(&key, archive, Some(ARCHIVE_CONTENT_TYPE))
        .await
        .map_err(|error| {
            JobError::Retryable(format!(
                "storing the archive of course {course_id} failed: {error}"
            ))
        })?;

    let md5 = star_storage::md5_hex(archive);
    sqlx::query(
        "UPDATE files
            SET storage_key = $1, size = $2, md5 = $3, file_state = 'available',
                updated_at = now()
          WHERE id = $4",
    )
    .bind(&key)
    .bind(archive.len() as i64)
    .bind(&md5)
    .bind(file_id)
    .execute(db)
    .await
    .map_err(|error| {
        JobError::Retryable(format!(
            "recording the artifact of course {course_id} failed: {error}"
        ))
    })?;

    let uuid: Option<String> = sqlx::query_scalar("SELECT uuid FROM files WHERE id = $1")
        .bind(file_id)
        .fetch_one(db)
        .await
        .map_err(|error| {
            JobError::Retryable(format!("reading the uuid of the artifact failed: {error}"))
        })?;

    Ok(ExportArtifact {
        file_id,
        filename: filename.to_string(),
        uuid: uuid.unwrap_or_default(),
        size: archive.len() as i64,
        md5,
        storage_key: stored.key,
        created_at: Utc::now(),
    })
}
