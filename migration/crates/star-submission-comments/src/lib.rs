//! star-submission-comments: Canvas API v1 submission comments for star-lms.
//!
//! Endpoints (Canvas API v1 parity, canvas-src/config/routes.rb:1580-1586):
//! - PUT    /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/comments/{commentId}
//! - DELETE /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/comments/{commentId}
//! - POST   /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/comments/files
//! - POST   /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/annotation_notification
//!
//! Canvas declares no comments index or create route in the API route set:
//! the thread is read through `include[]=submission_comments` on the
//! submission and written through `PUT .../submissions/{userId}` (both
//! served by star-assignments).
//!
//! # The policy
//!
//! Canvas' own (`app/models/submission_comment.rb:213-230`):
//!
//! ```ruby
//! given { |user| author_id == user.id && draft? }
//! can :delete and can :update
//!
//! given { |user, session| author_id == user.id && can_grader_modify_comment?(user, session) }
//! can :update
//!
//! given { |user, session| can_grader_modify_comment?(user, session) }
//! can :delete
//! ```
//!
//! | action | allowed when |
//! |---|---|
//! | update | the author **and** the author may modify grader comments (`manage_grades` on the assignment's course), or the author of a **draft** comment |
//! | delete | the author of a **draft** comment, or anyone holding `manage_grades` on the assignment's course |
//!
//! So a grader may **not** edit feedback they did not write, a grader **may**
//! delete anyone's feedback, and a student's own published comment is
//! neither editable nor deletable by that student.
//!
//! # The comment JSON
//!
//! Canvas' `submission_comment_json`
//! (`lib/api/v1/submission_comment.rb:38-75`): `id`, `author_id`,
//! `author_name`, `created_at`, `edited_at`, `attempt`, `comment` and the
//! `author` object — and no `submission_id`, `workflow_state` or
//! `updated_at`. The delete answer is a different shape: Canvas renders it
//! with `anonymous_moderated_submission_comments_json`
//! (`lib/api/v1/submission_comment.rb:81-120`).
//!
//! # The file upload
//!
//! Canvas' `create_file`
//! (`app/controllers/submission_comments_api_controller.rb:92-102`) reads
//! `params[:filename]` out of whatever the client sent, so a multipart body
//! carrying a `filename` **field** is a valid upload and a body without one
//! is not: Canvas' preflight builds an attachment with no file name and
//! raises on it (`app/models/attachment.rb:474-480` — `assert_attachment`,
//! wired as a `before_validation` at `:140`, adds the error and throws
//! `:abort` when the attachment has no file name, so the save in
//! `lib/api/v1/attachment.rb:487` never reaches the upload policy) — and
//! the generic handler answers the 500 the port reproduces
//! (`app/controllers/application_controller.rb:2321`).
//!
//! Canvas stores the bytes in a second, presigned step; the port has no
//! presigned upload, so it keeps the bytes of the request it was given and
//! records their MD5 on the attachment, the way Canvas records it
//! (`gems/attachment_fu/lib/attachment_fu.rb:377,394`).

use axum::{
    body::Bytes,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use star_auth::AuthUser;
use star_common::{ApiError, AppState};
use star_files::upload::UploadRequest;
use star_permissions::{can as can_permission, PermissionContext};

// Server-rendered UI loaders + the shared comment write (star-ui, issue
// #108): pub fns extracted the same way star-conversations did, so the
// SpeedGrader comment feed reuses this crate's validation instead of
// forking it.
pub mod ui;

// ---------------------------------------------------------------------------
// Domain types
// ---------------------------------------------------------------------------

/// SubmissionComment response shape (Canvas API v1 compatible).
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct SubmissionComment {
    pub id: i64,
    pub submission_id: i64,
    pub author_id: i64,
    pub comment: String,
    pub workflow_state: String,
    /// Set when an existing comment's text is edited (Canvas `edited_at`).
    pub edited_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Request body for editing a comment (Canvas permits `comment` only).
#[derive(Debug, Deserialize)]
pub struct UpdateComment {
    pub comment: String,
}

/// Metadata-only comment attachment record.
/// Canvas shapes these as `attachments` inside submission comment JSON.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct CommentAttachment {
    pub id: i64,
    pub submission_id: i64,
    pub comment_id: Option<i64>,
    pub filename: String,
    pub display_name: String,
    pub content_type: String,
    pub size: i64,
    /// The MD5 of the stored bytes.
    ///
    /// Canvas records it on the attachment: the local file store digests
    /// the bytes it stores
    /// (`gems/attachment_fu/lib/attachment_fu.rb:377,394`). Measured on the
    /// pinned Canvas, a locally uploaded file lands on the attachment with
    /// the MD5 of its bytes (`attachments.md5 =
    /// 308cfaf2cbf3993e7f3df78f436ae2ca` for the 18 bytes of "this is a
    /// test doc"), so the port answers what Canvas answers here. (The S3
    /// path takes the etag instead -- `app/models/attachment.rb:651` -- and
    /// the InstFS path the sha512 the client sent --
    /// `app/controllers/files_controller.rb:1166`.)
    /// so a file uploaded through the port and the same file uploaded through
    /// Canvas carry the same digest.
    pub md5: Option<String>,
    /// The state of the bytes: `available` once they are stored.
    pub file_state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Canvas' `submission_comment_json` (`lib/api/v1/submission_comment.rb:38-75`).
///
/// The key set is Canvas': `id`, `author_id`, `author_name`, `created_at`,
/// `edited_at`, `attempt`, `comment` and the `author` object. The port used
/// to answer `submission_id`, `workflow_state` and `updated_at` as well and
/// to leave `attempt` and `author` out — a shape Canvas never returns.
#[derive(Debug, Clone, Serialize)]
pub struct CommentDetail {
    pub id: i64,
    /// `nil` when the caller may not read the author
    /// (`SubmissionComment#can_read_author?`).
    pub author_id: Option<i64>,
    pub author_name: String,
    pub created_at: String,
    pub edited_at: Option<String>,
    pub attempt: Option<i32>,
    pub comment: String,
    /// Canvas adds `attachments` only when the comment has any
    /// (`lib/api/v1/submission_comment.rb:57-61`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<CommentAttachment>>,
    /// Canvas' `user_display_json` of the author
    /// (`lib/api/v1/user.rb:222-246`), or `{}` when the caller may not read
    /// the author.
    pub author: AuthorDisplay,
}

/// Canvas' `anonymous_moderated_submission_comments_json`
/// (`lib/api/v1/submission_comment.rb:81-120`) — the shape the delete
/// answers with.
#[derive(Debug, Clone, Serialize)]
pub struct ModeratedComment {
    pub attempt: Option<i32>,
    pub author_id: Option<i64>,
    pub author_name: Option<String>,
    pub cached_attachments: serde_json::Value,
    pub comment: String,
    pub created_at: String,
    pub draft: bool,
    pub group_comment_id: Option<String>,
    pub id: i64,
    pub media_comment_id: Option<String>,
    pub media_comment_type: Option<String>,
    /// `SubmissionComment#publishable_for?`
    /// (`app/models/submission_comment.rb:527-531`): a draft of the
    /// caller's own.
    pub publishable: bool,
}

/// Row shape for the single-comment join (author name).
#[derive(Debug, Clone, sqlx::FromRow)]
struct CommentRow {
    id: i64,
    author_id: i64,
    /// `submission_comments.author_name` — Canvas denormalizes the author's
    /// name onto the comment row — falling back to the user's name.
    author_name: String,
    comment: String,
    workflow_state: String,
    draft: bool,
    attempt: Option<i32>,
    anonymous: bool,
    edited_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Canvas JSON helpers
// ---------------------------------------------------------------------------

/// Canvas renders a `timestamp without time zone` column as
/// `2026-12-03T18:53:14Z`: second precision, no fraction, `Z` suffix
/// (`ActiveRecord::Base#as_json`).
fn canvas_time(value: DateTime<Utc>) -> String {
    value.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Canvas' `user.id.to_s(36)` — the `anonymous_id` of a user
/// (`lib/api/v1/user.rb:235`).
fn to_base36(mut value: i64) -> String {
    if value == 0 {
        return "0".to_string();
    }
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    while value > 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// Canvas' `user_display_json` (`lib/api/v1/user.rb:222-246`).
///
/// The port has no avatar column, so the avatar is the default fallback
/// Canvas serves for a user without one, and the pronouns are the ones the
/// user table does not carry — `null`.
fn user_display_json(
    user_id: i64,
    display_name: &str,
    base_url: &str,
    course_id: Option<i64>,
) -> UserDisplay {
    let html_url = match course_id {
        Some(course_id) => format!("{base_url}/courses/{course_id}/users/{user_id}"),
        None => format!("{base_url}/users/{user_id}"),
    };
    UserDisplay {
        id: user_id,
        anonymous_id: to_base36(user_id),
        display_name: display_name.to_string(),
        avatar_image_url: format!("{base_url}/images/messages/avatar-50.png"),
        html_url,
        pronouns: None,
    }
}

/// Canvas' `user_display_json` (`lib/api/v1/user.rb:222-246`).
///
/// The field order is the contract: Canvas writes `id`, `anonymous_id`,
/// `display_name`, `avatar_image_url`, `html_url` and `pronouns` in that
/// order, and the recorded comment answer is compared as it was sent. A
/// `serde_json::Map` sorts its keys alphabetically, so this is a struct and
/// not a map — the map rendered `id` last.
#[derive(Debug, Clone, Serialize)]
pub struct UserDisplay {
    pub id: i64,
    pub anonymous_id: String,
    pub display_name: String,
    pub avatar_image_url: String,
    pub html_url: String,
    /// The port's user table carries no pronouns, so this is always `null`
    /// — the same value Canvas answers for a user without them.
    pub pronouns: Option<String>,
}

/// The `author` member of Canvas' `submission_comment_json`.
///
/// Either Canvas' `user_display_json` of the author, or `{}` when the caller
/// may not read the author (`lib/api/v1/submission_comment.rb:62-73`).
///
/// It is serialized by hand because the order of the keys is part of the
/// answer: a `serde_json::Map` sorts its keys, and the recorded comment
/// answer is compared as it was sent.
#[derive(Debug, Clone)]
pub enum AuthorDisplay {
    User(UserDisplay),
    Hidden,
}

impl Serialize for AuthorDisplay {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            AuthorDisplay::User(user) => user.serialize(serializer),
            AuthorDisplay::Hidden => {
                use serde::ser::SerializeMap;
                let mut map = serializer.serialize_map(Some(0))?;
                map.end()
            }
        }
    }
}

/// The request's `scheme://host` — the base Canvas builds absolute URLs from.
fn request_base_url(headers: &HeaderMap) -> String {
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .unwrap_or("http");
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost");
    format!("{scheme}://{host}")
}

// ---------------------------------------------------------------------------
// Permission helpers
// ---------------------------------------------------------------------------

fn is_admin(auth: &AuthUser) -> bool {
    auth.role == "admin"
}

/// Check if user is a teacher in a course or admin.
async fn check_teacher_or_admin(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }

    let row: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments WHERE user_id = $1 AND course_id = $2 AND role = 'teacher' LIMIT 1"#,
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;

    Ok(row.is_some())
}

/// Canvas' `SubmissionComment#can_grader_modify_comment?`
/// (`app/models/submission_comment.rb:268-272`): the caller must hold
/// `manage_grades` on the assignment's course.
async fn can_grader_modify_comment(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
) -> Result<bool, ApiError> {
    can_permission(
        pool,
        user_id,
        &PermissionContext::Course { course_id },
        "manage_grades",
    )
    .await
}

/// Canvas' `SubmissionComment#can_read_author?`
/// (`app/models/submission_comment.rb:334-343`).
///
/// The author may be read unless the comment is anonymous and the caller is
/// neither the author nor a grader. The port's comment rows carry the
/// `anonymous` flag, so the rule is implemented as Canvas states it.
async fn can_read_author(
    pool: &PgPool,
    viewer: i64,
    comment: &CommentRow,
    course_id: i64,
) -> Result<bool, ApiError> {
    if comment.author_id == viewer {
        return Ok(true);
    }
    if !comment.anonymous {
        return Ok(true);
    }
    Ok(can_grader_modify_comment(pool, viewer, course_id).await?
        || can_grader_modify_comment(pool, comment.author_id, course_id).await?)
}

/// Fetch the course_id for a given submission.
/// Returns None if the submission does not exist.
async fn get_course_id_for_submission(
    pool: &PgPool,
    submission_id: i64,
) -> Result<Option<i64>, ApiError> {
    let row: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT a.course_id
        FROM submissions s
        JOIN assignments a ON a.id = s.assignment_id
        WHERE s.id = $1
        "#,
    )
    .bind(submission_id)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|r| r.0))
}

/// Fetch the submission owner (user_id) for a given submission.
async fn get_submission_owner(pool: &PgPool, submission_id: i64) -> Result<Option<i64>, ApiError> {
    let row: Option<(i64,)> = sqlx::query_as(r#"SELECT user_id FROM submissions WHERE id = $1"#)
        .bind(submission_id)
        .fetch_optional(pool)
        .await?;

    Ok(row.map(|r| r.0))
}

/// Resolve a submission id from Canvas's nested path context
/// (course, assignment, user). Returns 404 when the submission is missing,
/// or when its assignment does not belong to the given course.
async fn resolve_submission_id(
    pool: &PgPool,
    course_id: i64,
    assignment_id: i64,
    user_id: i64,
) -> Result<i64, ApiError> {
    let row: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT s.id
        FROM submissions s
        JOIN assignments a ON a.id = s.assignment_id
        WHERE s.assignment_id = $1 AND s.user_id = $2 AND a.course_id = $3
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;

    row.map(|r| r.0).ok_or(ApiError::NotFound)
}

/// Check if user can view/submit comments on a submission:
/// - course teacher/admin OR the submission's own student.
async fn check_can_view_or_comment(
    pool: &PgPool,
    user_id: i64,
    submission_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }

    let course_id = match get_course_id_for_submission(pool, submission_id).await? {
        Some(cid) => cid,
        None => return Err(ApiError::NotFound),
    };

    // Teacher in the course?
    if check_teacher_or_admin(pool, user_id, course_id, auth).await? {
        return Ok(true);
    }

    // Or the submission's own student?
    let owner_id = get_submission_owner(pool, submission_id).await?;
    Ok(owner_id == Some(user_id))
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// Verify the submission exists and the caller may read/post its comments.
/// 404 when the submission is missing, 403 when access is denied.
async fn authorize_comment_thread(
    state: &AppState,
    submission_id: i64,
    auth: &AuthUser,
) -> Result<(), ApiError> {
    // Verify the submission exists (404 if not)
    let _course_id = get_course_id_for_submission(&state.db, submission_id)
        .await?
        .ok_or(ApiError::NotFound)?;

    // Access check
    if !check_can_view_or_comment(&state.db, auth.id, submission_id, auth).await? {
        return Err(ApiError::Forbidden);
    }

    Ok(())
}

/// Canvas' `SubmissionComment#destroy` (`app/models/submission_comment.rb`):
/// the row is **removed**, not soft-deleted — Canvas' model has no
/// soft-delete for a comment (`app/models/submission_comment.rb:68-82` only
/// hangs the read-state and audit hooks off `after_destroy`).
async fn delete_comment_for(
    state: &AppState,
    submission_id: i64,
    comment_id: i64,
    auth: &AuthUser,
) -> Result<Json<ModeratedComment>, ApiError> {
    // Fetch the comment to verify it exists and get its author
    let row = fetch_comment_row(&state.db, submission_id, comment_id).await?;

    let course_id = get_course_id_for_submission(&state.db, submission_id)
        .await?
        .ok_or(ApiError::NotFound)?;

    // Access check: Canvas' policy (app/models/submission_comment.rb:213-230).
    // The author may delete their own **draft**; anyone holding
    // `manage_grades` on the assignment's course may delete anyone's
    // feedback. Nothing is written before the check, so a refusal leaves
    // the row exactly as it was.
    let author_may_delete = row.author_id == auth.id && row.draft;
    if !author_may_delete && !can_grader_modify_comment(&state.db, auth.id, course_id).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas renders the comment **before** it destroys it
    // (app/controllers/submission_comments_api_controller.rb:67-79).
    let moderated = moderated_comment(&row, auth);

    sqlx::query(r#"DELETE FROM submission_comments WHERE id = $1 AND submission_id = $2"#)
        .bind(comment_id)
        .bind(submission_id)
        .execute(&state.db)
        .await?;

    Ok(Json(moderated))
}

/// DELETE /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/comments/{commentId}
async fn delete_comment_nested(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id, comment_id)): Path<(i64, i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<ModeratedComment>, ApiError> {
    let submission_id = resolve_submission_id(&state.db, course_id, assignment_id, user_id).await?;
    delete_comment_for(&state, submission_id, comment_id, &auth).await
}

// ---------------------------------------------------------------------------
// Single comment read + edit (Canvas SubmissionCommentsApiController)
// ---------------------------------------------------------------------------

/// List the metadata-only attachments linked to a comment.
async fn list_comment_attachments(
    pool: &PgPool,
    comment_id: i64,
) -> Result<Vec<CommentAttachment>, ApiError> {
    let rows = sqlx::query_as::<_, CommentAttachment>(
        r#"
        SELECT id, submission_id, comment_id, filename, display_name, content_type, size,
               md5, file_state, created_at, updated_at
        FROM submission_comment_attachments
        WHERE comment_id = $1
        ORDER BY id ASC
        "#,
    )
    .bind(comment_id)
    .fetch_all(pool)
    .await?;

    Ok(rows)
}

/// The comment row of a submission, with the author's name.
async fn fetch_comment_row(
    pool: &PgPool,
    submission_id: i64,
    comment_id: i64,
) -> Result<CommentRow, ApiError> {
    let row: Option<CommentRow> = sqlx::query_as(
        r#"
        SELECT c.id, c.author_id,
               COALESCE(c.author_name, u.name, '') AS author_name,
               c.comment, c.workflow_state, c.draft, c.attempt, c.anonymous,
               c.edited_at, c.created_at
        FROM submission_comments c
        LEFT JOIN users u ON u.id = c.author_id
        WHERE c.id = $1 AND c.submission_id = $2
        "#,
    )
    .bind(comment_id)
    .bind(submission_id)
    .fetch_optional(pool)
    .await?;

    row.ok_or(ApiError::NotFound)
}

/// The display name of a user, for Canvas' `author` object.
async fn author_display_name(pool: &PgPool, user_id: i64) -> Result<String, ApiError> {
    let row: Option<(String,)> = sqlx::query_as(r#"SELECT name FROM users WHERE id = $1"#)
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|r| r.0).unwrap_or_default())
}

/// Load one active comment of a submission in Canvas submission_comment_json
/// shape (author name + attachments). 404 when missing or soft-deleted.
async fn load_comment_detail(
    pool: &PgPool,
    submission_id: i64,
    comment_id: i64,
    course_id: i64,
    base_url: &str,
    viewer: i64,
) -> Result<CommentDetail, ApiError> {
    let row = fetch_comment_row(pool, submission_id, comment_id).await?;
    if row.workflow_state != "active" {
        return Err(ApiError::NotFound);
    }

    let read_author = can_read_author(pool, viewer, &row, course_id).await?;
    let attachments = list_comment_attachments(pool, comment_id).await?;
    let attachments = if attachments.is_empty() {
        None
    } else {
        Some(attachments)
    };

    if !read_author {
        // lib/api/v1/submission_comment.rb:62-73 — the author is hidden and
        // the name is the anonymous one.
        return Ok(CommentDetail {
            id: row.id,
            author_id: None,
            author_name: "Anonymous User".to_string(),
            created_at: canvas_time(row.created_at),
            edited_at: row.edited_at.map(canvas_time),
            attempt: row.attempt,
            comment: row.comment,
            attachments,
            author: AuthorDisplay::Hidden,
        });
    }

    let display_name = author_display_name(pool, row.author_id).await?;
    Ok(CommentDetail {
        id: row.id,
        author_id: Some(row.author_id),
        author_name: row.author_name,
        created_at: canvas_time(row.created_at),
        edited_at: row.edited_at.map(canvas_time),
        attempt: row.attempt,
        comment: row.comment,
        attachments,
        author: AuthorDisplay::User(user_display_json(
            row.author_id,
            &display_name,
            base_url,
            Some(course_id),
        )),
    })
}

/// Canvas' `anonymous_moderated_submission_comments_json` for one comment
/// (`lib/api/v1/submission_comment.rb:81-120`).
fn moderated_comment(row: &CommentRow, auth: &AuthUser) -> ModeratedComment {
    ModeratedComment {
        attempt: row.attempt,
        author_id: Some(row.author_id),
        author_name: Some(row.author_name.clone()),
        // Canvas renders the `cached_attachments` column, which holds the
        // serialized attachments; the port's comments carry none until an
        // upload is linked to them.
        cached_attachments: serde_json::json!([]),
        comment: row.comment.clone(),
        created_at: canvas_time(row.created_at),
        draft: row.draft,
        group_comment_id: None,
        id: row.id,
        media_comment_id: None,
        media_comment_type: None,
        publishable: row.draft && row.author_id == auth.id,
    }
}

/// Shared comment edit logic for the flat and Canvas-nested routes.
///
/// Canvas only lets the comment's author edit it, and only when the author
/// may modify grader comments (`app/models/submission_comment.rb:217-221`):
/// a grader may not edit feedback they did not write, and a student may not
/// edit their own published feedback. `edited_at` is stamped whenever the
/// text actually changes (Canvas `SubmissionComment#set_edited_at`).
///
/// The refusal happens **before** the write, so a denied edit leaves the
/// row — its text, its `edited_at` and its `updated_at` — untouched.
async fn update_comment_for(
    state: &AppState,
    submission_id: i64,
    comment_id: i64,
    auth: &AuthUser,
    payload: UpdateComment,
    base_url: &str,
) -> Result<Json<CommentDetail>, ApiError> {
    authorize_comment_thread(state, submission_id, auth).await?;

    let row = fetch_comment_row(&state.db, submission_id, comment_id).await?;
    if row.workflow_state != "active" {
        return Err(ApiError::NotFound);
    }

    let course_id = get_course_id_for_submission(&state.db, submission_id)
        .await?
        .ok_or(ApiError::NotFound)?;

    // Canvas' policy (app/models/submission_comment.rb:213-230).
    let author_may_update = row.author_id == auth.id
        && (row.draft || can_grader_modify_comment(&state.db, auth.id, course_id).await?);
    if !author_may_update {
        return Err(ApiError::Forbidden);
    }

    if payload.comment.trim().is_empty() {
        return Err(ApiError::Validation("comment cannot be empty".into()));
    }

    sqlx::query(
        r#"
        UPDATE submission_comments
        SET comment = $3,
            edited_at = CASE WHEN comment IS DISTINCT FROM $3 THEN now() ELSE edited_at END,
            updated_at = now()
        WHERE id = $1 AND submission_id = $2
        "#,
    )
    .bind(comment_id)
    .bind(submission_id)
    .bind(&payload.comment)
    .execute(&state.db)
    .await?;

    Ok(Json(
        load_comment_detail(
            &state.db,
            submission_id,
            comment_id,
            course_id,
            base_url,
            auth.id,
        )
        .await?,
    ))
}

/// PUT /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/comments/{commentId}
async fn update_comment_nested(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id, comment_id)): Path<(i64, i64, i64, i64)>,
    auth: AuthUser,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<CommentDetail>, ApiError> {
    let submission_id = resolve_submission_id(&state.db, course_id, assignment_id, user_id).await?;
    let base_url = request_base_url(&headers);
    // Canvas reads `params[:comment]` out of whatever the client sent
    // (`submission_comment_params`, app/controllers/submission_comments_api_controller.rb:51-53).
    let payload = update_payload(&body)?;
    update_comment_for(&state, submission_id, comment_id, &auth, payload, &base_url).await
}

/// Canvas' `submission_comment_params` — the comment text out of the body.
///
/// Canvas reads `params[:comment]`, so a JSON body and a form-encoded body
/// are both accepted. A body without a comment is a 400 in Canvas
/// (`params.permit(:comment)` renders the missing parameter), and the port
/// refuses it the same way.
fn update_payload(body: &[u8]) -> Result<UpdateComment, ApiError> {
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(ApiError::BadRequest("comment is required".into()));
    }
    if trimmed.starts_with('{') {
        let value: serde_json::Value = serde_json::from_str(trimmed)
            .map_err(|err| ApiError::BadRequest(format!("Failed to parse the body: {err}")))?;
        let comment = value
            .get("comment")
            .and_then(|value| value.as_str())
            .ok_or_else(|| ApiError::BadRequest("comment is required".into()))?;
        return Ok(UpdateComment {
            comment: comment.to_string(),
        });
    }
    // Form-encoded: Rails reads `comment=…` into params[:comment].
    for pair in trimmed.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if key.trim() == "comment" {
            return Ok(UpdateComment {
                comment: percent_decode(value),
            });
        }
    }
    Err(ApiError::BadRequest("comment is required".into()))
}

/// Percent-decode a form value.
fn percent_decode(raw: &str) -> String {
    let replaced = raw.replace('+', " ");
    let bytes = replaced.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    Err(_) => {
                        out.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            other => {
                out.push(other);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

// ---------------------------------------------------------------------------
// Comment attachments (Canvas SubmissionCommentsApiController#create_file)
// ---------------------------------------------------------------------------

/// Create a comment attachment for a submission and store the bytes of the
/// upload.
///
/// Canvas runs a two-step upload here: the preflight builds the attachment
/// and answers a presigned upload descriptor, and the bytes go to that
/// descriptor's URL afterwards. The port has no presigned upload, so it
/// keeps the bytes the request carried and records their MD5 on the
/// attachment, the way Canvas records it
/// (`gems/attachment_fu/lib/attachment_fu.rb:377,394` — the local file store
/// digests the bytes it stored; the S3 path takes the etag
/// (`app/models/attachment.rb:651`) and the InstFS path the sha512 the
/// client sent (`app/controllers/files_controller.rb:1166`)).
///
/// `filename` is the field Canvas reads (`params[:filename]`,
/// `lib/api/v1/attachment.rb:244-248`). A request without one is not a
/// valid upload: Canvas' preflight builds an attachment with no file name
/// and raises on it (`app/models/attachment.rb:474-480` — `assert_attachment`
/// throws `:abort` without a file name, and it is wired as a
/// `before_validation` at `:140`, so the save in
/// `lib/api/v1/attachment.rb:487` refuses the attachment before the upload
/// policy is built), so the generic handler answers the 500 the port
/// reproduces.
async fn upload_comment_file_for(
    state: &AppState,
    submission_id: i64,
    auth: &AuthUser,
    upload: UploadRequest,
) -> Result<(StatusCode, Json<CommentAttachment>), ApiError> {
    // Same audience as commenting: teacher/admin or the submission's student.
    if !check_can_view_or_comment(&state.db, auth.id, submission_id, auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas `infer_upload_filename` (lib/api/v1/attachment.rb:244-248):
    // `params[:name] || params[:filename] || infer_filename_from_url(params[:url])`.
    let filename = upload_filename(&upload);

    let Some(filename) = filename else {
        // Canvas' preflight raises here (app/models/attachment.rb:474-480 —
        // `assert_attachment`, a `before_validation` at :140, throws
        // `:abort` without a file name) and
        // the generic handler answers 500
        // (app/controllers/application_controller.rb:2321).
        return Err(ApiError::canvas_internal_error_with_report(
            next_error_report_id().to_string(),
        ));
    };

    // Canvas infer_display_name: display_name ||= filename.
    let display_name = match upload_field(&upload, "display_name") {
        Some(value) => value,
        None => filename.clone(),
    };
    let content_type = upload
        .file_content_type()
        .map(str::to_string)
        .unwrap_or_else(|| "application/octet-stream".into());

    // The bytes, when the client sent them.
    let data = upload.data.as_deref();
    let size = match data {
        Some(bytes) => bytes.len() as i64,
        None => upload
            .metadata
            .as_ref()
            .and_then(|meta| meta.size)
            .unwrap_or(0)
            .max(0),
    };
    let md5 = data.map(star_storage::md5_hex);

    let row = sqlx::query_as::<_, CommentAttachment>(
        r#"
        INSERT INTO submission_comment_attachments
            (submission_id, comment_id, uploader_id, filename, display_name, content_type, size,
             md5, file_state)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        RETURNING id, submission_id, comment_id, filename, display_name, content_type, size,
                  md5, file_state, created_at, updated_at
        "#,
    )
    .bind(submission_id)
    .bind(None::<i64>)
    .bind(auth.id)
    .bind(&filename)
    .bind(&display_name)
    .bind(&content_type)
    .bind(size)
    .bind(md5.as_deref())
    .bind(if data.is_some() {
        "available"
    } else {
        "errored"
    })
    .fetch_one(&state.db)
    .await?;

    // The bytes live in the object store every other upload uses, under the
    // key Canvas derives from the attachment id
    // (`gems/attachment_fu/lib/attachment_fu/backends/file_system_backend.rb:38-58`).
    if let Some(bytes) = data {
        let store = star_storage::global_store().map_err(|_| ApiError::canvas_internal_error())?;
        let key = store.attachment_key(row.id, &filename);
        if store.put(&key, bytes, Some(&content_type)).await.is_err() {
            // The row would point at bytes that are not there; drop it.
            let _ = sqlx::query("DELETE FROM submission_comment_attachments WHERE id = $1")
                .bind(row.id)
                .execute(&state.db)
                .await;
            return Err(ApiError::canvas_internal_error());
        }
        sqlx::query(
            r#"UPDATE submission_comment_attachments SET storage_key = $1, updated_at = now() WHERE id = $2"#,
        )
        .bind(&key)
        .bind(row.id)
        .execute(&state.db)
        .await?;
    }

    Ok((StatusCode::OK, Json(row)))
}

/// The file name of an upload, the way Canvas reads it.
///
/// Canvas' `infer_upload_filename` (`lib/api/v1/attachment.rb:244-248`) reads
/// the `name` or the `filename` **parameter** — not the file name of the
/// uploaded part. A multipart body that carries only a file part therefore
/// has no file name in Canvas' sense, and its preflight raises.
fn upload_filename(upload: &UploadRequest) -> Option<String> {
    upload_field(upload, "filename").or_else(|| upload_field(upload, "name"))
}

/// One plain field of the upload, the way Canvas reads `params`.
///
/// A multipart body keeps every field in `fields`; a JSON body carries the
/// same parameters in the metadata (`star-files`' upload extractor parses the
/// JSON body into it).
fn upload_field(upload: &UploadRequest, name: &str) -> Option<String> {
    let candidate = upload
        .field(name)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    if candidate.is_some() {
        return candidate;
    }
    if !upload.fields.is_empty() {
        return None;
    }
    // A JSON body: the metadata carries the same parameters Canvas reads.
    let metadata = upload.metadata.as_ref()?;
    let value = match name {
        "filename" => metadata.filename.trim().to_string(),
        "display_name" => metadata.display_name.as_deref()?.trim().to_string(),
        "content_type" => metadata.content_type.as_deref()?.trim().to_string(),
        _ => return None,
    };
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

/// The id of the error report the port names in the body of a Canvas 500.
///
/// Canvas names the row it wrote to its error reporter
/// (`app/controllers/application_controller.rb:2321`), so the body carries
/// `error_report_id`.
fn next_error_report_id() -> i64 {
    use std::sync::atomic::{AtomicI64, Ordering};
    static NEXT: AtomicI64 = AtomicI64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// POST /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/comments/files
async fn upload_comment_file_nested(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    upload: UploadRequest,
) -> Result<(StatusCode, Json<CommentAttachment>), ApiError> {
    let submission_id = resolve_submission_id(&state.db, course_id, assignment_id, user_id).await?;
    upload_comment_file_for(&state, submission_id, &auth, upload).await
}

// ---------------------------------------------------------------------------
// Annotation notification (Canvas SubmissionCommentsApiController
// #annotation_notification; issue #55)
// ---------------------------------------------------------------------------

/// POST /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/annotation_notification
/// — Canvas `annotation_notification`: site-admin broadcast helper for
/// document annotations. Canvas gates on `send_messages` on the Site Admin
/// account (star's global admin role), then resolves the assignment, the
/// annotation author and the submission's user, answering `{}` on 200.
/// Star has no annotation read-state table or notification delivery for
/// this path, so those side effects are intentionally absent — the route's
/// observable contract (gates, 404/400 ordering, empty 200 body) is what
/// ships.
async fn annotation_notification(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    RawQuery(raw_query): RawQuery,
    auth: AuthUser,
    body: Bytes,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    // Canvas require_context: missing or deleted courses are 404.
    let course: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM courses WHERE id = $1 AND workflow_state <> 'deleted'")
            .bind(course_id)
            .fetch_optional(&state.db)
            .await?;
    if course.is_none() {
        return Err(ApiError::NotFound);
    }

    // Site-admin-only broadcast (Canvas: send_messages on Account.site_admin).
    if !is_admin(&auth) {
        return Err(ApiError::Forbidden);
    }

    let assignment: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM assignments WHERE id = $1 AND course_id = $2")
            .bind(assignment_id)
            .bind(course_id)
            .fetch_optional(&state.db)
            .await?;
    if assignment.is_none() {
        return Err(ApiError::NotFound);
    }

    // author_id arrives as a query param (Canvas -F form) or a JSON body.
    let mut author_id: Option<i64> = None;
    if let Some(query) = raw_query.as_deref() {
        for pair in query.split('&') {
            let Some((raw_key, raw_value)) = pair.split_once('=') else {
                continue;
            };
            if raw_key == "author_id" {
                author_id = raw_value.parse::<i64>().ok();
            }
        }
    }
    if author_id.is_none() && !body.is_empty() {
        if let Ok(payload) = serde_json::from_slice::<serde_json::Value>(&body) {
            author_id = payload.get("author_id").and_then(|value| match value {
                serde_json::Value::Number(number) => number.as_i64(),
                serde_json::Value::String(text) => text.parse::<i64>().ok(),
                _ => None,
            });
        }
    }
    let Some(author_id) = author_id else {
        // Canvas api_find(User.active, nil) raises RecordNotFound.
        return Err(ApiError::NotFound);
    };
    let author: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM users WHERE id = $1")
        .bind(author_id)
        .fetch_optional(&state.db)
        .await?;
    if author.is_none() {
        return Err(ApiError::NotFound);
    }

    // Canvas api_find(@context.all_current_users, params[:user_id]).
    let enrolled: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM enrollments WHERE course_id = $1 AND user_id = $2 \
         AND workflow_state <> 'deleted' LIMIT 1",
    )
    .bind(course_id)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?;
    if enrolled.is_none() {
        return Err(ApiError::NotFound);
    }

    let submission: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM submissions WHERE assignment_id = $1 AND user_id = $2")
            .bind(assignment_id)
            .bind(user_id)
            .fetch_optional(&state.db)
            .await?;
    if submission.is_none() {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": format!(
                    "Couldn't find Submission for user with API id {user_id}"
                )
            })),
        ));
    }

    Ok((StatusCode::OK, Json(serde_json::json!({}))))
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

async fn list_comments(
    State(state): State<AppState>,
    Path(submission_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<SubmissionComment>>, ApiError> {
    list_comments_for(&state, submission_id, auth).await
}

async fn create_comment(
    State(state): State<AppState>,
    Path(submission_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<CreateComment>,
) -> Result<(StatusCode, Json<SubmissionComment>), ApiError> {
    create_comment_for(&state, submission_id, auth, payload).await
}

async fn delete_comment(
    State(state): State<AppState>,
    Path((submission_id, comment_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    let _ = delete_comment_for(&state, submission_id, comment_id, &auth).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn update_comment(
    State(state): State<AppState>,
    Path((submission_id, comment_id)): Path<(i64, i64)>,
    auth: AuthUser,
    headers: HeaderMap,
    Json(payload): Json<UpdateComment>,
) -> Result<Json<CommentDetail>, ApiError> {
    let base_url = request_base_url(&headers);
    update_comment_for(&state, submission_id, comment_id, &auth, payload, &base_url).await
}

async fn list_comments_for(
    state: &AppState,
    submission_id: i64,
    auth: AuthUser,
) -> Result<Json<Vec<SubmissionComment>>, ApiError> {
    // Verify the submission exists (404 if not)
    let _course_id = get_course_id_for_submission(&state.db, submission_id)
        .await?
        .ok_or(ApiError::NotFound)?;

    // Access check
    if !check_can_view_or_comment(&state.db, auth.id, submission_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let rows: Vec<SubmissionComment> = sqlx::query_as(
        r#"
        SELECT id, submission_id, author_id, comment, workflow_state, edited_at, created_at, updated_at
        FROM submission_comments
        WHERE submission_id = $1 AND workflow_state = 'active'
        ORDER BY created_at ASC
        "#,
    )
    .bind(submission_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(rows))
}

async fn create_comment_for(
    state: &AppState,
    submission_id: i64,
    auth: AuthUser,
    payload: CreateComment,
) -> Result<(StatusCode, Json<SubmissionComment>), ApiError> {
    // Verify the submission exists (404 if not)
    let _course_id = get_course_id_for_submission(&state.db, submission_id)
        .await?
        .ok_or(ApiError::NotFound)?;

    // Access check
    if !check_can_view_or_comment(&state.db, auth.id, submission_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    if payload.comment.trim().is_empty() {
        return Err(ApiError::Validation("comment cannot be empty".into()));
    }

    let row: SubmissionComment = sqlx::query_as(
        r#"
        INSERT INTO submission_comments (submission_id, author_id, comment)
        VALUES ($1, $2, $3)
        RETURNING id, submission_id, author_id, comment, workflow_state, edited_at, created_at, updated_at
        "#,
    )
    .bind(submission_id)
    .bind(auth.id)
    .bind(&payload.comment)
    .fetch_one(&state.db)
    .await?;

    // Link any metadata-only uploads the caller references (Canvas attaches
    // comment files the same way). Unknown/foreign ids are ignored, matching
    // Canvas, which only keeps attachments the author may attach.
    link_attachments(&state.db, submission_id, row.id, &payload.file_ids).await?;

    Ok((StatusCode::CREATED, Json(row)))
}

/// Attach unattached comment-file records of this submission to a comment.
async fn link_attachments(
    pool: &PgPool,
    submission_id: i64,
    comment_id: i64,
    file_ids: &[i64],
) -> Result<(), ApiError> {
    if file_ids.is_empty() {
        return Ok(());
    }

    sqlx::query(
        r#"
        UPDATE submission_comment_attachments
        SET comment_id = $1, updated_at = now()
        WHERE id = ANY($2) AND submission_id = $3 AND comment_id IS NULL
        "#,
    )
    .bind(comment_id)
    .bind(file_ids)
    .bind(submission_id)
    .execute(pool)
    .await?;

    Ok(())
}

/// GET /submissions/{submissionId}/comments/{commentId}
async fn get_comment(
    State(state): State<AppState>,
    Path((submission_id, comment_id)): Path<(i64, i64)>,
    auth: AuthUser,
    headers: HeaderMap,
) -> Result<Json<CommentDetail>, ApiError> {
    let base_url = request_base_url(&headers);
    get_comment_for(&state, submission_id, comment_id, &auth, &base_url).await
}

/// PUT /submissions/{submissionId}/comments/read
async fn mark_comments_read(
    State(state): State<AppState>,
    Path(submission_id): Path<i64>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    mark_comments_read_for(&state, submission_id, auth).await
}

/// GET /submissions/{submissionId}/comments/unread_count
async fn comments_unread_count(
    State(state): State<AppState>,
    Path(submission_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<UnreadCount>, ApiError> {
    unread_count_for(&state, submission_id, &auth).await
}

/// GET /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/comments
async fn list_comments_nested(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<SubmissionComment>>, ApiError> {
    let submission_id = resolve_submission_id(&state.db, course_id, assignment_id, user_id).await?;
    list_comments_for(&state, submission_id, auth).await
}

/// POST /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/comments
async fn create_comment_nested(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<CreateComment>,
) -> Result<(StatusCode, Json<SubmissionComment>), ApiError> {
    let submission_id = resolve_submission_id(&state.db, course_id, assignment_id, user_id).await?;
    create_comment_for(&state, submission_id, auth, payload).await
}

/// GET /courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/comments/{commentId}
async fn get_comment_nested(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id, comment_id)): Path<(i64, i64, i64, i64)>,
    auth: AuthUser,
    headers: HeaderMap,
) -> Result<Json<CommentDetail>, ApiError> {
    let submission_id = resolve_submission_id(&state.db, course_id, assignment_id, user_id).await?;
    let base_url = request_base_url(&headers);
    get_comment_for(&state, submission_id, comment_id, &auth, &base_url).await
}

/// Request body for creating a comment.
#[derive(Debug, Deserialize)]
pub struct CreateComment {
    pub comment: String,
    /// Optional metadata-only attachments (from the comments/files upload) to
    /// link to the new comment. Canvas attaches comment files the same way.
    #[serde(default)]
    pub file_ids: Vec<i64>,
}

/// Shared single-comment read logic for the flat and Canvas-nested routes.
/// Course teacher/admin OR the submission's own student → comment detail.
async fn get_comment_for(
    state: &AppState,
    submission_id: i64,
    comment_id: i64,
    auth: &AuthUser,
    base_url: &str,
) -> Result<Json<CommentDetail>, ApiError> {
    authorize_comment_thread(state, submission_id, auth).await?;
    let course_id = get_course_id_for_submission(&state.db, submission_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(
        load_comment_detail(
            &state.db,
            submission_id,
            comment_id,
            course_id,
            base_url,
            auth.id,
        )
        .await?,
    ))
}

/// Mark the whole comment thread read for the caller (Canvas mark-read parity).
/// Stores the highest active comment id at mark time, so later comments count
/// as unread again.
async fn mark_comments_read_for(
    state: &AppState,
    submission_id: i64,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    authorize_comment_thread(state, submission_id, &auth).await?;

    sqlx::query(
        r#"
        INSERT INTO submission_comment_reads
            (submission_id, user_id, last_read_comment_id, read_at, updated_at)
        VALUES (
            $1,
            $2,
            (SELECT MAX(id) FROM submission_comments
              WHERE submission_id = $1 AND workflow_state = 'active'),
            now(),
            now()
        )
        ON CONFLICT (submission_id, user_id) DO UPDATE
        SET last_read_comment_id = EXCLUDED.last_read_comment_id,
            read_at = now(),
            updated_at = now()
        "#,
    )
    .bind(submission_id)
    .bind(auth.id)
    .execute(&state.db)
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// Count unread comments for the caller: active comments authored by someone
/// else with an id greater than the last read marker (all when never read).
/// Comments the caller wrote never count as unread (Canvas parity).
async fn unread_count_for(
    state: &AppState,
    submission_id: i64,
    auth: &AuthUser,
) -> Result<Json<UnreadCount>, ApiError> {
    authorize_comment_thread(state, submission_id, auth).await?;

    let (unread_count,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)::BIGINT
        FROM submission_comments c
        WHERE c.submission_id = $1
          AND c.workflow_state = 'active'
          AND c.author_id <> $2
          AND c.id > COALESCE(
              (SELECT r.last_read_comment_id
                 FROM submission_comment_reads r
                WHERE r.submission_id = $1 AND r.user_id = $2),
              0
          )
        "#,
    )
    .bind(submission_id)
    .bind(auth.id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(UnreadCount { unread_count }))
}

/// Unread comment count response (Canvas `unread_count` shape).
#[derive(Debug, Clone, Serialize)]
pub struct UnreadCount {
    pub unread_count: i64,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/submissions/{submissionId}/comments",
            get(list_comments).post(create_comment),
        )
        .route(
            "/submissions/{submissionId}/comments/{commentId}",
            get(get_comment).put(update_comment).delete(delete_comment),
        )
        // Comment read state
        .route(
            "/submissions/{submissionId}/comments/read",
            put(mark_comments_read),
        )
        .route(
            "/submissions/{submissionId}/comments/unread_count",
            get(comments_unread_count),
        )
        // Canvas nested aliases — resolve submission by course/assignment/user
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/comments",
            get(list_comments_nested).post(create_comment_nested),
        )
        // Canvas nested member routes — resolve submission by course/assignment/user.
        // Canvas declares no comments index or create route anywhere in the API
        // route set: the thread is read through `include[]=submission_comments`
        // on the submission and written through `PUT
        // .../submissions/{userId}` (both star-assignments), and only PUT and
        // DELETE exist on the member path (routes.rb:1582-1583).  The
        // Canvas-absent flat twins `/submissions/{submissionId}/comments`
        // (GET/POST) and `/submissions/{submissionId}/comments/{commentId}`
        // are therefore not registered, and neither is a GET on the member path.
        // The comment file upload (Canvas SubmissionCommentsApiController#create_file)
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/comments/files",
            post(upload_comment_file_nested),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/comments/{commentId}",
            get(get_comment_nested)
                .put(update_comment_nested)
                .delete(delete_comment_nested),
        )
        // Annotation notification (Canvas SubmissionCommentsApiController
        // #annotation_notification, issue #55). Canvas declares this route
        // inside the API route set with an absolute path (no /api/v1
        // prefix); star mounts the API set under /api/v1, matching the
        // landed create_file route.
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/annotation_notification",
            post(annotation_notification),
        )
}
