//! content_migrations — Canvas `content_migrations_controller` parity.
//!
//! Routes (Canvas `content_migrations` + `available_migrators` actions):
//! - GET  /courses/{courseId}/content_migrations            — index
//! - POST /courses/{courseId}/content_migrations            — create
//! - GET  /courses/{courseId}/content_migrations/{id}       — show
//! - PUT  /courses/{courseId}/content_migrations/{id}       — update
//! - GET  /courses/{courseId}/content_migrations/{id}/selective_data — content_list
//! - GET  /courses/{courseId}/content_migrations/migrators  — available_migrators
//! - GET  /content_migrations/{id}                          — flat show alias
//! - GET  /content_migrations/migrators                     — flat migrators alias
//!
//! Canvas behavior mirrored here (`lib/api/v1/content_migration.rb`):
//! - the migration JSON is `id, user_id, workflow_state, created_at,
//!   started_at, finished_at, migration_type, migration_type_title,
//!   migration_issues_url, migration_issues_count` plus `settings` (source
//!   course info for course copies) and `audit_info` for admins / `?include=`
//! - internal workflow states map to the documented API states:
//!   created → pre_processing, pre_process_error → failed,
//!   exporting/importing → running, imported → completed,
//!   exported → waiting_for_select unless `import_immediately`
//! - POST validates `migration_type` against the course migrators, the
//!   course-copy source course, the .zip destination folder, and the
//!   file-upload requirement (`pre_attachment`, `settings[file_url]` or
//!   `settings[content_export_id]`)
//! - a create without an upload is queued (workflow_state `exporting`, API
//!   `running`); `do_not_run` keeps it in `created`; a selective course copy
//!   stops in `exported` → `waiting_for_select`. A plain course copy is a
//!   job: it is queued as `ContentMigration#import_content` (Canvas'
//!   `queue_migration`, `canvas-src/app/models/content_migration.rb:407-455`)
//!   and the worker imports the archive of the source course into the course
//!   the copy writes into.
//! - pre_processing uploads older than one hour are failed with a migration
//!   issue on index/show (`check_for_pre_processing_timeout`)
//!
//! Attachment binaries are out of scope: `pre_attachment` name/size are stored
//! as metadata only, so no `pre_attachment` upload envelope or `attachment`
//! JSON is returned.

use std::collections::HashMap;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use star_auth::AuthUser;
use star_common::{ApiError, AppState};

/// Canvas `ContentMigration::UPLOAD_TIMEOUT` — pre_processing uploads older
/// than this are failed on the next index/show.
const UPLOAD_TIMEOUT_HOURS: i64 = 1;

/// Canvas' tag for the course copy job.
///
/// `ContentMigration#queue_migration` queues
/// `delay(**queue_opts, on_permanent_failure: :fail_with_error!).import_content`
/// (`canvas-src/app/models/content_migration.rb:430`), and delayed job's tag
/// is `Class#method`
/// (`canvas-src/db/migrate/20101216224513_create_delayed_jobs.rb:49`).
pub const COURSE_COPY_JOB_TAG: &str = "ContentMigration#import_content";

/// Canvas' `max_attempts: 1` for the migration job
/// (`canvas-src/app/models/content_migration.rb:419`): the copy runs once and
/// a failure is permanent.
const COURSE_COPY_MAX_ATTEMPTS: i32 = 1;

/// Canvas' queue name (`canvas-src/config/initializers/delayed_job.rb:80`).
const COURSE_COPY_QUEUE: &str = "canvas_queue";

/// `date_shift_options` keys Canvas `set_date_shift_options` persists.
const DATE_SHIFT_KEYS: [&str; 8] = [
    "shift_dates",
    "remove_dates",
    "old_start_date",
    "old_end_date",
    "new_start_date",
    "new_end_date",
    "day_substitutions",
    "time_zone",
];

/// A Canvas export_system migrator valid for Course contexts
/// (`lib/canvas/plugins/default_plugins.rb` + bundled plugin engines, sorted by
/// plugin name like `Canvas::Plugin.all_for_tag`).
struct Migrator {
    migration_type: &'static str,
    /// Canvas `settings[:requires_file_upload]`.
    requires_file_upload: bool,
    /// Canvas `select_text` — the label shown in the migration picker.
    name: &'static str,
    /// Canvas `display_name` (falling back to `name`) — `migration_type_title`.
    title: &'static str,
    /// Canvas `settings[:required_settings]`.
    required_settings: &'static [&'static str],
}

const COURSE_MIGRATORS: [Migrator; 6] = [
    Migrator {
        migration_type: "canvas_cartridge_importer",
        requires_file_upload: true,
        name: "Canvas Course Export Package",
        title: "Canvas Common Cartridge",
        required_settings: &[],
    },
    Migrator {
        migration_type: "common_cartridge_importer",
        requires_file_upload: true,
        name: "Common Cartridge 1.x Package",
        title: "Common Cartridge",
        required_settings: &[],
    },
    Migrator {
        migration_type: "course_copy_importer",
        requires_file_upload: false,
        name: "Copy a Canvas Course",
        title: "Course Copy",
        required_settings: &["source_course_id"],
    },
    Migrator {
        migration_type: "moodle_converter",
        // Canvas does not set requires_file_upload for the Moodle importer.
        requires_file_upload: false,
        name: "Moodle 1.9/2.x",
        title: "Moodle Importer",
        required_settings: &[],
    },
    Migrator {
        migration_type: "qti_converter",
        requires_file_upload: true,
        name: "QTI .zip file",
        title: "QTI",
        required_settings: &[],
    },
    Migrator {
        migration_type: "zip_file_importer",
        requires_file_upload: true,
        name: "Unzip .zip file into folder",
        title: "File Import",
        required_settings: &["source_folder_id"],
    },
];

/// Columns returned for a content migration row. The issue count is computed
/// in SQL so index/show stay a single round trip per page.
const MIGRATION_SELECT: &str = "SELECT m.id, m.course_id, m.user_id, \
        m.migration_type, m.workflow_state, m.migration_settings, \
        m.source_course_id, sc.name AS source_course_name, \
        m.started_at, m.finished_at, m.created_at, m.updated_at, \
        (SELECT count(*) FROM migration_issues i \
          WHERE i.content_migration_id = m.id) AS migration_issues_count \
     FROM content_migrations m \
     LEFT JOIN courses sc ON sc.id = m.source_course_id";

// ---------------------------------------------------------------------------
// Domain types
// ---------------------------------------------------------------------------

#[derive(Debug, sqlx::FromRow)]
struct ContentMigrationRow {
    id: i64,
    course_id: Option<i64>,
    user_id: Option<i64>,
    migration_type: String,
    workflow_state: String,
    migration_settings: String,
    source_course_id: Option<i64>,
    source_course_name: Option<String>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    migration_issues_count: i64,
}

// ---------------------------------------------------------------------------
// Canvas JSON helpers
// ---------------------------------------------------------------------------

pub(crate) fn ts(value: &DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn opt_ts(value: &Option<DateTime<Utc>>) -> Option<String> {
    value.as_ref().map(ts)
}

fn parse_settings(raw: &str) -> Value {
    match serde_json::from_str::<Value>(raw) {
        Ok(value @ Value::Object(_)) => value,
        _ => json!({}),
    }
}

/// Canvas `Canvas::Plugin.value_to_boolean`.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(value)) => value.as_f64().map(|v| v != 0.0).unwrap_or(false),
        Some(Value::String(text)) => {
            let text = text.trim().to_ascii_lowercase();
            matches!(text.as_str(), "yes" | "y" | "true" | "t" | "on" | "1")
                || text.parse::<f64>().map(|v| v != 0.0).unwrap_or(false)
        }
        _ => false,
    }
}

/// Canvas `ContentMigration` state → documented API workflow_state.
fn api_workflow_state(state: &str, import_immediately: bool) -> &str {
    match state {
        "created" => "pre_processing",
        "pre_process_error" => "failed",
        "exported" if !import_immediately => "waiting_for_select",
        "exporting" | "importing" | "exported" => "running",
        "imported" => "completed",
        other => other,
    }
}

fn migrator(migration_type: &str) -> Option<&'static Migrator> {
    COURSE_MIGRATORS
        .iter()
        .find(|migrator| migrator.migration_type == migration_type)
}

fn migration_type_title(migration_type: &str) -> Option<&'static str> {
    migrator(migration_type).map(|migrator| migrator.title)
}

fn migrator_json(migrator: &Migrator) -> Value {
    json!({
        "type": migrator.migration_type,
        "requires_file_upload": migrator.requires_file_upload,
        "name": migrator.name,
        "required_settings": migrator.required_settings,
    })
}

fn migrators_json() -> Value {
    Value::Array(COURSE_MIGRATORS.iter().map(migrator_json).collect())
}

// ---------------------------------------------------------------------------
// Request-body helpers (JSON bodies; no serde derives in this crate)
// ---------------------------------------------------------------------------

fn json_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn json_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn object_i64(settings: Option<&Map<String, Value>>, key: &str) -> Option<i64> {
    settings
        .and_then(|settings| settings.get(key))
        .and_then(json_i64)
}

/// Canvas `params.dig(:settings, key).present?`.
fn object_present(settings: Option<&Map<String, Value>>, key: &str) -> bool {
    match settings.and_then(|settings| settings.get(key)) {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(_) => true,
    }
}

/// Canvas `set_date_shift_options` (only persisted when enabled).
fn merge_date_shift(
    payload: &Value,
    merged: &mut Map<String, Value>,
) -> Option<(StatusCode, Json<Value>)> {
    let date_shift = payload
        .get("date_shift_options")
        .and_then(Value::as_object)?;
    let shift_dates = truthy(date_shift.get("shift_dates"));
    let remove_dates = truthy(date_shift.get("remove_dates"));
    if shift_dates && remove_dates {
        return Some((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "date_shift_options": [
                    "cannot specify shift_dates and remove_dates simultaneously"
                ]
            })),
        ));
    }
    if shift_dates || remove_dates {
        let mut kept = Map::new();
        for key in DATE_SHIFT_KEYS {
            if let Some(value) = date_shift.get(key) {
                kept.insert(key.to_string(), value.clone());
            }
        }
        merged.insert("date_shift_options".to_string(), Value::Object(kept));
    }
    None
}

fn bad_request(message: &str) -> (StatusCode, Json<Value>) {
    (StatusCode::BAD_REQUEST, Json(json!({ "message": message })))
}

/// The outcome of a create: either the id of the new migration, or the
/// Canvas-rendered error body that must be returned verbatim.
type CreatedMigration = Result<i64, (StatusCode, Json<Value>)>;

fn includes_audit_info(params: &HashMap<String, String>) -> bool {
    ["include", "include[]"].iter().any(|key| {
        params
            .get(*key)
            .map(|value| value.split(',').any(|item| item.trim() == "audit_info"))
            .unwrap_or(false)
    })
}

// ---------------------------------------------------------------------------
// Permission helpers
// ---------------------------------------------------------------------------

pub(crate) fn is_admin(auth: &AuthUser) -> bool {
    auth.role == "admin"
}

/// 404 unless the course exists (Canvas `require_context`).
pub(crate) async fn ensure_course(db: &PgPool, course_id: i64) -> Result<(), ApiError> {
    let row: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM courses WHERE id = $1")
        .bind(course_id)
        .fetch_optional(db)
        .await?;
    row.map(|_| ()).ok_or(ApiError::NotFound)
}

/// Canvas `manage_course_content`: teachers/designers/TAs and global admins.
pub(crate) async fn manages_course(
    db: &PgPool,
    auth: &AuthUser,
    course_id: i64,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }
    let row: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM enrollments \
         WHERE user_id = $1 AND course_id = $2 AND role IN ('teacher', 'ta', 'designer') LIMIT 1",
    )
    .bind(auth.id)
    .bind(course_id)
    .fetch_optional(db)
    .await?;
    Ok(row.is_some())
}

/// Canvas pagination params (page default 1, per_page default 10, max 100).
pub(crate) fn pagination(params: &HashMap<String, String>) -> (i64, i64) {
    let page = params
        .get("page")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(1)
        .max(1);
    let per_page = params
        .get("per_page")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(10)
        .clamp(1, 100);
    (per_page, (page - 1) * per_page)
}

// ---------------------------------------------------------------------------
// Serialization
// ---------------------------------------------------------------------------

/// Canvas `content_migration_json`.
fn migration_json(row: &ContentMigrationRow, include_audit: bool) -> Value {
    let settings = parse_settings(&row.migration_settings);
    let import_immediately = settings
        .get("import_immediately")
        .map(|value| truthy(Some(value)))
        .unwrap_or(false);

    let mut json = json!({
        "id": row.id,
        "user_id": row.user_id,
        "workflow_state": api_workflow_state(&row.workflow_state, import_immediately),
        "created_at": ts(&row.created_at),
        "started_at": opt_ts(&row.started_at),
        "finished_at": opt_ts(&row.finished_at),
        "migration_type": row.migration_type,
        "migration_issues_url": row.course_id.map(|course_id| format!(
            "/api/v1/courses/{course_id}/content_migrations/{}/migration_issues",
            row.id
        )),
        "migration_issues_count": row.migration_issues_count,
    });

    if let Some(title) = migration_type_title(&row.migration_type) {
        json["migration_type_title"] = json!(title);
    }

    // Canvas exposes source course info for same-root-account course copies
    // (this workspace has a single implicit account).
    if let (Some(source_id), Some(source_name)) =
        (row.source_course_id, row.source_course_name.as_deref())
    {
        json["settings"] = json!({
            "source_course_id": source_id,
            "source_course_name": source_name,
            "source_course_html_url": format!("/courses/{source_id}"),
        });
    }

    // Canvas includes audit_info for site admins or `?include=audit_info`.
    if include_audit {
        json["audit_info"] = json!({
            "id": row.id,
            "user_id": row.user_id,
            "migration_settings": settings,
            "started_at": opt_ts(&row.started_at),
            "finished_at": opt_ts(&row.finished_at),
            "created_at": ts(&row.created_at),
            "updated_at": ts(&row.updated_at),
            "progress": Value::Null,
            "context_type": "Course",
            "source_course_id": row.source_course_id,
            "migration_type": row.migration_type,
        });
    }

    json
}

// ---------------------------------------------------------------------------
// Lookup + pre-processing timeout
// ---------------------------------------------------------------------------

async fn find_course_migration(
    db: &PgPool,
    course_id: i64,
    id: i64,
) -> Result<ContentMigrationRow, ApiError> {
    let sql = format!("{MIGRATION_SELECT} WHERE m.id = $1 AND m.course_id = $2");
    sqlx::query_as(&sql)
        .bind(id)
        .bind(course_id)
        .fetch_optional(db)
        .await?
        .ok_or(ApiError::NotFound)
}

async fn find_migration(db: &PgPool, id: i64) -> Result<ContentMigrationRow, ApiError> {
    let sql = format!("{MIGRATION_SELECT} WHERE m.id = $1");
    sqlx::query_as(&sql)
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or(ApiError::NotFound)
}

/// Canvas `check_for_pre_processing_timeout`: fail uploads stuck in
/// pre_processing for more than an hour and record a migration issue.
async fn check_pre_processing_timeout(
    db: &PgPool,
    row: &mut ContentMigrationRow,
) -> Result<(), ApiError> {
    if row.workflow_state != "pre_processing" {
        return Ok(());
    }
    if row.updated_at + Duration::hours(UPLOAD_TIMEOUT_HOURS) >= Utc::now() {
        return Ok(());
    }

    sqlx::query(
        "INSERT INTO migration_issues \
         (content_migration_id, description, issue_type) \
         VALUES ($1, 'The file upload process timed out.', 'error')",
    )
    .bind(row.id)
    .execute(db)
    .await?;

    sqlx::query(
        "UPDATE content_migrations \
         SET workflow_state = 'failed', finished_at = now(), updated_at = now() \
         WHERE id = $1",
    )
    .bind(row.id)
    .execute(db)
    .await?;

    row.workflow_state = "failed".to_string();
    row.finished_at = Some(Utc::now());
    row.migration_issues_count += 1;
    Ok(())
}

/// Read authorization for a migration row (Canvas `manage_course_content`).
async fn authorize_migration(
    db: &PgPool,
    auth: &AuthUser,
    row: &ContentMigrationRow,
) -> Result<(), ApiError> {
    match row.course_id {
        Some(course_id) => {
            if manages_course(db, auth, course_id).await? {
                Ok(())
            } else {
                Err(ApiError::Forbidden)
            }
        }
        None => {
            if is_admin(auth) {
                Ok(())
            } else {
                Err(ApiError::Forbidden)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// GET /courses/{courseId}/content_migrations — Canvas `index`, newest first.
async fn list_migrations(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    Query(params): Query<HashMap<String, String>>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    ensure_course(&state.db, course_id).await?;
    if !manages_course(&state.db, &auth, course_id).await? {
        return Err(ApiError::Forbidden);
    }

    let (per_page, offset) = pagination(&params);
    let sql =
        format!("{MIGRATION_SELECT} WHERE m.course_id = $1 ORDER BY m.id DESC LIMIT $2 OFFSET $3");
    let mut rows: Vec<ContentMigrationRow> = sqlx::query_as(&sql)
        .bind(course_id)
        .bind(per_page)
        .bind(offset)
        .fetch_all(&state.db)
        .await?;

    for row in rows.iter_mut() {
        check_pre_processing_timeout(&state.db, row).await?;
    }

    // Canvas includes audit_info for site admins or `?include=audit_info`.
    let include_audit = is_admin(&auth) || includes_audit_info(&params);
    Ok(Json(Value::Array(
        rows.iter()
            .map(|row| migration_json(row, include_audit))
            .collect(),
    )))
}

/// POST /courses/{courseId}/content_migrations — Canvas `create`.
async fn create_migration(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    body: Option<Json<Value>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    ensure_course(&state.db, course_id).await?;
    if !manages_course(&state.db, &auth, course_id).await? {
        return Err(ApiError::Forbidden);
    }

    let payload = body.map(|Json(value)| value).unwrap_or(Value::Null);
    let id = match create_migration_for_context(
        &state,
        &auth,
        MigrationContext::Course(course_id),
        &payload,
    )
    .await?
    {
        Ok(id) => id,
        Err(response) => return Ok(response),
    };
    let row = find_course_migration(&state.db, course_id, id).await?;
    // Canvas renders the created migration as JSON with HTTP 200.
    Ok((StatusCode::OK, Json(migration_json(&row, is_admin(&auth)))))
}

/// Create a content migration in any Canvas context.
///
/// Shared by the course, account, group and user variants of the create
/// route: Canvas  only differs in the
/// context it resolves.
async fn create_migration_for_context(
    state: &AppState,
    auth: &AuthUser,
    context: MigrationContext,
    payload: &Value,
) -> Result<CreatedMigration, ApiError> {
    let course_id = context_course(&state.db, context).await?;
    let migration_type = payload
        .get("migration_type")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");

    let Some(plugin) = migrator(migration_type) else {
        return Ok(Err(bad_request("Invalid migration_type")));
    };

    let settings = payload.get("settings").and_then(Value::as_object);

    // File-upload migrators accept pre_attachment metadata, settings[file_url]
    // (remote download) or settings[content_export_id] (Canvas export import).
    let pre_attachment = payload.get("pre_attachment").and_then(Value::as_object);
    let attachment_name = pre_attachment
        .and_then(|params| params.get("name"))
        .and_then(json_string);
    let attachment_size = pre_attachment
        .and_then(|params| params.get("size"))
        .and_then(json_i64);

    if plugin.requires_file_upload
        && attachment_name.is_none()
        && !object_present(settings, "file_url")
        && !object_present(settings, "content_export_id")
    {
        return Ok(Err(bad_request(
            "File upload, file_url, or content_export_id is required",
        )));
    }

    // Canvas::Migration::Validators::CourseCopyValidator.
    let mut source_course_id = None;
    if migration_type == "course_copy_importer" {
        let Some(source_id) = object_i64(settings, "source_course_id") else {
            return Ok(Err(bad_request("A course copy requires a source course.")));
        };
        let source: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM courses WHERE id = $1")
            .bind(source_id)
            .fetch_optional(&state.db)
            .await?;
        if source.is_none() {
            return Ok(Err(bad_request("The source course was not found.")));
        }
        if !manages_course(&state.db, auth, source_id).await? {
            return Ok(Err(bad_request(
                "You are not allowed to copy the source course.",
            )));
        }
        source_course_id = Some(source_id);
    }

    // The archive a course copy consumes is the export of the *source* course:
    // Canvas' `CourseCopyWorker` exports the source course and imports that
    // export (`canvas-src/lib/canvas/migration/worker/course_copy_worker.rb:35-64`),
    // so the export belongs to the source course and not to the course the
    // copy writes into. A copy that names an export must name a finished one.
    if migration_type == "course_copy_importer" {
        if let Some(export_id) = object_i64(settings, "source_export_id") {
            let export: Option<(Option<i64>, String)> = sqlx::query_as(
                "SELECT course_id, workflow_state FROM content_exports WHERE id = $1",
            )
            .bind(export_id)
            .fetch_optional(&state.db)
            .await?;
            let Some((export_course_id, export_state)) = export else {
                return Ok(Err(bad_request("invalid content export")));
            };
            if export_course_id != source_course_id {
                return Ok(Err(bad_request("invalid content export")));
            }
            if export_state != "exported" {
                return Ok(Err(bad_request("content export is incomplete")));
            }
        }
    }

    // Canvas::Migration::Validators::ZipImporterValidator.
    if migration_type == "zip_file_importer" {
        let Some(folder_id) = object_i64(settings, "folder_id") else {
            return Ok(Err(bad_request(
                "A .zip upload requires a folder to upload to.",
            )));
        };
        let folder: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM folders \
             WHERE id = $1 AND context_type = 'Course' AND context_id = $2 \
               AND workflow_state <> 'deleted'",
        )
        .bind(folder_id)
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;
        if folder.is_none() {
            return Ok(Err(bad_request(
                "The specified folder couldn't be found in this course.",
            )));
        }
    }

    // Canvas `link_content_export_attachment`: the referenced export must be
    // readable and finished before it can seed the migration.
    if object_present(settings, "content_export_id") {
        let export_id = object_i64(settings, "content_export_id");
        let export: Option<(Option<i64>, String)> = match export_id {
            Some(export_id) => {
                sqlx::query_as(
                    "SELECT course_id, workflow_state FROM content_exports WHERE id = $1",
                )
                .bind(export_id)
                .fetch_optional(&state.db)
                .await?
            }
            None => None,
        };
        let Some((export_course_id, export_state)) = export else {
            return Ok(Err(bad_request("invalid content export")));
        };
        if export_course_id != course_id {
            return Ok(Err(bad_request("invalid content export")));
        }
        if export_state != "exported" {
            return Ok(Err(bad_request("content export is incomplete")));
        }
    }

    // Canvas `update_migration_settings`: settings keys merge at the top level
    // of migration_settings.
    let mut merged: Map<String, Value> = Map::new();
    if let Some(settings) = settings {
        for (key, value) in settings {
            merged.insert(key.clone(), value.clone());
        }
    }

    // Canvas `set_date_shift_options` (only persisted when enabled).
    if let Some((status, json)) = merge_date_shift(payload, &mut merged) {
        return Ok(Err((status, json)));
    }

    let selective_import = truthy(payload.get("selective_import"));
    let do_not_run = truthy(payload.get("do_not_run"));

    if !selective_import {
        let selection = if migration_type == "course_copy_importer" {
            payload.get("select").filter(|value| value.is_object())
        } else {
            None
        };
        let copy = selection.or_else(|| payload.get("copy").filter(|value| value.is_object()));
        if let Some(copy_options) = copy {
            merged.insert("copy_options".to_string(), copy_options.clone());
        }
    }

    // Canvas update_migration import_immediately bookkeeping.
    if selective_import {
        merged.insert("import_immediately".to_string(), Value::Bool(false));
    } else if !object_present(Some(&merged), "copy_options") {
        merged.insert("import_immediately".to_string(), Value::Bool(true));
    }

    // Canvas `copy_course` (`canvas-src/app/controllers/courses_controller.rb:3082-3089`):
    // a plain course copy imports everything and imports it right away.
    if migration_type == "course_copy_importer" && !selective_import && !do_not_run {
        merged
            .entry("copy_options".to_string())
            .or_insert_with(|| json!({ "everything": true }));
        merged
            .entry("migration_ids_to_import".to_string())
            .or_insert_with(|| json!({ "copy": { "everything": true } }));
        merged.insert("import_immediately".to_string(), Value::Bool(true));
    }

    let now = Utc::now();
    let (workflow_state, started_at) = if pre_attachment.is_some() {
        ("pre_processing", Some(now))
    } else if selective_import && migration_type == "course_copy_importer" {
        ("exported", None)
    } else if do_not_run {
        ("created", None)
    } else if migration_type == "course_copy_importer" {
        // Canvas: `workflow_state = "importing"` before `queue_migration`
        // (`canvas-src/app/controllers/courses_controller.rb:3088-3090`).
        ("importing", Some(now))
    } else {
        ("exporting", Some(now))
    };

    let migration_settings =
        serde_json::to_string(&Value::Object(merged)).unwrap_or_else(|_| "{}".to_string());

    let id: i64 = sqlx::query_scalar(
        "INSERT INTO content_migrations \
         (course_id, user_id, context_type, context_id, migration_type, workflow_state, \
          migration_settings, source_course_id, attachment_name, attachment_size, started_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING id",
    )
    .bind(course_id)
    .bind(auth.id)
    .bind(context.type_name())
    .bind(context.id())
    .bind(migration_type)
    .bind(workflow_state)
    .bind(migration_settings)
    .bind(source_course_id)
    .bind(attachment_name.as_deref())
    .bind(attachment_size)
    .bind(started_at)
    .fetch_one(&state.db)
    .await?;

    // Canvas `copy_course` queues the migration it built
    // (`canvas-src/app/controllers/courses_controller.rb:3090`): a plain course
    // copy is a job, and the worker imports the archive of the source course
    // into the course the copy writes into.
    if migration_type == "course_copy_importer" && !selective_import && !do_not_run {
        enqueue_course_copy(&state.db, auth.id, id).await?;
    }

    Ok(Ok(id))
}

/// The handler string of a course copy job: the tag and the payload that names
/// the migration row.
fn course_copy_handler(migration_id: i64) -> String {
    format!(
        "{COURSE_COPY_JOB_TAG} {}",
        json!({ "content_migration_id": migration_id })
    )
}

/// Enqueue the course copy job for a migration row.
///
/// The row goes into Canvas' `delayed_jobs` table — the queue Canvas runs the
/// copy in — with the tag, the handler payload, `max_attempts: 1` and
/// `Delayed::LOW_PRIORITY`
/// (`canvas-src/app/models/content_migration.rb:407-455`).
async fn enqueue_course_copy(db: &PgPool, user_id: i64, migration_id: i64) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO delayed_jobs (tag, handler, queue, workflow_state, progress,
                                  user_id, context_type, context_id, max_attempts, priority)
         VALUES ($1, $2, $3, 'queued', 0, $4, 'ContentMigration', $5, $6, 0)",
    )
    .bind(COURSE_COPY_JOB_TAG)
    .bind(course_copy_handler(migration_id))
    .bind(COURSE_COPY_QUEUE)
    .bind(user_id)
    .bind(migration_id)
    .bind(COURSE_COPY_MAX_ATTEMPTS)
    .execute(db)
    .await?;
    Ok(())
}

/// GET /courses/{courseId}/content_migrations/{id} — Canvas `show`.
async fn show_course_migration(
    State(state): State<AppState>,
    Path((course_id, id)): Path<(i64, i64)>,
    Query(params): Query<HashMap<String, String>>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    ensure_course(&state.db, course_id).await?;
    if !manages_course(&state.db, &auth, course_id).await? {
        return Err(ApiError::Forbidden);
    }

    let mut row = find_course_migration(&state.db, course_id, id).await?;
    check_pre_processing_timeout(&state.db, &mut row).await?;

    let include_audit = is_admin(&auth) || includes_audit_info(&params);
    Ok(Json(migration_json(&row, include_audit)))
}

/// GET /content_migrations/{id} — flat show alias.
async fn show_migration(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<HashMap<String, String>>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    let mut row = find_migration(&state.db, id).await?;
    authorize_migration(&state.db, &auth, &row).await?;
    check_pre_processing_timeout(&state.db, &mut row).await?;

    let include_audit = is_admin(&auth) || includes_audit_info(&params);
    Ok(Json(migration_json(&row, include_audit)))
}

/// GET /courses/{courseId}/content_migrations/migrators — Canvas
/// `available_migrators` filtered to Course-valid migrators.
async fn list_course_migrators(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    ensure_course(&state.db, course_id).await?;
    if !manages_course(&state.db, &auth, course_id).await? {
        return Err(ApiError::Forbidden);
    }
    Ok(Json(migrators_json()))
}

/// GET /content_migrations/migrators — flat migrators alias (same Course list).
async fn list_migrators(_auth: AuthUser) -> Json<Value> {
    Json(migrators_json())
}

/// PUT /courses/{courseId}/content_migrations/{id} — Canvas `update`.
///
/// Mirrors `update_migration`: the migration type cannot change, `settings`
/// and `date_shift_options` merge into the stored migration_settings, and a
/// `pre_attachment` restarts the upload (workflow_state `pre_processing`).
/// No worker runs in this workspace, so without a `pre_attachment` the
/// workflow_state is left untouched.
async fn update_course_migration(
    State(state): State<AppState>,
    Path((course_id, id)): Path<(i64, i64)>,
    auth: AuthUser,
    body: Option<Json<Value>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    ensure_course(&state.db, course_id).await?;
    if !manages_course(&state.db, &auth, course_id).await? {
        return Err(ApiError::Forbidden);
    }

    let mut row = find_course_migration(&state.db, course_id, id).await?;
    check_pre_processing_timeout(&state.db, &mut row).await?;

    let payload = body.map(|Json(value)| value).unwrap_or(Value::Null);
    apply_migration_update(&state, &auth, row, payload).await
}

// ---------------------------------------------------------------------------
// Selective import data (Canvas `content_list`)
// ---------------------------------------------------------------------------

/// One top-level selective import section (Canvas
/// `Canvas::Migration::Helpers::SelectiveContentFormatter`).
struct SelectiveSection {
    /// Canvas node `type`.
    kind: &'static str,
    title: &'static str,
    table: &'static str,
    title_column: &'static str,
}

const SELECTIVE_SECTIONS: [SelectiveSection; 9] = [
    SelectiveSection {
        kind: "context_modules",
        title: "Modules",
        table: "modules",
        title_column: "name",
    },
    SelectiveSection {
        kind: "assignments",
        title: "Assignments",
        table: "assignments",
        title_column: "title",
    },
    SelectiveSection {
        kind: "quizzes",
        title: "Quizzes",
        table: "quizzes",
        title_column: "title",
    },
    SelectiveSection {
        kind: "discussion_topics",
        title: "Discussions",
        table: "discussion_topics",
        title_column: "title",
    },
    SelectiveSection {
        kind: "wiki_pages",
        title: "Pages",
        table: "pages",
        title_column: "title",
    },
    SelectiveSection {
        kind: "announcements",
        title: "Announcements",
        table: "announcements",
        title_column: "title",
    },
    SelectiveSection {
        kind: "rubrics",
        title: "Rubrics",
        table: "rubrics",
        title_column: "title",
    },
    SelectiveSection {
        kind: "groups",
        title: "Groups",
        table: "groups",
        title_column: "name",
    },
    SelectiveSection {
        kind: "attachments",
        title: "Files",
        table: "files",
        title_column: "filename",
    },
];

fn selective_section(kind: &str) -> Option<&'static SelectiveSection> {
    SELECTIVE_SECTIONS
        .iter()
        .find(|section| section.kind == kind)
}

/// GET /courses/{courseId}/content_migrations/{id}/selective_data — Canvas
/// `content_list`. Without `type` the top-level section list is returned;
/// with a known `type` the section's items. Unknown types are a 400 with
/// Canvas' `unsupported migration type` message.
async fn selective_data(
    State(state): State<AppState>,
    Path((course_id, id)): Path<(i64, i64)>,
    Query(params): Query<HashMap<String, String>>,
    auth: AuthUser,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    ensure_course(&state.db, course_id).await?;
    if !manages_course(&state.db, &auth, course_id).await? {
        return Err(ApiError::Forbidden);
    }

    let row = find_course_migration(&state.db, course_id, id).await?;
    let base_url = format!("/api/v1/courses/{course_id}/content_migrations/{id}/selective_data");
    selective_data_for(&state, Some(course_id), base_url, row, &params).await
}

/// The shared body of the selective import listing.
async fn selective_data_for(
    state: &AppState,
    course_id: Option<i64>,
    base_url: String,
    row: ContentMigrationRow,
    params: &HashMap<String, String>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    // Course copies enumerate the source course; everything else the target.
    let source_course_id = row.source_course_id.or(course_id);
    let requested = params
        .get("type")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty());

    let Some(kind) = requested else {
        let mut nodes = vec![json!({
            "type": "course_settings",
            "property": "copy[all_course_settings]",
            "title": "Course Settings",
        })];
        for section in SELECTIVE_SECTIONS.iter() {
            let count_sql = format!(
                "SELECT count(*) FROM {} WHERE course_id = $1",
                section.table
            );
            let count: i64 = sqlx::query_scalar(&count_sql)
                .bind(source_course_id)
                .fetch_one(&state.db)
                .await?;
            nodes.push(json!({
                "type": section.kind,
                "property": format!("copy[all_{}]", section.kind),
                "title": section.title,
                "count": count,
                "sub_items_url": format!("{base_url}?type={}", section.kind),
            }));
        }
        return Ok((StatusCode::OK, Json(Value::Array(nodes))));
    };

    let Some(section) = selective_section(kind) else {
        return Ok(bad_request("unsupported migration type"));
    };

    let items_sql = format!(
        "SELECT id, {} FROM {} WHERE course_id = $1 ORDER BY id LIMIT 100",
        section.title_column, section.table
    );
    let rows: Vec<(i64, Option<String>)> = sqlx::query_as(&items_sql)
        .bind(source_course_id)
        .fetch_all(&state.db)
        .await?;

    let item_type = if section.kind == "context_modules" {
        "modules"
    } else {
        section.kind
    };
    let nodes: Vec<Value> = rows
        .into_iter()
        .map(|(item_id, title)| {
            json!({
                "type": item_type,
                "title": title,
                "property": format!("copy[{}][{item_id}]", section.kind),
            })
        })
        .collect();
    Ok((StatusCode::OK, Json(Value::Array(nodes))))
}

// ---------------------------------------------------------------------------
// Account, group and user contexts
//
// Canvas `ContentMigration` belongs to a polymorphic context
// (`belongs_to :context, polymorphic: [:course, :account, :group, { context_user: "User" }]`)
// and `ContentMigrationsController` serves the same actions for each of them.
// The port stored the context in `course_id` alone, so the account, group and
// user variants were missing; migration 0217 added `context_type` and
// `context_id` for that.
// ---------------------------------------------------------------------------

/// The Canvas context a content migration belongs to.
#[derive(Debug, Clone, Copy)]
enum MigrationContext {
    Course(i64),
    Account(i64),
    Group(i64),
    User(i64),
}

impl MigrationContext {
    /// The `context_type` Canvas stores.
    fn type_name(self) -> &'static str {
        match self {
            MigrationContext::Course(_) => "Course",
            MigrationContext::Account(_) => "Account",
            MigrationContext::Group(_) => "Group",
            MigrationContext::User(_) => "User",
        }
    }

    fn id(self) -> i64 {
        match self {
            MigrationContext::Course(id)
            | MigrationContext::Account(id)
            | MigrationContext::Group(id)
            | MigrationContext::User(id) => id,
        }
    }
}

/// Canvas `require_context`: the context has to exist.
async fn context_exists(db: &PgPool, context: MigrationContext) -> Result<bool, ApiError> {
    let row: Option<(i32,)> = match context {
        MigrationContext::Course(id) => {
            sqlx::query_as("SELECT 1 FROM courses WHERE id = $1")
                .bind(id)
                .fetch_optional(db)
                .await?
        }
        MigrationContext::Account(id) => {
            sqlx::query_as("SELECT 1 FROM accounts WHERE id = $1")
                .bind(id)
                .fetch_optional(db)
                .await?
        }
        MigrationContext::Group(id) => {
            sqlx::query_as("SELECT 1 FROM groups WHERE id = $1")
                .bind(id)
                .fetch_optional(db)
                .await?
        }
        MigrationContext::User(id) => {
            sqlx::query_as("SELECT 1 FROM users WHERE id = $1")
                .bind(id)
                .fetch_optional(db)
                .await?
        }
    };
    Ok(row.is_some())
}

/// Canvas `authorized_action(@context, @current_user, :manage_course_content)`
/// for each context type.
async fn manages_context(
    db: &PgPool,
    auth: &AuthUser,
    context: MigrationContext,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }
    match context {
        MigrationContext::Course(course_id) => manages_course(db, auth, course_id).await,
        MigrationContext::Account(account_id) => {
            let row: Option<(i32,)> = sqlx::query_as(
                "SELECT 1 FROM account_users WHERE user_id = $1 AND account_id = $2 LIMIT 1",
            )
            .bind(auth.id)
            .bind(account_id)
            .fetch_optional(db)
            .await?;
            Ok(row.is_some())
        }
        MigrationContext::Group(group_id) => {
            // A group member, or a teacher of the parent course.
            let member: Option<(i32,)> = sqlx::query_as(
                "SELECT 1 FROM group_memberships \
                 WHERE group_id = $1 AND user_id = $2 AND workflow_state = 'accepted' LIMIT 1",
            )
            .bind(group_id)
            .bind(auth.id)
            .fetch_optional(db)
            .await?;
            if member.is_some() {
                return Ok(true);
            }
            let group: Option<(Option<i64>,)> =
                sqlx::query_as("SELECT course_id FROM groups WHERE id = $1")
                    .bind(group_id)
                    .fetch_optional(db)
                    .await?;
            match group {
                Some((Some(course_id),)) => manages_course(db, auth, course_id).await,
                _ => Ok(false),
            }
        }
        MigrationContext::User(user_id) => Ok(auth.id == user_id),
    }
}

/// Find a migration inside a context.
async fn find_context_migration(
    db: &PgPool,
    context: MigrationContext,
    id: i64,
) -> Result<ContentMigrationRow, ApiError> {
    let sql =
        format!("{MIGRATION_SELECT} WHERE m.id = $1 AND m.context_type = $2 AND m.context_id = $3");
    sqlx::query_as(&sql)
        .bind(id)
        .bind(context.type_name())
        .bind(context.id())
        .fetch_optional(db)
        .await?
        .ok_or(ApiError::NotFound)
}

/// The course whose content a context's selective import enumerates.
async fn context_course(db: &PgPool, context: MigrationContext) -> Result<Option<i64>, ApiError> {
    match context {
        MigrationContext::Course(course_id) => Ok(Some(course_id)),
        MigrationContext::Group(group_id) => {
            let group: Option<(Option<i64>,)> =
                sqlx::query_as("SELECT course_id FROM groups WHERE id = $1")
                    .bind(group_id)
                    .fetch_optional(db)
                    .await?;
            Ok(group.and_then(|(course_id,)| course_id))
        }
        MigrationContext::Account(account_id) => {
            let course: Option<(i64,)> =
                sqlx::query_as("SELECT id FROM courses WHERE account_id = $1 ORDER BY id LIMIT 1")
                    .bind(account_id)
                    .fetch_optional(db)
                    .await?;
            Ok(course.map(|(id,)| id))
        }
        MigrationContext::User(user_id) => {
            let course: Option<(i64,)> = sqlx::query_as(
                "SELECT course_id FROM enrollments WHERE user_id = $1 ORDER BY course_id LIMIT 1",
            )
            .bind(user_id)
            .fetch_optional(db)
            .await?;
            Ok(course.map(|(id,)| id))
        }
    }
}

/// GET /{contexts}/{id}/content_migrations — Canvas `index`.
async fn list_context_migrations(
    state: &AppState,
    auth: &AuthUser,
    context: MigrationContext,
    params: &HashMap<String, String>,
) -> Result<Json<Value>, ApiError> {
    if !context_exists(&state.db, context).await? {
        return Err(ApiError::NotFound);
    }
    if !manages_context(&state.db, auth, context).await? {
        return Err(ApiError::Forbidden);
    }

    let (per_page, offset) = pagination(params);
    let sql = format!(
        "{MIGRATION_SELECT} WHERE m.context_type = $1 AND m.context_id = $2 \
         ORDER BY m.id DESC LIMIT $3 OFFSET $4"
    );
    let mut rows: Vec<ContentMigrationRow> = sqlx::query_as(&sql)
        .bind(context.type_name())
        .bind(context.id())
        .bind(per_page)
        .bind(offset)
        .fetch_all(&state.db)
        .await?;

    for row in rows.iter_mut() {
        check_pre_processing_timeout(&state.db, row).await?;
    }

    let include_audit = is_admin(auth) || includes_audit_info(params);
    Ok(Json(Value::Array(
        rows.iter()
            .map(|row| migration_json(row, include_audit))
            .collect(),
    )))
}

/// GET /{contexts}/{id}/content_migrations/migrators — Canvas
/// `available_migrators`.
async fn list_context_migrators(
    state: &AppState,
    auth: &AuthUser,
    context: MigrationContext,
) -> Result<Json<Value>, ApiError> {
    if !context_exists(&state.db, context).await? {
        return Err(ApiError::NotFound);
    }
    if !manages_context(&state.db, auth, context).await? {
        return Err(ApiError::Forbidden);
    }
    Ok(Json(migrators_json()))
}

/// GET /{contexts}/{id}/content_migrations/{id} — Canvas `show`.
async fn show_context_migration(
    state: &AppState,
    auth: &AuthUser,
    context: MigrationContext,
    id: i64,
    params: &HashMap<String, String>,
) -> Result<Json<Value>, ApiError> {
    if !context_exists(&state.db, context).await? {
        return Err(ApiError::NotFound);
    }
    if !manages_context(&state.db, auth, context).await? {
        return Err(ApiError::Forbidden);
    }
    let mut row = find_context_migration(&state.db, context, id).await?;
    check_pre_processing_timeout(&state.db, &mut row).await?;
    let include_audit = is_admin(auth) || includes_audit_info(params);
    Ok(Json(migration_json(&row, include_audit)))
}

/// PUT /{contexts}/{id}/content_migrations/{id} — Canvas `update`.
async fn update_context_migration(
    state: &AppState,
    auth: &AuthUser,
    context: MigrationContext,
    id: i64,
    payload: &Value,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if !context_exists(&state.db, context).await? {
        return Err(ApiError::NotFound);
    }
    if !manages_context(&state.db, auth, context).await? {
        return Err(ApiError::Forbidden);
    }
    let mut row = find_context_migration(&state.db, context, id).await?;
    check_pre_processing_timeout(&state.db, &mut row).await?;
    apply_migration_update(state, auth, row, payload.clone()).await
}

/// GET /{contexts}/{id}/content_migrations/{id}/selective_data — Canvas
/// `content_list`.
async fn selective_data_context(
    state: &AppState,
    auth: &AuthUser,
    context: MigrationContext,
    id: i64,
    params: &HashMap<String, String>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if !context_exists(&state.db, context).await? {
        return Err(ApiError::NotFound);
    }
    if !manages_context(&state.db, auth, context).await? {
        return Err(ApiError::Forbidden);
    }
    let row = find_context_migration(&state.db, context, id).await?;
    let course_id = context_course(&state.db, context).await?;
    let base_url = format!(
        "/api/v1/{}/{}/content_migrations/{}/selective_data",
        match context {
            MigrationContext::Course(_) => "courses",
            MigrationContext::Account(_) => "accounts",
            MigrationContext::Group(_) => "groups",
            MigrationContext::User(_) => "users",
        },
        context.id(),
        id
    );
    selective_data_for(state, course_id, base_url, row, params).await
}

/// The shared body of the migration update, used by the course and the
/// account, group and user contexts.
async fn apply_migration_update(
    state: &AppState,
    auth: &AuthUser,
    row: ContentMigrationRow,
    payload: Value,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut merged = match parse_settings(&row.migration_settings) {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    if let Some(settings) = payload.get("settings").and_then(Value::as_object) {
        for (key, value) in settings {
            merged.insert(key.clone(), value.clone());
        }
    }
    if let Some((status, json)) = merge_date_shift(&payload, &mut merged) {
        return Ok((status, json));
    }

    // Canvas `update_migration` selective-import / copy-options bookkeeping.
    let select = payload
        .get("select")
        .filter(|value| value.is_object())
        .filter(|_| row.migration_type == "course_copy_importer");
    let copy = payload.get("copy").filter(|value| value.is_object());
    if truthy(payload.get("selective_import")) {
        merged.insert("import_immediately".to_string(), Value::Bool(false));
    } else if let Some(select) = select {
        merged.insert("copy_options".to_string(), select.clone());
    } else if let Some(copy) = copy {
        merged.insert("copy_options".to_string(), copy.clone());
    } else {
        merged.insert("import_immediately".to_string(), Value::Bool(true));
    }

    let pre_attachment = payload.get("pre_attachment").and_then(Value::as_object);
    let attachment_name = pre_attachment
        .and_then(|params| params.get("name"))
        .and_then(json_string);
    let attachment_size = pre_attachment
        .and_then(|params| params.get("size"))
        .and_then(json_i64);
    let workflow_state = pre_attachment.map(|_| "pre_processing");

    let migration_settings =
        serde_json::to_string(&Value::Object(merged)).unwrap_or_else(|_| "{}".to_string());

    sqlx::query(
        "UPDATE content_migrations SET \
            migration_settings = $1, \
            attachment_name = COALESCE($2, attachment_name), \
            attachment_size = COALESCE($3, attachment_size), \
            workflow_state = COALESCE($4, workflow_state), \
            started_at = CASE WHEN $4::text IS NULL THEN started_at ELSE now() END, \
            updated_at = now() \
         WHERE id = $5",
    )
    .bind(migration_settings)
    .bind(attachment_name.as_deref())
    .bind(attachment_size)
    .bind(workflow_state)
    .bind(row.id)
    .execute(&state.db)
    .await?;

    let row = find_migration(&state.db, row.id).await?;
    Ok((StatusCode::OK, Json(migration_json(&row, is_admin(auth)))))
}

/// GET /accounts/{id}/content_migrations — Canvas `index` for a account context.
async fn list_account_migrations(
    State(state): State<AppState>,
    Path(context_id): Path<i64>,
    Query(params): Query<HashMap<String, String>>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    list_context_migrations(
        &state,
        &auth,
        MigrationContext::Account(context_id),
        &params,
    )
    .await
}

/// POST /accounts/{id}/content_migrations — Canvas `create` for a account context.
async fn create_account_migration(
    State(state): State<AppState>,
    Path(context_id): Path<i64>,
    auth: AuthUser,
    body: Option<Json<Value>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let context = MigrationContext::Account(context_id);
    if !context_exists(&state.db, context).await? {
        return Err(ApiError::NotFound);
    }
    if !manages_context(&state.db, &auth, context).await? {
        return Err(ApiError::Forbidden);
    }
    let payload = body.map(|Json(value)| value).unwrap_or(Value::Null);
    let id = match create_migration_for_context(&state, &auth, context, &payload).await? {
        Ok(id) => id,
        Err(response) => return Ok(response),
    };
    let row = find_context_migration(&state.db, context, id).await?;
    Ok((StatusCode::OK, Json(migration_json(&row, is_admin(&auth)))))
}

/// GET /accounts/{id}/content_migrations/migrators — Canvas `available_migrators`.
async fn list_account_migrators(
    State(state): State<AppState>,
    Path(context_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    list_context_migrators(&state, &auth, MigrationContext::Account(context_id)).await
}

/// GET /accounts/{id}/content_migrations/{id} — Canvas `show` for a account context.
async fn show_account_migration(
    State(state): State<AppState>,
    Path((context_id, id)): Path<(i64, i64)>,
    Query(params): Query<HashMap<String, String>>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    show_context_migration(
        &state,
        &auth,
        MigrationContext::Account(context_id),
        id,
        &params,
    )
    .await
}

/// PUT /accounts/{id}/content_migrations/{id} — Canvas `update` for a account context.
async fn update_account_migration(
    State(state): State<AppState>,
    Path((context_id, id)): Path<(i64, i64)>,
    auth: AuthUser,
    body: Option<Json<Value>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let payload = body.map(|Json(value)| value).unwrap_or(Value::Null);
    update_context_migration(
        &state,
        &auth,
        MigrationContext::Account(context_id),
        id,
        &payload,
    )
    .await
}

/// GET /accounts/{id}/content_migrations/{id}/selective_data — Canvas `content_list`.
async fn selective_account_data(
    State(state): State<AppState>,
    Path((context_id, id)): Path<(i64, i64)>,
    Query(params): Query<HashMap<String, String>>,
    auth: AuthUser,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    selective_data_context(
        &state,
        &auth,
        MigrationContext::Account(context_id),
        id,
        &params,
    )
    .await
}

/// GET /groups/{id}/content_migrations — Canvas `index` for a group context.
async fn list_group_migrations(
    State(state): State<AppState>,
    Path(context_id): Path<i64>,
    Query(params): Query<HashMap<String, String>>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    list_context_migrations(&state, &auth, MigrationContext::Group(context_id), &params).await
}

/// POST /groups/{id}/content_migrations — Canvas `create` for a group context.
async fn create_group_migration(
    State(state): State<AppState>,
    Path(context_id): Path<i64>,
    auth: AuthUser,
    body: Option<Json<Value>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let context = MigrationContext::Group(context_id);
    if !context_exists(&state.db, context).await? {
        return Err(ApiError::NotFound);
    }
    if !manages_context(&state.db, &auth, context).await? {
        return Err(ApiError::Forbidden);
    }
    let payload = body.map(|Json(value)| value).unwrap_or(Value::Null);
    let id = match create_migration_for_context(&state, &auth, context, &payload).await? {
        Ok(id) => id,
        Err(response) => return Ok(response),
    };
    let row = find_context_migration(&state.db, context, id).await?;
    Ok((StatusCode::OK, Json(migration_json(&row, is_admin(&auth)))))
}

/// GET /groups/{id}/content_migrations/migrators — Canvas `available_migrators`.
async fn list_group_migrators(
    State(state): State<AppState>,
    Path(context_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    list_context_migrators(&state, &auth, MigrationContext::Group(context_id)).await
}

/// GET /groups/{id}/content_migrations/{id} — Canvas `show` for a group context.
async fn show_group_migration(
    State(state): State<AppState>,
    Path((context_id, id)): Path<(i64, i64)>,
    Query(params): Query<HashMap<String, String>>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    show_context_migration(
        &state,
        &auth,
        MigrationContext::Group(context_id),
        id,
        &params,
    )
    .await
}

/// PUT /groups/{id}/content_migrations/{id} — Canvas `update` for a group context.
async fn update_group_migration(
    State(state): State<AppState>,
    Path((context_id, id)): Path<(i64, i64)>,
    auth: AuthUser,
    body: Option<Json<Value>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let payload = body.map(|Json(value)| value).unwrap_or(Value::Null);
    update_context_migration(
        &state,
        &auth,
        MigrationContext::Group(context_id),
        id,
        &payload,
    )
    .await
}

/// GET /groups/{id}/content_migrations/{id}/selective_data — Canvas `content_list`.
async fn selective_group_data(
    State(state): State<AppState>,
    Path((context_id, id)): Path<(i64, i64)>,
    Query(params): Query<HashMap<String, String>>,
    auth: AuthUser,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    selective_data_context(
        &state,
        &auth,
        MigrationContext::Group(context_id),
        id,
        &params,
    )
    .await
}

/// GET /users/{id}/content_migrations — Canvas `index` for a user context.
async fn list_user_migrations(
    State(state): State<AppState>,
    Path(context_id): Path<i64>,
    Query(params): Query<HashMap<String, String>>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    list_context_migrations(&state, &auth, MigrationContext::User(context_id), &params).await
}

/// POST /users/{id}/content_migrations — Canvas `create` for a user context.
async fn create_user_migration(
    State(state): State<AppState>,
    Path(context_id): Path<i64>,
    auth: AuthUser,
    body: Option<Json<Value>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let context = MigrationContext::User(context_id);
    if !context_exists(&state.db, context).await? {
        return Err(ApiError::NotFound);
    }
    if !manages_context(&state.db, &auth, context).await? {
        return Err(ApiError::Forbidden);
    }
    let payload = body.map(|Json(value)| value).unwrap_or(Value::Null);
    let id = match create_migration_for_context(&state, &auth, context, &payload).await? {
        Ok(id) => id,
        Err(response) => return Ok(response),
    };
    let row = find_context_migration(&state.db, context, id).await?;
    Ok((StatusCode::OK, Json(migration_json(&row, is_admin(&auth)))))
}

/// GET /users/{id}/content_migrations/migrators — Canvas `available_migrators`.
async fn list_user_migrators(
    State(state): State<AppState>,
    Path(context_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    list_context_migrators(&state, &auth, MigrationContext::User(context_id)).await
}

/// GET /users/{id}/content_migrations/{id} — Canvas `show` for a user context.
async fn show_user_migration(
    State(state): State<AppState>,
    Path((context_id, id)): Path<(i64, i64)>,
    Query(params): Query<HashMap<String, String>>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    show_context_migration(
        &state,
        &auth,
        MigrationContext::User(context_id),
        id,
        &params,
    )
    .await
}

/// PUT /users/{id}/content_migrations/{id} — Canvas `update` for a user context.
async fn update_user_migration(
    State(state): State<AppState>,
    Path((context_id, id)): Path<(i64, i64)>,
    auth: AuthUser,
    body: Option<Json<Value>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let payload = body.map(|Json(value)| value).unwrap_or(Value::Null);
    update_context_migration(
        &state,
        &auth,
        MigrationContext::User(context_id),
        id,
        &payload,
    )
    .await
}

/// GET /users/{id}/content_migrations/{id}/selective_data — Canvas `content_list`.
async fn selective_user_data(
    State(state): State<AppState>,
    Path((context_id, id)): Path<(i64, i64)>,
    Query(params): Query<HashMap<String, String>>,
    auth: AuthUser,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    selective_data_context(
        &state,
        &auth,
        MigrationContext::User(context_id),
        id,
        &params,
    )
    .await
}

/// GET /courses/{courseId}/content_migrations/{id}/asset_id_mapping — Canvas
/// `asset_id_mapping`.
///
/// The mapping is only available once the migration has been imported and it
/// copied another course, so the two guards answer 400 before that.  The
/// port stores no asset id mapping, so the successful answer carries the
/// empty mapping Canvas would return for a copy without any mapped item.
async fn asset_id_mapping(
    State(state): State<AppState>,
    Path((course_id, id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    ensure_course(&state.db, course_id).await?;
    if !manages_course(&state.db, &auth, course_id).await? {
        return Err(ApiError::Forbidden);
    }
    let row = find_course_migration(&state.db, course_id, id).await?;
    if row.workflow_state != "imported" {
        return Ok(json_error(
            StatusCode::BAD_REQUEST,
            "Migration is incomplete",
        ));
    }
    if row.source_course_id.is_none() {
        return Ok(json_error(
            StatusCode::BAD_REQUEST,
            "Migration is not course copy or blueprint",
        ));
    }
    Ok(Json(Value::Object(Map::new())).into_response())
}

/// Canvas renders the guard errors as a JSON body with a `message` key.
fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "message": message }))).into_response()
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Build the content_migrations router.
pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/courses/{courseId}/content_migrations",
            get(list_migrations).post(create_migration),
        )
        .route(
            "/courses/{courseId}/content_migrations/migrators",
            get(list_course_migrators),
        )
        .route(
            "/courses/{courseId}/content_migrations/{id}",
            get(show_course_migration).put(update_course_migration),
        )
        .route(
            "/courses/{courseId}/content_migrations/{id}/selective_data",
            get(selective_data),
        )
        .route("/content_migrations/migrators", get(list_migrators))
        .route("/content_migrations/{id}", get(show_migration))
        .route(
            "/courses/{courseId}/content_migrations/{id}/asset_id_mapping",
            get(asset_id_mapping),
        )
        .route(
            "/accounts/{contextId}/content_migrations",
            get(list_account_migrations).post(create_account_migration),
        )
        .route(
            "/accounts/{contextId}/content_migrations/migrators",
            get(list_account_migrators),
        )
        .route(
            "/accounts/{contextId}/content_migrations/{id}",
            get(show_account_migration).put(update_account_migration),
        )
        .route(
            "/accounts/{contextId}/content_migrations/{id}/selective_data",
            get(selective_account_data),
        )
        .route(
            "/groups/{contextId}/content_migrations",
            get(list_group_migrations).post(create_group_migration),
        )
        .route(
            "/groups/{contextId}/content_migrations/migrators",
            get(list_group_migrators),
        )
        .route(
            "/groups/{contextId}/content_migrations/{id}",
            get(show_group_migration).put(update_group_migration),
        )
        .route(
            "/groups/{contextId}/content_migrations/{id}/selective_data",
            get(selective_group_data),
        )
        .route(
            "/users/{contextId}/content_migrations",
            get(list_user_migrations).post(create_user_migration),
        )
        .route(
            "/users/{contextId}/content_migrations/migrators",
            get(list_user_migrators),
        )
        .route(
            "/users/{contextId}/content_migrations/{id}",
            get(show_user_migration).put(update_user_migration),
        )
        .route(
            "/users/{contextId}/content_migrations/{id}/selective_data",
            get(selective_user_data),
        )
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_state_maps_to_canvas_api_states() {
        assert_eq!(api_workflow_state("created", true), "pre_processing");
        assert_eq!(api_workflow_state("pre_process_error", true), "failed");
        assert_eq!(api_workflow_state("exported", false), "waiting_for_select");
        assert_eq!(api_workflow_state("exported", true), "running");
        assert_eq!(api_workflow_state("exporting", false), "running");
        assert_eq!(api_workflow_state("importing", false), "running");
        assert_eq!(api_workflow_state("imported", false), "completed");
        assert_eq!(api_workflow_state("pre_processing", true), "pre_processing");
        assert_eq!(api_workflow_state("failed", true), "failed");
    }

    #[test]
    fn course_migrators_match_canvas_order_and_flags() {
        let types: Vec<&str> = COURSE_MIGRATORS
            .iter()
            .map(|migrator| migrator.migration_type)
            .collect();
        assert_eq!(
            types,
            vec![
                "canvas_cartridge_importer",
                "common_cartridge_importer",
                "course_copy_importer",
                "moodle_converter",
                "qti_converter",
                "zip_file_importer",
            ]
        );

        let copy = migrator("course_copy_importer").expect("course copy migrator");
        assert!(!copy.requires_file_upload);
        assert_eq!(copy.required_settings, &["source_course_id"][..]);

        let zip = migrator("zip_file_importer").expect("zip migrator");
        assert!(zip.requires_file_upload);
        assert_eq!(zip.required_settings, &["source_folder_id"][..]);

        assert!(migrator("jerk").is_none());

        let json = migrators_json();
        let first = &json.as_array().expect("migrators array")[0];
        assert_eq!(first["type"], "canvas_cartridge_importer");
        assert_eq!(first["name"], "Canvas Course Export Package");
        assert_eq!(first["requires_file_upload"], true);
        assert_eq!(first["required_settings"].as_array().map(Vec::len), Some(0));
    }
}
