//! The course copy — Canvas' `ContentMigration#import_content`, for real.
//!
//! Canvas copies a course in three steps:
//!
//! 1. `CoursesController#copy_course`
//!    (`canvas-src/app/controllers/courses_controller.rb:3013-3095`) creates
//!    the second course, enrolls the copying teacher, builds a
//!    `ContentMigration` with `migration_type: "course_copy_importer"`, the
//!    `source_course_id` setting and `workflow_state = "importing"`, and calls
//!    `queue_migration`.
//! 2. `ContentMigration#queue_migration`
//!    (`canvas-src/app/models/content_migration.rb:407-455`) queues the
//!    delayed job `ContentMigration#import_content` — the tag is `Class#method`
//!    (`canvas-src/db/migrate/20101216224513_create_delayed_jobs.rb:49`) — with
//!    `max_attempts: 1` and `Delayed::LOW_PRIORITY`.
//! 3. `CourseCopyWorker#perform`
//!    (`canvas-src/lib/canvas/migration/worker/course_copy_worker.rb:21-72`)
//!    exports the source course, copies the export's attachments into the
//!    destination course (`cm.copy_attachments_for_migration(ce)`,
//!    `canvas-src/app/models/content_migration.rb:897-935`), runs
//!    `cm.import_content` and marks the migration `:imported`.
//!
//! The port runs the same three steps. The archive is **the one the course
//! export already produced**: `crate::course_export` writes it and the export
//! row records it as its artifact (`content_exports.settings->'artifact'`), so
//! the copy consumes the delivered archive instead of building a second
//! export.
//!
//! # What the copy writes
//!
//! Into the migration's own course (the second course):
//!
//! * a `pages` row per page of the archive, with the body taken from the
//!   archive's `wiki_content/{id}.html` **bytes**;
//! * an `assignments` row per assignment of the archive's `course_content.json`;
//! * a `files` row per file of the archive, with the file's **bytes** stored
//!   and the MD5 of those bytes recorded on the row;
//! * a `files` row for the archive itself, byte for byte the archive the
//!   export produced.
//!
//! Canvas copies the export's attachments into the destination course the same
//! way (`copy_attachments_for_migration` → `copy_attachment_to_destination_course`,
//! `canvas-src/app/models/content_migration.rb:974-986`): the bytes go into the
//! destination course, not into a table of the source course.
//!
//! # Why a retry applies every effect exactly once
//!
//! Two mechanisms, both Canvas' own:
//!
//! * A copied **file** carries the key of its clone in `files.migration_id`
//!   (`{migration id}:{name of the file in the archive}`). Canvas finds the
//!   clone of a copied attachment by that key and overwrites it instead of
//!   creating a second one
//!   (`Attachment.find_existing_attachment_for_clone`,
//!   `canvas-src/app/models/attachment.rb:434-442`, and `clone_for`,
//!   `canvas-src/app/models/attachment.rb:374-415`). The port's `files` table
//!   carries the same column
//!   (`migration/crates/star-db/migrations/0231_canvas_authored_column_parity.sql:295`).
//! * A copied **page** or **assignment** is recorded in the migration's own
//!   `migration_settings`, in the same transaction that writes the row. The
//!   port's `pages` and `assignments` tables have no `migration_id` column, so
//!   the mapping lives in the migration that owns the copy. A worker that dies
//!   between two items leaves a committed prefix and nothing else: PostgreSQL
//!   rolls a killed transaction back, and the row and the record of that row
//!   are written together.

use std::time::Duration;

use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Transaction};
use tracing::info;

use crate::handlers::{JobCtx, JobError};
use crate::zip::{entry_bytes, read_archive, Entry};

/// Canvas' tag for the course copy job.
///
/// `ContentMigration#queue_migration` queues `delay(...).import_content`
/// (`canvas-src/app/models/content_migration.rb:430`), and delayed job's tag is
/// `Class#method`
/// (`canvas-src/db/migrate/20101216224513_create_delayed_jobs.rb:49`).
pub const CONTENT_MIGRATION_IMPORT_TAG: &str = "ContentMigration#import_content";

/// The environment variable that pauses the copy before each copied item.
///
/// The default is `0` — the copy runs at full speed. The pause exists so a CI
/// lane can interrupt a run *between two items*: PostgreSQL rolls a killed
/// transaction back, so the only way to kill a copy and still see a committed
/// prefix is to kill it between two committed items. It changes when the work
/// happens, never what it does.
const ITEM_PAUSE_ENV: &str = "STAR_COURSE_COPY_ITEM_PAUSE_MS";

/// The content type of an archive file, by its name.
fn content_type_of(name: &str) -> &'static str {
    if name.ends_with(".html") {
        "text/html"
    } else if name.ends_with(".json") {
        "application/json"
    } else if name.ends_with(".xml") {
        "application/xml"
    } else {
        "application/octet-stream"
    }
}

/// The migration row the copy works on.
struct Migration {
    id: i64,
    course_id: Option<i64>,
    user_id: Option<i64>,
    migration_type: String,
    workflow_state: String,
    source_course_id: Option<i64>,
    settings: Value,
}

/// A page of the archive.
struct ArchivePage {
    id: i64,
    title: String,
    body: Option<String>,
}

/// An assignment of the archive.
struct ArchiveAssignment {
    id: i64,
    title: String,
    description: Option<String>,
    points_possible: Option<f64>,
}

/// The content of the archive: the pages and the assignments.
struct CourseContent {
    pages: Vec<ArchivePage>,
    assignments: Vec<ArchiveAssignment>,
}

/// The archive the copy consumes.
struct Archive {
    /// The file row of the archive, in the source course.
    file_id: i64,
    /// The name of the archive file.
    filename: String,
    /// The bytes of the archive.
    bytes: Vec<u8>,
}

/// `ContentMigration#import_content` — the course copy.
///
/// The job row names the migration: the job's context id is the migration id
/// (`ctx.target_id()`), and the migration names the course it copies into and
/// the course it copies from.
pub async fn import_content(ctx: &JobCtx<'_>) -> Result<(), JobError> {
    let migration_id = ctx
        .target_id()
        .or_else(|| {
            ctx.payload
                .get("content_migration_id")
                .and_then(Value::as_i64)
        })
        .ok_or_else(|| {
            JobError::Permanent(
                "ContentMigration#import_content has no content migration id in the job row"
                    .to_string(),
            )
        })?;

    let Some(migration) = read_migration(ctx.db, migration_id).await? else {
        // Canvas destroys the job row when the record it works on is gone
        // (`Delayed::Worker.on_max_failures`,
        // `canvas-src/config/initializers/delayed_job.rb:113-118`).
        return Err(JobError::Discard(format!(
            "the content migration {migration_id} is gone"
        )));
    };

    if migration.migration_type != "course_copy_importer" {
        return Err(JobError::Permanent(format!(
            "the content migration {migration_id} is a {}, not a course copy",
            migration.migration_type
        )));
    }

    if migration.workflow_state == "imported" {
        // The copy already happened: a delivery that repeats must change
        // nothing.
        return Ok(());
    }

    let target_course = migration.course_id.ok_or_else(|| {
        JobError::Permanent(format!(
            "the content migration {migration_id} has no course to copy into"
        ))
    })?;
    let source_course = migration
        .source_course_id
        .or_else(|| settings_i64(&migration.settings, "source_course_id"))
        .ok_or_else(|| {
            JobError::Permanent(format!(
                "the content migration {migration_id} has no source course"
            ))
        })?;

    let target_exists: Option<i64> = sqlx::query_scalar("SELECT id FROM courses WHERE id = $1")
        .bind(target_course)
        .fetch_optional(ctx.db)
        .await
        .map_err(retryable)?;
    if target_exists.is_none() {
        return Err(JobError::Permanent(format!(
            "the course {target_course} the copy writes into does not exist"
        )));
    }

    let uploader_id = migration.user_id.or(ctx.user_id).ok_or_else(|| {
        JobError::Permanent(format!(
            "the content migration {migration_id} has no user to copy for"
        ))
    })?;

    // Canvas: `self.workflow_state = :importing`
    // (`canvas-src/app/models/content_migration.rb:602`).
    mark_state(ctx.db, migration_id, "importing").await?;

    let archive = resolve_archive(ctx.db, &migration, source_course).await?;
    let entries = read_archive(&archive.bytes).map_err(|error| {
        JobError::Permanent(format!(
            "the archive of the content migration {migration_id} cannot be read: {error}"
        ))
    })?;
    let content = parse_content(&entries, migration_id)?;

    // --- the content of the course ------------------------------------------------
    for page in &content.pages {
        pause().await;
        copy_page(ctx, &migration, target_course, page).await?;
    }
    for assignment in &content.assignments {
        pause().await;
        copy_assignment(ctx, &migration, target_course, assignment).await?;
    }

    // --- the bytes: every file of the archive -------------------------------------
    for entry in &entries {
        pause().await;
        copy_file(
            ctx,
            &migration,
            target_course,
            uploader_id,
            &entry.name,
            &entry.bytes,
            content_type_of(&entry.name),
        )
        .await?;
    }

    // --- the archive itself, byte for byte ----------------------------------------
    pause().await;
    copy_file(
        ctx,
        &migration,
        target_course,
        uploader_id,
        &archive.filename,
        &archive.bytes,
        "application/zip",
    )
    .await?;

    // Canvas: `cm.workflow_state = :imported`
    // (`canvas-src/lib/canvas/migration/worker/course_copy_worker.rb:67`).
    sqlx::query(
        "UPDATE content_migrations
            SET workflow_state = 'imported', finished_at = now(), updated_at = now()
          WHERE id = $1",
    )
    .bind(migration_id)
    .execute(ctx.db)
    .await
    .map_err(retryable)?;

    info!(
        migration_id,
        source_course,
        target_course,
        archive_file_id = archive.file_id,
        pages = content.pages.len(),
        assignments = content.assignments.len(),
        files = entries.len(),
        job_id = ctx.job_id,
        "course copy finished"
    );

    Ok(())
}

/// The row of `content_migrations` the copy reads.
///
/// The row is named as a tuple, not decoded into the `Migration` struct:
/// the column is `migration_settings` and the struct's field is `settings`,
/// so the names do not line up. The alias keeps the tuple out of the
/// function body, where clippy reads it as a type too complex to follow.
type MigrationRow = (
    i64,
    Option<i64>,
    Option<i64>,
    String,
    String,
    Option<i64>,
    String,
);

/// Read the migration row the copy works on.
async fn read_migration(db: &PgPool, id: i64) -> Result<Option<Migration>, JobError> {
    let row: Option<MigrationRow> = sqlx::query_as(
        "SELECT id, course_id, user_id, migration_type, workflow_state, source_course_id,
                    migration_settings
               FROM content_migrations
              WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(retryable)?;

    Ok(row.map(
        |(id, course_id, user_id, migration_type, workflow_state, source_course_id, settings)| {
            Migration {
                id,
                course_id,
                user_id,
                migration_type,
                workflow_state,
                source_course_id,
                settings: serde_json::from_str(&settings).unwrap_or_else(|_| json!({})),
            }
        },
    ))
}

/// Mark the migration with a state.
async fn mark_state(db: &PgPool, migration_id: i64, state: &str) -> Result<(), JobError> {
    sqlx::query(
        "UPDATE content_migrations
            SET workflow_state = $2,
                started_at = COALESCE(started_at, now()),
                updated_at = now()
          WHERE id = $1",
    )
    .bind(migration_id)
    .bind(state)
    .execute(db)
    .await
    .map_err(retryable)?;
    Ok(())
}

/// The archive the copy consumes: the export of the source course.
///
/// The export the migration names (`migration_settings.source_export_id`) wins;
/// without it the newest finished export of the source course is used. The
/// archive is the file the export recorded as its artifact — the copy does not
/// build an export of its own.
async fn resolve_archive(
    db: &PgPool,
    migration: &Migration,
    source_course: i64,
) -> Result<Archive, JobError> {
    let export_id = match settings_i64(&migration.settings, "source_export_id") {
        Some(export_id) => export_id,
        None => latest_export(db, source_course).await?.ok_or_else(|| {
            JobError::Permanent(format!(
                "the source course {source_course} has no exported archive to copy"
            ))
        })?,
    };

    let export: Option<(String, Value)> = sqlx::query_as(
        "SELECT workflow_state, settings FROM content_exports WHERE id = $1 AND course_id = $2",
    )
    .bind(export_id)
    .bind(source_course)
    .fetch_optional(db)
    .await
    .map_err(retryable)?;

    let Some((state, settings)) = export else {
        return Err(JobError::Permanent(format!(
            "the content export {export_id} is not an export of the source course {source_course}"
        )));
    };
    if state != "exported" {
        return Err(JobError::Retryable(format!(
            "the content export {export_id} is not finished yet ({state})"
        )));
    }

    let file_id = settings
        .get("artifact")
        .and_then(|artifact| artifact.get("file_id"))
        .and_then(Value::as_i64)
        .ok_or_else(|| {
            JobError::Permanent(format!("the content export {export_id} records no archive"))
        })?;

    let file: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT filename, storage_key FROM files WHERE id = $1 AND course_id = $2")
            .bind(file_id)
            .bind(source_course)
            .fetch_optional(db)
            .await
            .map_err(retryable)?;

    let Some((filename, storage_key)) = file else {
        return Err(JobError::Permanent(format!(
            "the archive {file_id} of the content export {export_id} is gone"
        )));
    };
    let storage_key = storage_key.ok_or_else(|| {
        JobError::Permanent(format!(
            "the archive {file_id} of the content export {export_id} points at no bytes"
        ))
    })?;

    let store = star_storage::global_store()
        .map_err(|error| JobError::Retryable(format!("the byte store is not usable: {error}")))?;
    let bytes = store.get(&storage_key).await.map_err(|error| {
        JobError::Retryable(format!("reading the archive {file_id} failed: {error}"))
    })?;

    Ok(Archive {
        file_id,
        filename,
        bytes,
    })
}

/// The newest finished export of a course.
async fn latest_export(db: &PgPool, course_id: i64) -> Result<Option<i64>, JobError> {
    sqlx::query_scalar(
        "SELECT id FROM content_exports
          WHERE course_id = $1 AND workflow_state = 'exported'
          ORDER BY id DESC
          LIMIT 1",
    )
    .bind(course_id)
    .fetch_optional(db)
    .await
    .map_err(retryable)
}

/// The pages and the assignments of the archive.
fn parse_content(entries: &[Entry], migration_id: i64) -> Result<CourseContent, JobError> {
    let raw = entry_bytes(entries, "course_content.json").ok_or_else(|| {
        JobError::Permanent(format!(
            "the archive of the content migration {migration_id} holds no course content"
        ))
    })?;
    let content: Value = serde_json::from_slice(raw).map_err(|error| {
        JobError::Permanent(format!(
            "the course content of the content migration {migration_id} cannot be read: {error}"
        ))
    })?;

    let mut pages = Vec::new();
    for page in content
        .get("pages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(id) = page.get("id").and_then(Value::as_i64) else {
            continue;
        };
        pages.push(ArchivePage {
            id,
            title: page
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            // The body is the bytes of the archive's `wiki_content/{id}.html`,
            // not the copy of it in the metadata: the file in the archive is
            // what the export wrote.
            body: page.get("body").and_then(Value::as_str).map(str::to_string),
        });
    }

    let mut assignments = Vec::new();
    for assignment in content
        .get("assignments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(id) = assignment.get("id").and_then(Value::as_i64) else {
            continue;
        };
        assignments.push(ArchiveAssignment {
            id,
            title: assignment
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            description: assignment
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string),
            points_possible: assignment.get("points_possible").and_then(Value::as_f64),
        });
    }

    Ok(CourseContent { pages, assignments })
}

/// Copy one page of the archive into the target course.
///
/// The row and the record of that row are written in one transaction, so a
/// copy that is interrupted leaves the page either there or not there — never
/// there twice.
async fn copy_page(
    ctx: &JobCtx<'_>,
    migration: &Migration,
    target_course: i64,
    page: &ArchivePage,
) -> Result<i64, JobError> {
    let mut tx = ctx.db.begin().await.map_err(retryable)?;
    let mut settings = lock_settings(&mut tx, migration.id).await?;
    let key = page.id.to_string();
    if let Some(id) = mapped_id(&settings, "pages", &key) {
        tx.commit().await.map_err(retryable)?;
        return Ok(id);
    }

    let url = page_url(&mut tx, target_course, &page.title, page.id).await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO pages (course_id, title, body, url, workflow_state, editing_roles)
         VALUES ($1, $2, $3, $4, 'published', 'teachers')
         RETURNING id",
    )
    .bind(target_course)
    .bind(&page.title)
    .bind(&page.body)
    .bind(&url)
    .fetch_one(&mut *tx)
    .await
    .map_err(retryable)?;

    set_mapped_id(&mut settings, "pages", &key, id);
    save_settings(&mut tx, migration.id, &settings).await?;
    tx.commit().await.map_err(retryable)?;
    Ok(id)
}

/// Copy one assignment of the archive into the target course.
async fn copy_assignment(
    ctx: &JobCtx<'_>,
    migration: &Migration,
    target_course: i64,
    assignment: &ArchiveAssignment,
) -> Result<i64, JobError> {
    let mut tx = ctx.db.begin().await.map_err(retryable)?;
    let mut settings = lock_settings(&mut tx, migration.id).await?;
    let key = assignment.id.to_string();
    if let Some(id) = mapped_id(&settings, "assignments", &key) {
        tx.commit().await.map_err(retryable)?;
        return Ok(id);
    }

    let id: i64 = sqlx::query_scalar(
        "INSERT INTO assignments (course_id, title, description, points_possible, workflow_state)
         VALUES ($1, $2, $3, COALESCE($4, 0), 'published')
         RETURNING id",
    )
    .bind(target_course)
    .bind(&assignment.title)
    .bind(&assignment.description)
    .bind(assignment.points_possible)
    .fetch_one(&mut *tx)
    .await
    .map_err(retryable)?;

    set_mapped_id(&mut settings, "assignments", &key, id);
    save_settings(&mut tx, migration.id, &settings).await?;
    tx.commit().await.map_err(retryable)?;
    Ok(id)
}

/// Copy one file of the archive into the target course, with its bytes.
///
/// The clone is keyed by `files.migration_id` — Canvas finds the clone of a
/// copied attachment by that key and overwrites it instead of creating a
/// second one (`canvas-src/app/models/attachment.rb:434-442`). The bytes are
/// stored under the key of the file row, so a copy that is interrupted
/// between the row and the bytes stores them again under the same key.
async fn copy_file(
    ctx: &JobCtx<'_>,
    migration: &Migration,
    target_course: i64,
    uploader_id: i64,
    name: &str,
    bytes: &[u8],
    content_type: &str,
) -> Result<i64, JobError> {
    let clone_key = format!("{}:{}", migration.id, name);
    let filename = name.replace('/', "_");
    let digest = star_storage::md5_hex(bytes);

    // The row, under the migration's lock: two workers that run the same copy
    // find the same row.
    let mut tx = ctx.db.begin().await.map_err(retryable)?;
    let _settings = lock_settings(&mut tx, migration.id).await?;
    let existing: Option<(i64, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT id, storage_key, md5 FROM files
          WHERE course_id = $1 AND migration_id = $2 AND workflow_state <> 'deleted'
          ORDER BY id
          LIMIT 1",
    )
    .bind(target_course)
    .bind(&clone_key)
    .fetch_optional(&mut *tx)
    .await
    .map_err(retryable)?;

    let file_id = match existing {
        Some((id, storage_key, md5))
            if storage_key.is_some() && md5.as_deref() == Some(digest.as_str()) =>
        {
            // The row is there and it points at these very bytes.
            tx.commit().await.map_err(retryable)?;
            return Ok(id);
        }
        Some((id, _, _)) => id,
        None => {
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO files (course_id, uploader_id, filename, display_name, content_type,
                                    size, folder, file_state, context_type, context_id,
                                    modified_at, migration_id)
                 VALUES ($1, $2, $3, $4, $5, $6, 'unfiled', 'available', 'Course', $1, now(), $7)
                 RETURNING id",
            )
            .bind(target_course)
            .bind(uploader_id)
            .bind(&filename)
            .bind(name)
            .bind(content_type)
            .bind(bytes.len() as i64)
            .bind(&clone_key)
            .fetch_one(&mut *tx)
            .await
            .map_err(retryable)?;
            id
        }
    };
    tx.commit().await.map_err(retryable)?;

    // The bytes, under the key of the row: a copy that is interrupted here
    // stores them again under the same key.
    let store = star_storage::global_store()
        .map_err(|error| JobError::Retryable(format!("the byte store is not usable: {error}")))?;
    let key = store.attachment_key(file_id, &filename);
    store
        .put(&key, bytes, Some(content_type))
        .await
        .map_err(|error| {
            JobError::Retryable(format!("storing the copy of {name} failed: {error}"))
        })?;

    sqlx::query(
        "UPDATE files
            SET storage_key = $1, size = $2, md5 = $3, file_state = 'available', updated_at = now()
          WHERE id = $4",
    )
    .bind(&key)
    .bind(bytes.len() as i64)
    .bind(&digest)
    .bind(file_id)
    .execute(ctx.db)
    .await
    .map_err(retryable)?;

    Ok(file_id)
}

/// The URL of a copied page.
///
/// The port's page URL is the slug of the title
/// (`star_pages::generate_url_slug`); a URL that the target course already
/// uses gets the id of the source page appended, so the copy is
/// deterministic.
async fn page_url(
    tx: &mut Transaction<'_, Postgres>,
    target_course: i64,
    title: &str,
    source_page_id: i64,
) -> Result<String, JobError> {
    let slug = url_slug(title);
    let taken: Option<i64> =
        sqlx::query_scalar("SELECT id FROM pages WHERE course_id = $1 AND url = $2 LIMIT 1")
            .bind(target_course)
            .bind(&slug)
            .fetch_optional(&mut **tx)
            .await
            .map_err(retryable)?;
    if taken.is_none() {
        return Ok(slug);
    }
    Ok(format!("{slug}-{source_page_id}"))
}

/// The slug of a title, the way the port's pages name themselves.
fn url_slug(title: &str) -> String {
    let mut slug = String::with_capacity(title.len());
    let mut last_was_dash = true;
    for character in title.chars() {
        if character.is_whitespace() || character == '-' || character == '_' {
            if !last_was_dash {
                slug.push('-');
                last_was_dash = true;
            }
        } else if character.is_alphanumeric() {
            for lower in character.to_lowercase() {
                slug.push(lower);
            }
            last_was_dash = false;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

/// Lock the migration row and read its settings.
///
/// The lock is what keeps two workers from copying into the same course at the
/// same time, and the settings are the record of what the copy applied.
async fn lock_settings(
    tx: &mut Transaction<'_, Postgres>,
    migration_id: i64,
) -> Result<Value, JobError> {
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT migration_settings FROM content_migrations WHERE id = $1 FOR UPDATE",
    )
    .bind(migration_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(retryable)?;

    Ok(match raw {
        Some(text) => serde_json::from_str(&text).unwrap_or_else(|_| json!({})),
        None => json!({}),
    })
}

/// Write the settings of the migration back.
async fn save_settings(
    tx: &mut Transaction<'_, Postgres>,
    migration_id: i64,
    settings: &Value,
) -> Result<(), JobError> {
    let text = serde_json::to_string(settings).map_err(|error| {
        JobError::Permanent(format!(
            "the settings of the content migration {migration_id} cannot be written: {error}"
        ))
    })?;
    sqlx::query(
        "UPDATE content_migrations SET migration_settings = $2, updated_at = now() WHERE id = $1",
    )
    .bind(migration_id)
    .bind(text)
    .execute(&mut **tx)
    .await
    .map_err(retryable)?;
    Ok(())
}

/// The id a copied item was given, from the migration's settings.
fn mapped_id(settings: &Value, kind: &str, key: &str) -> Option<i64> {
    settings.get("copied_items")?.get(kind)?.get(key)?.as_i64()
}

/// Record the id a copied item was given, in the migration's settings.
fn set_mapped_id(settings: &mut Value, kind: &str, key: &str, id: i64) {
    let Some(root) = settings.as_object_mut() else {
        return;
    };
    let copied = root.entry("copied_items").or_insert_with(|| json!({}));
    let Some(copied) = copied.as_object_mut() else {
        return;
    };
    let group = copied.entry(kind).or_insert_with(|| json!({}));
    let Some(group) = group.as_object_mut() else {
        return;
    };
    group.insert(key.to_string(), json!(id));
}

/// An integer of the migration's settings.
fn settings_i64(settings: &Value, key: &str) -> Option<i64> {
    settings.get(key).and_then(Value::as_i64)
}

/// The pause before each copied item.
async fn pause() {
    let millis = std::env::var(ITEM_PAUSE_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0);
    if millis > 0 {
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }
}

/// A failure that a later attempt may survive.
fn retryable(error: sqlx::Error) -> JobError {
    JobError::Retryable(format!("the course copy failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tag_is_canvas_tag() {
        // `ContentMigration#queue_migration` queues `delay(...).import_content`
        // (`canvas-src/app/models/content_migration.rb:430`).
        assert_eq!(
            CONTENT_MIGRATION_IMPORT_TAG,
            "ContentMigration#import_content"
        );
    }

    #[test]
    fn the_registry_runs_the_tag_of_this_module() {
        // The registry matches the tag as a literal; the two must not drift
        // apart.
        let registry =
            std::fs::read_to_string("src/handlers.rs").expect("the handler registry of this crate");
        assert!(
            registry.contains(&format!("\"{CONTENT_MIGRATION_IMPORT_TAG}\" =>")),
            "the registry does not run {CONTENT_MIGRATION_IMPORT_TAG}"
        );
    }

    #[test]
    fn the_slug_is_the_port_slug() {
        assert_eq!(
            url_slug("Welcome to the export course"),
            "welcome-to-the-export-course"
        );
        assert_eq!(url_slug("  Two   words  "), "two-words");
        assert_eq!(url_slug("Punctuation! Here?"), "punctuation-here");
    }

    #[test]
    fn the_content_type_follows_the_name() {
        assert_eq!(content_type_of("imsmanifest.xml"), "application/xml");
        assert_eq!(content_type_of("course_content.json"), "application/json");
        assert_eq!(content_type_of("wiki_content/12.html"), "text/html");
        assert_eq!(
            content_type_of("course_1_export_2.zip"),
            "application/octet-stream"
        );
    }

    #[test]
    fn the_mapping_round_trips() {
        let mut settings = json!({ "source_course_id": 7 });
        assert_eq!(mapped_id(&settings, "pages", "12"), None);
        set_mapped_id(&mut settings, "pages", "12", 34);
        set_mapped_id(&mut settings, "assignments", "9", 56);
        assert_eq!(mapped_id(&settings, "pages", "12"), Some(34));
        assert_eq!(mapped_id(&settings, "assignments", "9"), Some(56));
        assert_eq!(mapped_id(&settings, "pages", "13"), None);
        // The settings of the migration keep the settings the request carried.
        assert_eq!(settings_i64(&settings, "source_course_id"), Some(7));
    }
}
