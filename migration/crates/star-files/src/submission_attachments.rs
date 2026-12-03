//! Submission uploads: the bytes a student uploads for a submission.
//!
//! Canvas stores a submission upload as an `Attachment` that owns the bytes
//! (`app/models/submission.rb:2312-2318` — `Submission#attachments` reads
//! `Attachment` records, not a metadata row) and uploads it through
//! `SubmissionsApiController#create_file`
//! (`app/controllers/submissions_api_controller.rb:694-720`), which files the
//! attachment in the student's submissions folder inside the course
//! (`app/controllers/submissions_api_controller.rb:715`).
//!
//! The port keeps the metadata of an upload in `submission_files` and the
//! bytes in the store behind `star-storage`; this module owns the write, the
//! read-back and the right to read them. The row records the key the bytes
//! live under, their MD5 digest and their state, the way Canvas' attachment
//! records the digest of its bytes (`app/models/attachment.rb:1097-1109`).

use axum::{
    body::Body,
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::Response,
};
use serde::Serialize;
use sqlx::PgPool;

use star_common::{ApiError, AppState};
use star_permissions::PermissionContext;

use crate::content::{bearer_token, disposition_filename};

/// The columns of a submission upload.
const SELECT: &str = "SELECT id, submission_id, user_id, filename, display_name, content_type, \
                       size, storage_key, md5, file_state FROM submission_files";

/// One submission upload: the metadata of the file a student uploaded.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct SubmissionAttachment {
    /// The row id.
    pub id: i64,
    /// The submission the upload belongs to.
    pub submission_id: i64,
    /// The student who uploaded it.
    pub user_id: i64,
    /// The stored name.
    pub filename: String,
    /// The name the user sees.
    pub display_name: String,
    /// The MIME type.
    pub content_type: String,
    /// The size of the bytes in bytes.
    pub size: i64,
    /// The key the bytes live under — `None` when no bytes were received.
    pub storage_key: Option<String>,
    /// The MD5 digest of the bytes.
    pub md5: Option<String>,
    /// "available" once the bytes are in the store.
    pub file_state: String,
}

/// Store the bytes of a submission upload and record where they live.
///
/// Canvas' upload preflight hands the bytes to the attachment
/// (`lib/api/v1/attachment.rb:301-490` — `api_attachment_preflight`, which
/// creates the attachment and stores the upload), and the attachment records
/// the digest of what it stored (`app/models/attachment.rb:1097-1109`). The
/// port does the same: the row is written first, the bytes go to the store
/// under the key the attachment id names, and the row is then updated with
/// the key and the digest. A row that points at bytes which are not there
/// would be a lie, so a failed write drops the row.
pub async fn store_submission_attachment(
    db: &PgPool,
    submission_id: i64,
    user_id: i64,
    filename: &str,
    display_name: &str,
    content_type: &str,
    bytes: &[u8],
) -> Result<SubmissionAttachment, ApiError> {
    let md5 = star_storage::md5_hex(bytes);

    let id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO submission_files
            (submission_id, user_id, filename, display_name, content_type, size, md5, file_state)
        VALUES ($1, $2, $3, $4, $5, $6, $7, 'available')
        RETURNING id
        "#,
    )
    .bind(submission_id)
    .bind(user_id)
    .bind(filename)
    .bind(display_name)
    .bind(content_type)
    .bind(bytes.len() as i64)
    .bind(&md5)
    .fetch_one(db)
    .await?;

    let store = star_storage::global_store().map_err(|_| ApiError::canvas_internal_error())?;
    let key = store.submission_attachment_key(id, filename);
    if store.put(&key, bytes, Some(content_type)).await.is_err() {
        // The row would point at bytes that are not there; drop it.
        let _ = sqlx::query("DELETE FROM submission_files WHERE id = $1")
            .bind(id)
            .execute(db)
            .await;
        return Err(ApiError::canvas_internal_error());
    }
    sqlx::query("UPDATE submission_files SET storage_key = $1 WHERE id = $2")
        .bind(&key)
        .bind(id)
        .execute(db)
        .await?;

    fetch_submission_attachment(db, id).await
}

/// Read one submission upload.
pub async fn fetch_submission_attachment(
    db: &PgPool,
    id: i64,
) -> Result<SubmissionAttachment, ApiError> {
    let sql = format!("{SELECT} WHERE id = $1");
    sqlx::query_as::<_, SubmissionAttachment>(&sql)
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or(ApiError::NotFound)
}

/// The uploads of one submission.
pub async fn list_submission_attachments(
    db: &PgPool,
    submission_id: i64,
) -> Result<Vec<SubmissionAttachment>, ApiError> {
    let sql = format!("{SELECT} WHERE submission_id = $1 ORDER BY id");
    Ok(sqlx::query_as::<_, SubmissionAttachment>(&sql)
        .bind(submission_id)
        .fetch_all(db)
        .await?)
}

/// The uploads of one student's submission of an assignment.
pub async fn list_student_submission_attachments(
    db: &PgPool,
    assignment_id: i64,
    user_id: i64,
) -> Result<Vec<SubmissionAttachment>, ApiError> {
    let sql = format!(
        "{SELECT} WHERE submission_id = \
         (SELECT id FROM submissions WHERE assignment_id = $1 AND user_id = $2) ORDER BY id"
    );
    Ok(sqlx::query_as::<_, SubmissionAttachment>(&sql)
        .bind(assignment_id)
        .bind(user_id)
        .fetch_all(db)
        .await?)
}

/// The uploads of every submission of an assignment.
pub async fn list_assignment_attachments(
    db: &PgPool,
    assignment_id: i64,
) -> Result<Vec<SubmissionAttachment>, ApiError> {
    let sql = format!(
        "{SELECT} WHERE submission_id IN \
         (SELECT id FROM submissions WHERE assignment_id = $1) ORDER BY id"
    );
    Ok(sqlx::query_as::<_, SubmissionAttachment>(&sql)
        .bind(assignment_id)
        .fetch_all(db)
        .await?)
}

/// The course an assignment belongs to.
async fn submission_course_id(db: &PgPool, submission_id: i64) -> Result<Option<i64>, ApiError> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT a.course_id FROM submissions s \
         JOIN assignments a ON a.id = s.assignment_id \
         WHERE s.id = $1",
    )
    .bind(submission_id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|course_id| course_id.0))
}

/// Whether the caller may read the bytes of a submission upload.
///
/// Canvas `Attachment#can_read_through_assignment?`
/// (`app/models/attachment.rb:1445-1450`): the uploader may read their own
/// upload (`user.id == user_id`), and so may anyone who can grade the
/// assignment (`assignment.grants_right?(user, session, :grade)`). The port
/// resolves the grading right on the course, the way
/// `SubmissionsApiController#index` does
/// (`app/controllers/submissions_api_controller.rb:256`).
pub async fn submission_attachment_read_allowed(
    db: &PgPool,
    caller_id: i64,
    caller_role: &str,
    attachment: &SubmissionAttachment,
) -> Result<bool, ApiError> {
    if attachment.user_id == caller_id {
        return Ok(true);
    }
    if caller_role == "admin" {
        return Ok(true);
    }
    let Some(course_id) = submission_course_id(db, attachment.submission_id).await? else {
        return Ok(false);
    };
    star_permissions::check::can(
        db,
        caller_id,
        &PermissionContext::Course { course_id },
        "manage_grades",
    )
    .await
}

/// GET /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/files/{fileId}/download
///
/// The bytes of a submission upload.
///
/// Canvas serves the bytes of an uploaded file through the files API
/// (`app/controllers/files_controller.rb:665-764`): the read right opens the
/// door and the download right serves the bytes. The read right of a
/// submission's upload is the rule above (`app/models/attachment.rb:1445-1450`),
/// so a caller who is neither the uploader nor a grader of the assignment is
/// refused with 403 — the same answer Canvas gives when
/// `access_allowed(attachment:, user:, access_type: :read)` denies the
/// request (`app/controllers/files_controller.rb:744-746`).
pub async fn download_submission_attachment(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id, file_id)): Path<(i64, i64, i64, i64)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let path = format!(
        "/api/v1/courses/{course_id}/assignments/{assignment_id}/submissions/{user_id}/files/{file_id}/download"
    );
    let Some(token) = bearer_token(&headers) else {
        return Err(ApiError::Unauthorized);
    };
    let Some(auth) = star_auth::resolve_bearer(&state.db, &state.jwt_secret, token, &path).await?
    else {
        return Err(ApiError::Unauthorized);
    };

    let attachment = fetch_submission_attachment(&state.db, file_id).await?;

    // The upload must be the one the path names: the assignment, the course
    // and the student all have to match, or the path is not this upload.
    let matches: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM submissions s
            JOIN assignments a ON a.id = s.assignment_id
            WHERE s.id = $1 AND s.user_id = $2 AND s.assignment_id = $3 AND a.course_id = $4
        )",
    )
    .bind(attachment.submission_id)
    .bind(user_id)
    .bind(assignment_id)
    .bind(course_id)
    .fetch_one(&state.db)
    .await?;
    if !matches {
        return Err(ApiError::NotFound);
    }

    if !submission_attachment_read_allowed(&state.db, auth.user_id, &auth.role, &attachment).await?
    {
        return Err(ApiError::Forbidden);
    }

    let Some(storage_key) = attachment.storage_key.clone() else {
        return Err(ApiError::canvas_message(
            StatusCode::NOT_FOUND,
            "File data could not be found",
        ));
    };

    let store = star_storage::global_store().map_err(|_| ApiError::canvas_internal_error())?;
    let bytes = match store.get(&storage_key).await {
        Ok(bytes) => bytes,
        Err(star_storage::StorageError::NotFound(_)) => {
            return Err(ApiError::canvas_message(
                StatusCode::NOT_FOUND,
                "File data could not be found",
            ))
        }
        Err(_) => return Err(ApiError::canvas_internal_error()),
    };

    // Canvas sends the file as an attachment with the readable name
    // (`app/helpers/attachment_helper.rb:228`,
    // `app/models/attachment.rb:1272-1284`).
    let disposition = format!(
        "attachment; {}",
        disposition_filename(&attachment.display_name)
    );

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, attachment.content_type.clone())
        .header(header::CONTENT_LENGTH, bytes.len().to_string())
        .header(header::CONTENT_DISPOSITION, disposition)
        // Canvas keeps these pages out of the search engines
        // (`app/controllers/files_controller.rb:667`).
        .header("x-robots-tag", "noindex, nofollow")
        .body(Body::from(bytes))
        .map_err(|_| ApiError::canvas_internal_error())
}
