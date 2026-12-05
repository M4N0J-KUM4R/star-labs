//! Canvas' upload handshake.
//!
//! Canvas does **not** take the bytes of an upload in the API request. The
//! upload is three steps:
//!
//! 1. **Preflight** — the client asks the API where to put the bytes:
//!    `POST /api/v1/courses/:course_id/files` (or the user/group/folder
//!    equivalent). Canvas checks the caller's permission, then the quota,
//!    then creates the attachment as a *pending* one — `file_state` "deleted",
//!    `workflow_state` "unattached" — and answers the signed upload parameters
//!    (`app/controllers/courses_controller.rb:1092-1101` →
//!    `Api::V1::Attachment#api_attachment_preflight`,
//!    `lib/api/v1/attachment.rb:301-470`).
//! 2. **Upload** — the client sends the bytes to the upload URL together with
//!    the signed policy: `POST /files_api` (`config/routes.rb:3085` →
//!    `files#api_create`, `app/controllers/files_controller.rb:1051-1079`).
//! 3. **Finalise** — the client tells the API the bytes are there:
//!    `POST /api/v1/files/:id/create_success`
//!    (`app/controllers/files_controller.rb:1228-1246`), which answers the
//!    attachment JSON and resolves duplicates.
//!
//! The port speaks the same handshake, so a client that uploads to Canvas
//! uploads to the port unchanged. The single-shot form post — metadata and
//! bytes in one request — is **not** what Canvas does, and the port does not
//! accept it either.

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use serde::Serialize;
use serde_json::{json, Map, Value};

use star_common::{ApiError, AppState};
use star_storage::{global_store, UploadPolicy};

use crate::upload::UploadRequest;
use crate::{
    api_show_file_json, caller_can_view_hidden_files, fetch_not_deleted_attachment,
    request_base_url, AttachmentRow, ATTACHMENT_SELECT,
};

/// The name of the form field the bytes travel in.
///
/// Canvas' local backend answers `attachment[uploaded_data]`
/// (`app/models/attachments/local_storage.rb:43`); the S3 backend answers
/// `file` (`app/models/attachments/s3_storage.rb:61`).
pub const FILE_PARAM: &str = "attachment[uploaded_data]";

/// The answer of Canvas' upload preflight.
///
/// The three keys are the ones Canvas keeps
/// (`lib/api/v1/attachment.rb:462` — `json.slice(:upload_url, :upload_params,
/// :file_param)`).
#[derive(Debug, Clone, Serialize)]
pub struct PreflightResponse {
    /// Where the client sends the bytes.
    pub upload_url: String,
    /// The form fields the client sends with the bytes.
    pub upload_params: Map<String, Value>,
    /// The name of the form field the bytes travel in.
    pub file_param: String,
}

/// The parameters of an upload, read the way Canvas reads them.
///
/// Canvas reads the **top-level** parameters of the request, not a nested
/// `attachment` hash: `infer_upload_filename` is `params[:name] ||
/// params[:filename] || infer_filename_from_url(params[:url])`
/// (`lib/api/v1/attachment.rb:244-248`).
#[derive(Debug, Clone, Default)]
pub struct UploadParams {
    /// The caller of the request — the uploader of the file.
    pub uploader_id: i64,
    /// `params[:name]` — the name of the file.
    pub name: Option<String>,
    /// `params[:filename]` — the name of the file.
    pub filename: Option<String>,
    /// `params[:content_type]` — the media type of the file.
    pub content_type: Option<String>,
    /// `params[:size]` — the size of the file.
    pub size: Option<i64>,
    /// `params[:parent_folder_id]` — the folder the file belongs in.
    pub parent_folder_id: Option<i64>,
    /// `params[:parent_folder_path]` — the legacy folder path.
    pub parent_folder_path: Option<String>,
    /// `params[:on_duplicate]` — what to do with a file of the same name.
    pub on_duplicate: Option<String>,
}

impl UploadParams {
    /// The parameters of an upload, read out of the request.
    ///
    /// Canvas reads them out of the **top-level** parameters of the request,
    /// not out of a nested `attachment` hash
    /// (`infer_upload_filename`, `lib/api/v1/attachment.rb:244-248`).
    pub fn from_request(upload: &UploadRequest, uploader_id: i64) -> Self {
        let metadata = upload.metadata.clone().unwrap_or_default();
        let mut params = Self {
            uploader_id,
            name: metadata.name.clone(),
            filename: if metadata.filename.trim().is_empty() {
                None
            } else {
                Some(metadata.filename.clone())
            },
            content_type: metadata.content_type.clone(),
            size: metadata.size,
            parent_folder_id: metadata.folder_id,
            parent_folder_path: None,
            on_duplicate: metadata.on_duplicate.clone(),
        };
        // A multipart request carries the parameters as ordinary form fields.
        for (key, value) in &upload.fields {
            let key = key.trim();
            match key {
                "name" => params.name = Some(value.clone()),
                "filename" => params.filename = Some(value.clone()),
                "content_type" => params.content_type = Some(value.clone()),
                "size" => params.size = value.trim().parse::<i64>().ok(),
                "parent_folder_id" | "folder_id" => {
                    params.parent_folder_id = value.trim().parse::<i64>().ok()
                }
                "parent_folder_path" => params.parent_folder_path = Some(value.clone()),
                "on_duplicate" => params.on_duplicate = Some(value.clone()),
                _ => {}
            }
        }
        params
    }

    /// The name of the file — `params[:name] || params[:filename]`.
    pub fn file_name(&self) -> Option<&str> {
        self.name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .or_else(|| {
                self.filename
                    .as_deref()
                    .filter(|name| !name.trim().is_empty())
            })
    }

    /// The media type of the file.
    ///
    /// Canvas infers it from the file name when the request carries none
    /// (`infer_upload_content_type`, `lib/api/v1/attachment.rb:250-256`), and
    /// falls back to `unknown/unknown`.
    pub fn resolved_content_type(&self) -> String {
        if let Some(content_type) = self
            .content_type
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != "unknown/unknown")
        {
            return content_type.to_string();
        }
        self.file_name()
            .and_then(mimetype_for)
            .unwrap_or_else(|| "unknown/unknown".to_string())
    }

    /// What to do with a file of the same name — `params[:on_duplicate]`, or
    /// `overwrite` when the request carries none
    /// (`infer_on_duplicate`, `lib/api/v1/attachment.rb:293-295`).
    pub fn on_duplicate(&self) -> String {
        self.on_duplicate
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("overwrite")
            .to_string()
    }

    /// Whether the request carries a valid `on_duplicate` value.
    ///
    /// Canvas refuses anything but `rename`, `overwrite` and `error`
    /// (`validate_on_duplicate`, `lib/api/v1/attachment.rb:283-291`).
    pub fn valid_on_duplicate(&self) -> bool {
        match self.on_duplicate.as_deref().map(str::trim) {
            None | Some("") => true,
            Some(value) => matches!(value, "rename" | "overwrite" | "error"),
        }
    }
}

/// The media type of a file name, the way `Attachment.mimetype` answers it.
///
/// Canvas looks the extension up in the `mime_types` table
/// (`lib/api/v1/attachment.rb:222-232`); the port knows the types the file
/// families in the corpus use.
pub fn mimetype_for(filename: &str) -> Option<String> {
    let extension = filename.rsplit('.').next()?.trim().to_ascii_lowercase();
    let mime = match extension.as_str() {
        "txt" | "text" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "xml" => "application/xml",
        "json" => "application/json",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        _ => return None,
    };
    Some(mime.to_string())
}

/// The context a file is uploaded into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadContext {
    /// A course.
    Course(i64),
    /// A user.
    User(i64),
    /// A group (and the course its files belong to).
    Group(i64),
}

/// The answer of the upload preflight.
///
/// The preflight is the first step of Canvas' upload handshake: it checks
/// the permission, then the quota, then creates the attachment as a *pending*
/// one and answers the signed upload parameters
/// (`lib/api/v1/attachment.rb:301-470`).
///
/// Canvas' order matters and the port keeps it: a request that is over the
/// quota is refused **before** anything is written, so a refused upload
/// leaves no trace.
pub struct Preflight {
    /// The answer for the client.
    pub response: PreflightResponse,
    /// The id of the pending attachment.
    pub attachment_id: i64,
}

/// Run the upload preflight for `context`.
///
/// `check_quota` mirrors Canvas' `check_quota:` option: the course, user and
/// group uploads check the quota, the assignment and comment uploads do not
/// (`lib/api/v1/attachment.rb:327-341`).
pub async fn preflight(
    state: &AppState,
    context: UploadContext,
    params: &UploadParams,
    folder: Option<(String, Option<i64>)>,
    check_quota: bool,
    headers: &HeaderMap,
) -> Result<Preflight, ApiError> {
    // `validate_on_duplicate` comes first: an invalid option is refused
    // before anything else happens (`lib/api/v1/attachment.rb:323`).
    if !params.valid_on_duplicate() {
        return Err(ApiError::canvas_message(
            StatusCode::BAD_REQUEST,
            "invalid on_duplicate option",
        ));
    }

    // A folder path and a folder id cannot both be given
    // (`lib/api/v1/attachment.rb:313-320`).
    if params.parent_folder_path.is_some() && params.parent_folder_id.is_some() {
        return Err(ApiError::canvas_message(
            StatusCode::BAD_REQUEST,
            "Can't set folder path and folder id",
        ));
    }

    // The quota is checked before the attachment is created, so a refused
    // upload leaves no row behind (`lib/api/v1/attachment.rb:327-341`).
    if check_quota {
        let size = params.size.unwrap_or(0).max(0);
        let quota = context_quota(state, context).await?;
        let used = context_quota_used(state, context).await?;
        if quota < used + size {
            return Err(ApiError::canvas_message(
                StatusCode::BAD_REQUEST,
                "file size exceeds quota",
            ));
        }
    }

    let filename = params.file_name().map(str::to_string).ok_or_else(|| {
        // Canvas creates the attachment without a name and the database
        // refuses it, so the request ends in the generic 500
        // (`app/controllers/application_controller.rb:2325`).
        ApiError::canvas_internal_error()
    })?;
    let content_type = params.resolved_content_type();
    let display_name = filename.clone();

    let (folder_name, folder_id) = match folder {
        Some(found) => found,
        None => (default_folder_name(context), None),
    };

    // The port's `files` table is course-scoped (`files.course_id` is NOT NULL
    // and references `courses`), so a file of a group belongs to the group's
    // course and a file of a user has no course to belong to.
    let (context_type, context_id, course_id) = match context {
        UploadContext::Course(id) => ("Course", id, id),
        UploadContext::Group(id) => {
            // `groups.course_id` is nullable — an account-level group carries a
            // NULL (`migration/crates/star-db/migrations/0018_groups.sql:20`,
            // `ON DELETE SET NULL`) — so the column is decoded as an option of
            // an option: the outer option is "the group exists", the inner one
            // "the group belongs to a course". A single `Option<i64>` would
            // decode the *column* as an `i64` and fail on the NULL.
            let course_id: Option<Option<i64>> =
                sqlx::query_scalar("SELECT course_id FROM groups WHERE id = $1")
                    .bind(id)
                    .fetch_optional(&state.db)
                    .await?;
            let Some(course_id) = course_id.flatten() else {
                return Err(ApiError::NotFound);
            };
            ("Group", id, course_id)
        }
        UploadContext::User(_) => {
            // The port models no user-scoped file; Canvas' user context has
            // no course either.
            return Err(ApiError::NotFound);
        }
    };

    // Canvas creates the attachment as a pending one: `file_state` "deleted",
    // `workflow_state` "unattached" (`create_new_attachment`,
    // `lib/api/v1/attachment.rb:472-490`).
    let row: (i64,) = sqlx::query_as(
        r#"
        INSERT INTO files (course_id, uploader_id, filename, display_name, content_type,
                           size, folder, folder_id, md5, file_state, workflow_state,
                           context_type, context_id, modified_at)
        VALUES ($1, $2, $3, $4, $5, 0, $6, $7, NULL, 'deleted', 'unattached', $8, $9, now())
        RETURNING id
        "#,
    )
    .bind(course_id)
    .bind(params.uploader_id)
    .bind(&filename)
    .bind(&display_name)
    .bind(&content_type)
    .bind(&folder_name)
    .bind(folder_id)
    .bind(context_type)
    .bind(context_id)
    .fetch_one(&state.db)
    .await?;

    let attachment_id = row.0;
    let store = global_store().map_err(|_| ApiError::canvas_internal_error())?;
    let key = store.attachment_key(attachment_id, &filename);
    let object_path = store.object_path(&key);

    let expiration = (Utc::now()
        + chrono::Duration::seconds(star_storage::policy::POLICY_TTL_SECS))
    .format("%Y-%m-%dT%H:%M:%SZ")
    .to_string();
    let policy = UploadPolicy::for_upload(
        &object_path,
        attachment_id,
        &expiration,
        Some(&content_type),
    );
    let encoded = policy.encode();
    let signature = star_storage::sign_policy(&encoded, &state.jwt_secret);

    let mut upload_params = Map::new();
    upload_params.insert("Filename".to_string(), json!(filename));
    upload_params.insert("key".to_string(), json!(object_path));
    upload_params.insert("acl".to_string(), json!("private"));
    upload_params.insert("Policy".to_string(), json!(encoded));
    upload_params.insert("Signature".to_string(), json!(signature));
    upload_params.insert("content-type".to_string(), json!(content_type));

    // Canvas drops `overwrite` from the upload URL because it is the default
    // (`lib/api/v1/attachment.rb:439-441`).
    let on_duplicate = params.on_duplicate();
    let mut upload_url = format!("{}/files_api", request_base_url(headers));
    if on_duplicate != "overwrite" {
        upload_url.push_str(&format!("?on_duplicate={on_duplicate}"));
    }

    Ok(Preflight {
        response: PreflightResponse {
            upload_url,
            upload_params,
            file_param: FILE_PARAM.to_string(),
        },
        attachment_id,
    })
}

/// The folder a file lands in when the request names none.
fn default_folder_name(context: UploadContext) -> String {
    match context {
        UploadContext::Course(_) => "course files".to_string(),
        UploadContext::User(_) => "my files".to_string(),
        UploadContext::Group(_) => "group files".to_string(),
    }
}

/// The quota of a context — `Attachment.get_quota`
/// (`app/models/attachment.rb:776-798`).
async fn context_quota(state: &AppState, context: UploadContext) -> Result<i64, ApiError> {
    // The quota of the context is its `storage_quota`; a context without one
    // has the default (`Attachment.get_quota`,
    // `app/models/attachment.rb:776-798`). The column is nullable, so it is
    // read as an option of an option.
    let storage_quota: Option<Option<i64>> = match context {
        UploadContext::Course(course_id) => {
            sqlx::query_scalar("SELECT storage_quota FROM courses WHERE id = $1")
                .bind(course_id)
                .fetch_optional(&state.db)
                .await?
        }
        // The port's `users` table carries no `storage_quota` column, so the
        // quota of a user context is the default (Canvas reads it off the
        // account — `User#quota`, app/models/user.rb:3257-3265).
        UploadContext::User(_user_id) => None,
        UploadContext::Group(group_id) => {
            sqlx::query_scalar("SELECT storage_quota::bigint FROM groups WHERE id = $1")
                .bind(group_id)
                .fetch_optional(&state.db)
                .await?
        }
    };
    Ok(crate::effective_quota(storage_quota.flatten()))
}

/// The used part of a context's quota.
///
/// Canvas sums `max(size, MINIMUM_SIZE_FOR_QUOTA)` over the context's active
/// root attachments (`app/models/attachment.rb:791-793`). The *sum* is
/// coalesced, not the column: a NULL size contributes nothing, while a size
/// below the floor contributes the floor.
async fn context_quota_used(state: &AppState, context: UploadContext) -> Result<i64, ApiError> {
    let (context_type, context_id) = match context {
        UploadContext::Course(id) => ("Course", id),
        UploadContext::User(id) => ("User", id),
        UploadContext::Group(id) => ("Group", id),
    };
    // Canvas counts the attachments of the **context** — a file that belongs
    // to a folder of the course is not one of the course's attachments
    // (`context.attachments.active.where(root_attachment_id: nil)`,
    // `app/models/attachment.rb:786`).
    let sizes: Vec<Option<i64>> = sqlx::query_scalar(
        "SELECT size FROM files \
         WHERE ((context_type = $1 AND context_id = $2) \
                OR (context_type IS NULL AND course_id = $3)) \
         AND file_state = 'available' AND root_attachment_id IS NULL",
    )
    .bind(context_type)
    .bind(context_id)
    .bind(context_id)
    .fetch_all(&state.db)
    .await?;
    Ok(sizes
        .iter()
        .map(|size| match size {
            Some(size) => (*size).max(crate::MINIMUM_SIZE_FOR_QUOTA),
            None => 0,
        })
        .sum())
}

/// The name an uploaded file gets.
///
/// Canvas renames the file when the bytes land: the name of an uploaded file
/// carries a timestamp and a random number, so that the bytes of an overwrite
/// never land on the bytes of the file they replace
/// (`gems/attachment_fu/lib/attachment_fu.rb:363-367`:
///
/// ```ruby
/// self.filename = orig_filename.sub(/\A\d+_\d+__/, "")
/// self.filename = "#{Time.now.to_i}_#{rand(999)}__#{filename}" if filename
/// ```).
pub fn uploaded_filename(filename: &str) -> String {
    let stripped = strip_upload_prefix(filename);
    let now = Utc::now();
    let suffix = now.timestamp_subsec_nanos() % 1000;
    format!("{}_{}__{}", now.timestamp(), suffix, stripped)
}

/// The `123_456__` prefix Canvas puts on the name of an uploaded file.
fn strip_upload_prefix(filename: &str) -> &str {
    let bytes = filename.as_bytes();
    let mut digits = 0;
    while digits < bytes.len() && bytes[digits].is_ascii_digit() {
        digits += 1;
    }
    if digits == 0 {
        return filename;
    }
    let mut second = digits;
    while second < bytes.len() && bytes[second].is_ascii_digit() {
        second += 1;
    }
    if second == digits || second + 2 > bytes.len() {
        return filename;
    }
    if &filename[second..second + 2] == "__" {
        &filename[second + 2..]
    } else {
        filename
    }
}

/// POST /files_api — the upload step of the handshake.
///
/// Canvas decodes the signed policy, refuses it when it does not decode
/// (`head :bad_request`, `app/controllers/files_controller.rb:1052-1056`),
/// takes the bytes out of the request, stores them and answers the
/// attachment.
pub async fn upload_bytes(
    State(state): State<AppState>,
    headers: HeaderMap,
    upload: UploadRequest,
) -> Result<Response, ApiError> {
    let policy_encoded = upload.field("Policy").map(str::trim).unwrap_or_default();
    let signature = upload.field("Signature").map(str::trim).unwrap_or_default();
    if policy_encoded.is_empty() || signature.is_empty() {
        return Ok(bad_request(&headers));
    }

    let Some(policy) = UploadPolicy::decode(policy_encoded) else {
        return Ok(bad_request(&headers));
    };
    if !star_storage::verify_policy(policy_encoded, signature, &state.jwt_secret) {
        return Ok(bad_request(&headers));
    }
    if policy.is_expired(Utc::now()) {
        return Ok(bad_request(&headers));
    }

    let Some(attachment_id) = policy.attachment_id else {
        return Ok(bad_request(&headers));
    };

    let Some(bytes) = upload.data.as_deref() else {
        return Ok(bad_request(&headers));
    };

    let row: AttachmentRow = sqlx::query_as(&format!(
        "{ATTACHMENT_SELECT} WHERE f.id = $1 AND f.workflow_state <> 'deleted'"
    ))
    .bind(attachment_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound)?;

    let store = global_store().map_err(|_| ApiError::canvas_internal_error())?;

    // Canvas renames the file when the bytes land: the name of an uploaded
    // file carries a timestamp and a random number, so that the bytes of an
    // overwrite never land on the bytes of the file they replace
    // (`gems/attachment_fu/lib/attachment_fu.rb:363-367`:
    // `self.filename = "#{Time.now.to_i}_#{rand(999)}__#{filename}"`).
    let filename = uploaded_filename(&row.filename);
    let key = store.attachment_key(row.id, &filename);

    // The content type of the preflight wins when it is a type Canvas knows;
    // otherwise the type of the upload is used
    // (`gems/attachment_fu/lib/attachment_fu.rb:350`).
    let content_type =
        if row.content_type.trim().is_empty() || row.content_type == "unknown/unknown" {
            upload
                .file_content_type()
                .map(str::to_string)
                .unwrap_or_else(|| row.content_type.clone())
        } else {
            row.content_type.clone()
        };

    store
        .put(&key, bytes, Some(&content_type))
        .await
        .map_err(|_| ApiError::canvas_internal_error())?;

    // Canvas records the digest of the bytes it stored, so the file that
    // comes back is the file that went in
    // (`gems/attachment_fu/lib/attachment_fu.rb:385` — `self.md5 = read_bytes
    // ? digest.hexdigest : nil`).
    let md5 = star_storage::md5_hex(bytes);
    let size = bytes.len() as i64;
    // The attachment stays pending until the success step says the upload is
    // over (`file_state` "deleted" until then,
    // `app/controllers/files_controller.rb:1229-1240`).
    let encoding = if content_type.contains("text") {
        Some(crate::infer_encoding(bytes))
    } else {
        None
    };
    sqlx::query(
        "UPDATE files SET filename = $1, storage_key = $2, md5 = $3, size = $4, \
         content_type = $5, encoding = $6, root_attachment_id = NULL, \
         workflow_state = 'processed', updated_at = now() WHERE id = $7",
    )
    .bind(&filename)
    .bind(&key)
    .bind(&md5)
    .bind(size)
    .bind(&content_type)
    .bind(&encoding)
    .bind(row.id)
    .execute(&state.db)
    .await?;

    // Canvas redirects to the success URL when the client did not ask for
    // the answer itself (`app/controllers/files_controller.rb:1063-1070`).
    let location = format!(
        "/api/v1/files/{}/create_success?uuid={}",
        row.id,
        row.uuid.clone().unwrap_or_default()
    );
    Ok(crate::open_cors(
        (
            StatusCode::FOUND,
            [(axum::http::header::LOCATION, location)],
            axum::body::Body::empty(),
        )
            .into_response(),
        &headers,
    ))
}

/// Canvas' `head :bad_request` — a 400 with an **empty** body.
///
/// Canvas refuses the upload routes with `head :bad_request`
/// (`app/controllers/files_controller.rb:1052-1056`, `:1229-1230`), so the
/// body is empty and not a JSON error object. The route carries the CORS
/// headers (`before_action :open_cors`, `app/controllers/files_controller.rb:178-181`).
fn bad_request(headers: &HeaderMap) -> Response {
    crate::open_cors(StatusCode::BAD_REQUEST.into_response(), headers)
}

/// POST/GET /files/{id}/create_success — the final step of the handshake.
///
/// Canvas refuses the request unless the attachment is a **pending** one —
/// `file_state` "deleted" (`app/controllers/files_controller.rb:1229-1230`) —
/// and then resolves duplicates and answers the attachment JSON.
pub async fn create_success(
    state: AppState,
    file_id: i64,
    query: crate::CreateSuccessQuery,
    headers: HeaderMap,
    auth: crate::AuthUser,
) -> Result<Response, ApiError> {
    // Canvas finds the attachment by its id **and** its uuid
    // (`Attachment.where(id: params[:id], uuid: params[:uuid])`,
    // `app/controllers/files_controller.rb:1229`) — the uuid is the secret
    // the upload handshake hands out.
    let row: Option<AttachmentRow> = sqlx::query_as(&format!(
        "{ATTACHMENT_SELECT} WHERE f.id = $1 AND f.uuid = $2"
    ))
    .bind(file_id)
    .bind(query.uuid.clone())
    .fetch_optional(&state.db)
    .await?;

    // Canvas answers a bare 400 for an attachment that is not a pending
    // upload — the body is empty (`head :bad_request`).
    let Some(row) = row else {
        return Ok(bad_request(&headers));
    };
    if row.file_state.as_deref() != Some("deleted") {
        return Ok(bad_request(&headers));
    }

    let on_duplicate = query
        .on_duplicate
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("overwrite");
    if !matches!(on_duplicate, "overwrite" | "rename" | "error") {
        return Err(ApiError::canvas_message(
            StatusCode::BAD_REQUEST,
            "invalid on_duplicate option",
        ));
    }

    // Canvas checks the quota **again** once the bytes are there: an upload
    // that pushed the context over its quota is refused here
    // (`check_quota_after_attachment`, `lib/api/v1/attachment.rb:496-505`).
    let context = context_of(&row);
    let quota = context_quota(&state, context).await?;
    let used = context_quota_used(&state, context).await?;
    if quota < used + row.size {
        return Ok(crate::open_cors(
            Json(json!({ "message": "file size exceeds quota limits" })).into_response(),
            &headers,
        ));
    }

    // The bytes are in the store now: the attachment is complete.
    sqlx::query(
        "UPDATE files SET file_state = 'available', workflow_state = 'processed', \
         updated_at = now() WHERE id = $1",
    )
    .bind(file_id)
    .execute(&state.db)
    .await?;

    // Canvas resolves the duplicate here (`Attachment#handle_duplicates`,
    // `app/models/attachment.rb:835-905`).
    match on_duplicate {
        "rename" => rename_to_a_unique_name(&state, file_id).await?,
        _ => overwrite_the_duplicate(&state, file_id).await?,
    }

    let row = fetch_not_deleted_attachment(&state.db, file_id).await?;
    let can_manage = caller_can_view_hidden_files(&state.db, auth.id, &row).await?;
    Ok(crate::open_cors(
        Json(api_show_file_json(&row, &headers, can_manage)).into_response(),
        &headers,
    ))
}

/// The context a file belongs to.
fn context_of(row: &AttachmentRow) -> UploadContext {
    match row.context_type.as_deref() {
        Some("User") => UploadContext::User(row.context_id.unwrap_or(row.course_id)),
        Some("Group") => UploadContext::Group(row.context_id.unwrap_or(row.course_id)),
        _ => UploadContext::Course(row.course_id),
    }
}

/// Overwrite the file of the same name — Canvas' `overwrite`.
///
/// The replaced file is **not** dropped: it keeps its row, is marked deleted
/// and points at its replacement (`replacement_attachment_id`), so the history
/// of the file survives (`app/models/attachment.rb:879-902`).
async fn overwrite_the_duplicate(state: &AppState, file_id: i64) -> Result<(), ApiError> {
    let row: AttachmentRow = sqlx::query_as(&format!("{ATTACHMENT_SELECT} WHERE f.id = $1"))
        .bind(file_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(ApiError::NotFound)?;

    let replaced: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM files WHERE course_id = $1 \
         AND folder_id IS NOT DISTINCT FROM $2 \
         AND display_name = $3 AND id <> $4 \
         AND workflow_state <> 'deleted' AND file_state <> 'deleted'",
    )
    .bind(row.course_id)
    .bind(row.folder_id)
    .bind(&row.display_name)
    .bind(file_id)
    .fetch_all(&state.db)
    .await?;

    for replaced_id in replaced {
        // The replaced file points at its replacement, and it is marked
        // deleted — Canvas destroys it (`a.destroy`,
        // `app/models/attachment.rb:899`).
        sqlx::query(
            "UPDATE files SET replacement_attachment_id = $1, workflow_state = 'deleted', \
             file_state = 'deleted', updated_at = now() WHERE id = $2",
        )
        .bind(file_id)
        .bind(replaced_id)
        .execute(&state.db)
        .await?;

        // The files that pointed at the replaced file now point at the new
        // one, so the chain stays connected to the newest file. Canvas caps
        // this at the first fifty: "files that get overwritten thousands of
        // times cause serious database pain, so don't update beyond the
        // first 50 overwrites" (`app/models/attachment.rb:891-897`).
        let children: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM files WHERE course_id = $1 AND replacement_attachment_id = $2 \
             ORDER BY id LIMIT 50",
        )
        .bind(row.course_id)
        .bind(replaced_id)
        .fetch_all(&state.db)
        .await?;
        if !children.is_empty() {
            sqlx::query("UPDATE files SET replacement_attachment_id = $1 WHERE id = ANY($2)")
                .bind(file_id)
                .bind(children)
                .execute(&state.db)
                .await?;
        }
    }
    Ok(())
}

/// Give the file a name that is free in its folder — Canvas' `rename`.
///
/// Canvas walks the name with a counter until the name is free
/// (`Attachment.make_unique_filename`, `app/models/attachment.rb:850-872`).
async fn rename_to_a_unique_name(state: &AppState, file_id: i64) -> Result<(), ApiError> {
    let row: AttachmentRow = sqlx::query_as(&format!("{ATTACHMENT_SELECT} WHERE f.id = $1"))
        .bind(file_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(ApiError::NotFound)?;

    let taken: Vec<String> = sqlx::query_scalar(
        "SELECT display_name FROM files WHERE course_id = $1 \
         AND folder_id IS NOT DISTINCT FROM $2 \
         AND id <> $3 AND workflow_state <> 'deleted' AND file_state <> 'deleted'",
    )
    .bind(row.course_id)
    .bind(row.folder_id)
    .bind(file_id)
    .fetch_all(&state.db)
    .await?;

    // Canvas walks the name with a counter until the name is free
    // (`Attachment.make_unique_filename`, `app/models/attachment.rb:2315-2334`
    // — "notes.pdf" becomes "notes-1.pdf").
    let name = crate::make_unique_filename(&row.display_name, &taken);
    sqlx::query("UPDATE files SET display_name = $1, updated_at = now() WHERE id = $2")
        .bind(&name)
        .bind(file_id)
        .execute(&state.db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_name_comes_from_the_top_level_parameters() {
        let params = UploadParams {
            name: Some("a.txt".into()),
            filename: Some("b.txt".into()),
            ..Default::default()
        };
        assert_eq!(params.file_name(), Some("a.txt"));

        let params = UploadParams {
            filename: Some("b.txt".into()),
            ..Default::default()
        };
        assert_eq!(params.file_name(), Some("b.txt"));

        let params = UploadParams::default();
        assert_eq!(params.file_name(), None);
    }

    #[test]
    fn the_content_type_is_inferred_from_the_name() {
        let params = UploadParams {
            filename: Some("report.pdf".into()),
            ..Default::default()
        };
        assert_eq!(params.resolved_content_type(), "application/pdf");

        let params = UploadParams {
            filename: Some("report.pdf".into()),
            content_type: Some("application/x-custom".into()),
            ..Default::default()
        };
        assert_eq!(params.resolved_content_type(), "application/x-custom");

        let params = UploadParams {
            filename: Some("report.unknownext".into()),
            ..Default::default()
        };
        assert_eq!(params.resolved_content_type(), "unknown/unknown");
    }

    #[test]
    fn on_duplicate_is_validated() {
        assert!(UploadParams::default().valid_on_duplicate());
        assert!(UploadParams {
            on_duplicate: Some("overwrite".into()),
            ..Default::default()
        }
        .valid_on_duplicate());
        assert!(!UploadParams {
            on_duplicate: Some("nonsense".into()),
            ..Default::default()
        }
        .valid_on_duplicate());
        assert_eq!(UploadParams::default().on_duplicate(), "overwrite");
    }
}
