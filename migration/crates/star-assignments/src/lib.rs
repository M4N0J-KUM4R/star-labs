//! star-assignments: assignments, submissions, and grading for star-lms.
//!
//! Implements the Canvas-style assignments API with enrollment-based access control.

use axum::http::HeaderMap;
use axum::{
    body::Bytes,
    extract::{Path, RawQuery, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Json, Router,
};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use star_auth::AuthUser;
use star_common::{ApiError, ApiJson, AppState};

mod module_assignment_overrides;
mod submission_json;
use std::collections::{HashMap, HashSet};
use submission_json::{
    canvas_json, canvas_json_response, AnonymousUserDisplay, AuthorJson, EmptyJson,
    GradeableStudentBody, GradeableStudentJson, GroupedStudentSubmissions, SubmissionCommentJson,
    SubmissionJson, SubmissionSummaryJson, UserDisplay,
};

// Server-rendered UI loaders + the shared grading write (star-ui, issue
// #108): pub fns extracted the same way star-courses extracted
// load_course_for_viewer, so the SpeedGrader page cannot fork the REST
// grading validation.
pub mod ui;

// ---------------------------------------------------------------------------
// Domain types
// ---------------------------------------------------------------------------

/// Assignment record matching Canvas API v1 shape.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Assignment {
    pub id: i64,
    pub course_id: i64,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub points_possible: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Request to create or update an assignment.
#[derive(Debug, Deserialize)]
pub struct CreateAssignment {
    pub title: String,
    pub description: Option<String>,
    pub points_possible: Option<f64>,
    pub due_at: Option<DateTime<Utc>>,
}

/// Request to update an assignment.
#[derive(Debug, Deserialize)]
pub struct UpdateAssignment {
    pub title: Option<String>,
    pub description: Option<String>,
    pub points_possible: Option<f64>,
    pub due_at: Option<DateTime<Utc>>,
}

/// Submission record matching Canvas API v1 shape.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Submission {
    pub id: i64,
    pub assignment_id: i64,
    pub user_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    pub submitted_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Request to submit an assignment.
#[derive(Debug, Deserialize)]
pub struct CreateSubmission {
    pub body: Option<String>,
}

/// Request to grade a submission.
#[derive(Debug, Deserialize)]
pub struct GradeSubmission {
    pub score: f64,
}

/// The body of a `submissions_api#update_anonymous` request.
///
/// Canvas parses the body inside `update`
/// (`canvas-src/app/controllers/submissions_api_controller.rb:1219`), AFTER
/// the anonymous submission has been found — so a request with no body at
/// all still answers 404 for an unknown anonymous id. The body is therefore
/// read with [`ApiJson`], and a parameter that is absent stays absent.
///
/// Canvas reads the grade out of `submission[posted_grade]` (`:911`), and the
/// port's own spelling of the same parameter is a bare `score`. Both are
/// accepted, and Canvas' spelling wins when a body carries both.
#[derive(Debug, Clone, Default, Deserialize)]
struct AnonymousSubmissionUpdate {
    /// Canvas' `submission[posted_grade]`.
    submission: Option<AnonymousSubmissionGrade>,
    /// The port's own spelling of the same parameter.
    score: Option<f64>,
}

/// The `submission` object of a `submissions_api#update` body.
#[derive(Debug, Clone, Default, Deserialize)]
struct AnonymousSubmissionGrade {
    posted_grade: Option<f64>,
}

impl AnonymousSubmissionUpdate {
    /// The grade the request carries, if any.
    fn grade(&self) -> Option<f64> {
        self.submission
            .as_ref()
            .and_then(|inner| inner.posted_grade)
            .or(self.score)
    }
}

/// Metadata-only submission attachment (Canvas Attachment under Submission).
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct SubmissionAttachment {
    pub id: i64,
    pub filename: String,
    pub display_name: String,
    pub content_type: String,
    pub size: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct SubmissionAttachmentRow {
    submission_id: i64,
    #[sqlx(flatten)]
    attachment: SubmissionAttachment,
}

/// Raw submission row used to build a [`SubmissionJson`].
#[derive(Debug, Clone, sqlx::FromRow)]
struct SubmissionRow {
    id: i64,
    assignment_id: i64,
    user_id: i64,
    attempt: i32,
    body: Option<String>,
    grade: Option<String>,
    score: Option<f64>,
    submitted_at: Option<DateTime<Utc>>,
    graded_at: Option<DateTime<Utc>>,
    grader_id: Option<i64>,
    submission_type: Option<String>,
    workflow_state: String,
    /// Canvas' computed `Submission#late?` (`app/models/submission.rb:2816`).
    late: bool,
    /// Canvas' computed `Submission#missing?` (`app/models/submission.rb:2825`).
    missing: bool,
    excused: Option<bool>,
    late_policy_status: Option<String>,
    points_deducted: Option<f64>,
    entered_grade: Option<String>,
    entered_score: Option<f64>,
    /// Canvas' `Submission#url` — the submission's own url, null for a
    /// text-entry submission (`app/models/submission.rb`).
    url: Option<String>,
    extra_attempts: Option<i32>,
    cached_due_date: Option<NaiveDateTime>,
    posted_at: Option<NaiveDateTime>,
    redo_request: bool,
    anonymous_id: Option<String>,
    /// Canvas' computed `Submission#seconds_late`
    /// (`app/models/submission.rb:2854`).
    seconds_late: i64,
    /// Canvas' `grade_matches_current_submission` column, sent as
    /// `value != false` (`lib/api/v1/submission.rb:288-290`), so a NULL
    /// column reads true.
    grade_matches_current_submission: Option<bool>,
    /// Canvas' `sticker` — the sticker a teacher put on the submission
    /// (`SUBMISSION_JSON_FIELDS`, `canvas-src/lib/api/v1/submission.rb:216-241`).
    sticker: Option<String>,
    /// Canvas' `custom_grade_status_id` — the custom grade status a teacher
    /// picked (`canvas-src/app/models/submission.rb:144`).
    custom_grade_status_id: Option<i64>,
    /// The row's `updated_at`, which is what Canvas' `submitted_at` falls
    /// back to (`canvas-src/app/models/submission.rb:1594-1595`).
    updated_at: DateTime<Utc>,
}

impl SubmissionJson {
    fn from_row(
        row: SubmissionRow,
        course_id: i64,
        attachments: Vec<SubmissionAttachment>,
        base_url: &str,
    ) -> Self {
        let path = format!(
            "/courses/{course_id}/assignments/{}/submissions/{}",
            row.assignment_id, row.user_id
        );
        // Canvas' `Submission#submitted_at`
        // (`canvas-src/app/models/submission.rb:1591-1600`): a submission with
        // no `submission_type` has NO submitted_at at all, and one whose
        // column is empty takes its `updated_at`.
        //
        // The time is rendered with seconds and no fraction
        // (`canvas-src/config/initializers/json.rb:24`), so the body carries
        // the rendered string.
        let submitted_at = match &row.submission_type {
            Some(_) => row
                .submitted_at
                .or(Some(row.updated_at))
                .map(submission_json::canvas_time),
            None => None,
        };
        Self {
            id: Some(row.id),
            user_id: row.user_id,
            // Canvas' `Submission#url` — the submission's own url, null for a
            // text-entry submission (`app/models/submission.rb`). It is not
            // the API path: that is what `preview_url` carries.
            url: row.url,
            score: row.score,
            grade: row.grade,
            excused: row.excused,
            attempt: row.attempt,
            submission_type: row.submission_type,
            submitted_at,
            body: row.body,
            assignment_id: row.assignment_id,
            graded_at: row.graded_at.map(submission_json::canvas_time),
            // Canvas sends the column as `value != false`, so a NULL column
            // reads true (`lib/api/v1/submission.rb:288-290`).
            grade_matches_current_submission: row.grade_matches_current_submission.unwrap_or(true),
            grader_id: row.grader_id,
            workflow_state: row.workflow_state,
            late_policy_status: row.late_policy_status,
            points_deducted: row.points_deducted,
            grading_period_id: None,
            cached_due_date: row.cached_due_date.map(submission_json::canvas_naive_time),
            extra_attempts: row.extra_attempts,
            posted_at: row.posted_at.map(submission_json::canvas_naive_time),
            redo_request: row.redo_request,
            sticker: row.sticker,
            custom_grade_status_id: row.custom_grade_status_id,
            late: row.late,
            missing: row.missing,
            seconds_late: row.seconds_late,
            entered_grade: row.entered_grade,
            entered_score: row.entered_score,
            preview_url: preview_url(base_url, &path),
            attachments,
            submission_history: None,
            provisional_grades: None,
            submission_comments: None,
            rubric_assessment: None,
            user: None,
            read_state: None,
            anonymous_id: row.anonymous_id,
            all_submissions: Vec::new(),
        }
    }
}

/// The id Canvas' error reporter would have given the failure.
///
/// Canvas' generic 500 body carries the id of the error report
/// (`canvas-src/app/controllers/application_controller.rb:2284-2286`), so the
/// port's answer carries one too.
fn next_error_report_id() -> i64 {
    use std::sync::atomic::{AtomicI64, Ordering};
    static NEXT: AtomicI64 = AtomicI64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Canvas' preview url for a submission
/// (`lib/api/v1/submission.rb:292-300`): the absolute path of the
/// submission, with `preview=1` and the attempt's version.
fn preview_url(base_url: &str, path: &str) -> String {
    format!("{base_url}{path}?preview=1&version=1")
}

/// The host the request came in on, for the absolute urls Canvas builds
/// (`lib/api/v1/submission.rb:297`).
fn request_base_url(headers: &HeaderMap) -> String {
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.split(',').next().unwrap_or("http").trim().to_string())
        .unwrap_or_else(|| "http".to_string());
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_string())
        .unwrap_or_else(|| "localhost".to_string());
    format!("{scheme}://{host}")
}

/// Canvas submission SELECT shared by the submissions API handlers.
///
/// The columns are Canvas' `SUBMISSION_JSON_FIELDS`
/// (`lib/api/v1/submission.rb:216-241`) plus the always-sent methods
/// (`SUBMISSION_JSON_METHODS`, line 242). `late`, `missing` and
/// `seconds_late` are Canvas' *computed* methods, not columns
/// (`app/models/submission.rb:2816-2859`), so they are computed here.
const SUBMISSION_SELECT: &str = r#"
    SELECT s.id,
           s.assignment_id,
           s.user_id,
           s.attempt,
           s.body,
           s.grade,
           s.score::float8 AS score,
           s.submitted_at,
           s.graded_at,
           s.grader_id,
           s.submission_type,
           s.workflow_state,
           s.sticker,
           s.custom_grade_status_id,
           CASE
               WHEN s.excused IS TRUE THEN false
               WHEN s.late_policy_status IS NOT NULL THEN (s.late_policy_status = 'late')
               WHEN s.submitted_at IS NULL OR a.due_at IS NULL THEN false
               ELSE s.submitted_at > a.due_at
           END AS late,
           CASE
               WHEN s.excused IS TRUE THEN false
               WHEN s.grader_id IS NOT NULL AND s.late_policy_status IS NULL THEN false
               WHEN s.late_policy_status IS NOT NULL THEN (s.late_policy_status = 'missing')
               WHEN s.submitted_at IS NOT NULL THEN false
               WHEN a.due_at IS NULL OR a.due_at > now() THEN false
               WHEN a.submission_types IS NULL OR a.submission_types = '' THEN false
               WHEN a.submission_types IN ('on_paper', 'external_tool', 'none',
                                           'not_graded', 'wiki_page') THEN false
               ELSE true
           END AS missing,
           s.excused,
           s.late_policy_status,
           s.points_deducted::float8 AS points_deducted,
           CASE
               WHEN s.score IS NULL THEN NULL
               WHEN COALESCE(s.points_deducted, 0) = 0 THEN s.grade
               ELSE (s.score::float8 + COALESCE(s.points_deducted, 0)::float8)::text
           END AS entered_grade,
           CASE
               WHEN s.score IS NULL THEN NULL
               ELSE s.score::float8 + COALESCE(s.points_deducted, 0)::float8
           END AS entered_score,
           s.url,
           s.extra_attempts,
           s.cached_due_date,
           s.posted_at,
           COALESCE(s.redo_request, false) AS redo_request,
           s.anonymous_id,
           s.grade_matches_current_submission,
           s.updated_at,
           CASE
               WHEN s.submitted_at IS NULL OR a.due_at IS NULL THEN 0
               WHEN s.submitted_at <= a.due_at THEN 0
               ELSE FLOOR(EXTRACT(EPOCH FROM (s.submitted_at - a.due_at)))::bigint
           END AS seconds_late
    FROM submissions s
    JOIN assignments a ON a.id = s.assignment_id
"#;

/// Canvas caps `students/submissions` at one page of student ids.
const MAX_STUDENTS_PER_REQUEST: usize = 100;

/// Parsed query string for GET /courses/{courseId}/students/submissions.
#[derive(Debug, Default)]
struct StudentSubmissionsQuery {
    student_ids: Vec<String>,
    assignment_ids: Vec<i64>,
    grouped: bool,
    workflow_state: Option<String>,
    submitted_since: Option<String>,
    graded_since: Option<String>,
    order: Option<String>,
    order_direction: Option<String>,
    include_provisional_grades: bool,
}

/// Request body for POST .../submissions/{userId}/files (metadata only).
///
/// Canvas' upload preflight sends multipart `name`; star-lms accepts JSON and
/// also recognizes `filename` for symmetry with the files API.
#[derive(Debug, Deserialize, Default)]
struct SubmissionFileRequest {
    name: Option<String>,
    filename: Option<String>,
    display_name: Option<String>,
    content_type: Option<String>,
    size: Option<i64>,
    submit_assignment: Option<bool>,
}

/// Assignment override matching the Canvas API v1 AssignmentOverride shape.
///
/// Canvas omits target fields that do not apply to the override's set type, so
/// the empty/null variants are skipped during serialization.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AssignmentOverride {
    pub id: i64,
    pub assignment_id: i64,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unlock_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub student_ids: Vec<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub course_section_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<i64>,
    pub workflow_state: String,
}

/// Request body for creating or updating an assignment override.
///
/// Matches Canvas `assignment_override[...]` arguments flattened into JSON.
#[derive(Debug, Deserialize)]
pub struct OverrideRequest {
    pub title: Option<String>,
    pub due_at: Option<DateTime<Utc>>,
    pub unlock_at: Option<DateTime<Utc>>,
    pub lock_at: Option<DateTime<Utc>>,
    pub student_ids: Option<Vec<i64>>,
    pub course_section_id: Option<i64>,
    pub group_id: Option<i64>,
}

/// The target set an override applies to (Canvas: ADHOC, Group, CourseSection).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OverrideTarget {
    Adhoc(Vec<i64>),
    Section(i64),
    Group(i64),
}

impl OverrideTarget {
    /// Split into the `(student_ids, course_section_id, group_id)` columns.
    fn into_columns(self) -> (Vec<i64>, Option<i64>, Option<i64>) {
        match self {
            OverrideTarget::Adhoc(ids) => (ids, None, None),
            OverrideTarget::Section(id) => (Vec::new(), Some(id), None),
            OverrideTarget::Group(id) => (Vec::new(), None, Some(id)),
        }
    }
}

/// Resolve the target set for an override.
///
/// Canvas picks the most specific target: student_ids first, then group_id,
/// then course_section_id. Returns 400 when no target is supplied or the
/// ad-hoc student list is empty, mirroring Canvas' `bad_request`.
pub(crate) fn resolve_override_target(
    student_ids: Option<Vec<i64>>,
    group_id: Option<i64>,
    course_section_id: Option<i64>,
) -> Result<OverrideTarget, ApiError> {
    if let Some(mut ids) = student_ids {
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() || ids.iter().any(|id| *id <= 0) {
            return Err(ApiError::BadRequest("invalid student_ids".into()));
        }
        return Ok(OverrideTarget::Adhoc(ids));
    }

    if let Some(group_id) = group_id {
        return Ok(OverrideTarget::Group(group_id));
    }

    if let Some(course_section_id) = course_section_id {
        return Ok(OverrideTarget::Section(course_section_id));
    }

    Err(ApiError::BadRequest(
        "one of student_ids, group_id, or course_section_id is required".into(),
    ))
}

// ---------------------------------------------------------------------------
// Permission helpers
// ---------------------------------------------------------------------------

/// Check if user is admin.
fn is_admin(auth: &AuthUser) -> bool {
    auth.role == "admin"
}

async fn check_can_read_grades(
    db: &PgPool,
    user_id: i64,
    course_id: i64,
) -> Result<bool, ApiError> {
    let row: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM enrollments \
         WHERE user_id = $1 AND course_id = $2 \
           AND workflow_state IN ('active', 'invited') \
         LIMIT 1",
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(db)
    .await?;
    Ok(row.is_some())
}

async fn require_course_permission(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
    permission: &str,
) -> Result<(), ApiError> {
    star_permissions::check::require(
        pool,
        user_id,
        &star_permissions::PermissionContext::Course { course_id },
        permission,
    )
    .await
}

async fn require_grading_right(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
) -> Result<(), ApiError> {
    star_permissions::check::require_any(
        pool,
        user_id,
        &star_permissions::PermissionContext::Course { course_id },
        &["manage_grades", "view_all_grades"],
    )
    .await
}

/// Whether the caller holds `manage_grades`/`view_all_grades` on the course
/// (Canvas' `manage_grades` right answers "who may read any grade").
async fn holds_grading_right(
    db: &PgPool,
    caller_id: i64,
    course_id: i64,
) -> Result<bool, ApiError> {
    Ok(star_permissions::check::require_any(
        db,
        caller_id,
        &star_permissions::PermissionContext::Course { course_id },
        &["manage_grades", "view_all_grades"],
    )
    .await
    .is_ok())
}

/// Whether the caller holds the site-admin gate `submissions_clear_unread`
/// (both spellings) checks.
///
/// Canvas `authorized_action(Account.site_admin, @current_user,
/// :manage_students)` (`app/controllers/submissions_api_controller.rb:1520`)
/// is a permission on the *site admin account*, not a generic admin role:
/// the caller must hold `manage_students` there, so a teacher, a student,
/// and an ordinary account admin — a membership of a different account —
/// are all refused. The shared permission evaluator answers exactly that
/// question in that context.
async fn require_site_admin_manage_students(pool: &PgPool, user_id: i64) -> Result<(), ApiError> {
    let Some(account_id) = star_permissions::check::site_admin_account_id(pool).await? else {
        return Err(ApiError::Forbidden);
    };
    star_permissions::check::require(
        pool,
        user_id,
        &star_permissions::PermissionContext::Account { account_id },
        "manage_students",
    )
    .await
}

/// Canvas `Submission#user_can_read_grade?`
/// (`app/models/submission.rb:656-663`): a caller with the grading rights on
/// the assignment's context reads the grade first; the submission's own
/// student loses it while `hide_grade_from_student?` holds — the unposted
/// state, which the port models as `posted_at IS NULL` (Canvas' muted
/// assignment / manual post policy); everybody else never reaches the row.
///
/// The official spec pins the observable contract
/// (`spec/apis/v1/submissions_api_spec.rb`, "does not show grades … to
/// students on muted assignments"): the student's own submission answers
/// `score`/`grade` (and `published_score`/`published_grade`) as nil, while
/// the teacher and an unenrolled account admin still read the grade.
fn grade_visible_to_caller(
    caller_holds_grading_right: bool,
    caller_id: i64,
    submission_user_id: i64,
    posted_at: Option<NaiveDateTime>,
) -> bool {
    if caller_holds_grading_right {
        return true;
    }
    if caller_id == submission_user_id {
        return posted_at.is_some();
    }
    false
}

async fn check_enrolled_or_admin(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }

    let row: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments WHERE user_id = $1 AND course_id = $2 LIMIT 1"#,
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;

    Ok(row.is_some())
}

async fn check_teacher_or_admin(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }

    // Canvas grants the course-admin rights through
    // `active_or_pending_by_date` (`app/models/enrollment.rb:1438`), which
    // does not list a concluded enrollment.
    let row: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments
           WHERE user_id = $1 AND course_id = $2 AND role = 'teacher'
             AND workflow_state IN ('active', 'invited')
           LIMIT 1"#,
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;

    Ok(row.is_some())
}

async fn ensure_assignment_in_course(
    pool: &PgPool,
    course_id: i64,
    assignment_id: i64,
) -> Result<(), ApiError> {
    let row: Option<(i32,)> =
        sqlx::query_as(r#"SELECT 1 FROM assignments WHERE id = $1 AND course_id = $2"#)
            .bind(assignment_id)
            .bind(course_id)
            .fetch_optional(pool)
            .await?;

    row.ok_or(ApiError::NotFound)?;
    Ok(())
}

async fn validate_student_ids(
    pool: &PgPool,
    course_id: i64,
    student_ids: &[i64],
) -> Result<(), ApiError> {
    let enrolled: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(DISTINCT user_id) FROM enrollments
        WHERE course_id = $1 AND user_id = ANY($2)
          AND role = 'student' AND workflow_state <> 'deleted'
        "#,
    )
    .bind(course_id)
    .bind(student_ids)
    .fetch_one(pool)
    .await?;

    if enrolled as usize != student_ids.len() {
        return Err(ApiError::BadRequest("unknown student ids".into()));
    }

    Ok(())
}

async fn validate_group_in_course(
    pool: &PgPool,
    course_id: i64,
    group_id: i64,
) -> Result<(), ApiError> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM groups
        WHERE id = $1 AND course_id = $2 AND workflow_state <> 'deleted'
        "#,
    )
    .bind(group_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;

    row.ok_or_else(|| ApiError::BadRequest("group_id is not valid".into()))?;
    Ok(())
}

async fn resolve_and_validate_target(
    pool: &PgPool,
    course_id: i64,
    student_ids: Option<Vec<i64>>,
    group_id: Option<i64>,
    course_section_id: Option<i64>,
) -> Result<OverrideTarget, ApiError> {
    let target = resolve_override_target(student_ids, group_id, course_section_id)?;

    match &target {
        OverrideTarget::Adhoc(ids) => validate_student_ids(pool, course_id, ids).await?,
        OverrideTarget::Group(id) => validate_group_in_course(pool, course_id, *id).await?,
        // Sections belong to the courses/terms workstream; there is no base
        // table to validate against yet, so only reject impossible ids.
        OverrideTarget::Section(id) if *id <= 0 => {
            return Err(ApiError::BadRequest(
                "course_section_id is not valid".into(),
            ))
        }
        OverrideTarget::Section(_) => {}
    }

    Ok(target)
}

async fn fetch_override(pool: &PgPool, override_id: i64) -> Result<AssignmentOverride, ApiError> {
    let row: Option<AssignmentOverride> = sqlx::query_as(
        r#"
        SELECT id, assignment_id, title, due_at, unlock_at, lock_at,
               student_ids, course_section_id, group_id, workflow_state
        FROM assignment_overrides
        WHERE id = $1 AND workflow_state <> 'deleted'
        "#,
    )
    .bind(override_id)
    .fetch_optional(pool)
    .await?;

    row.ok_or(ApiError::NotFound)
}

async fn course_id_for_assignment(pool: &PgPool, assignment_id: i64) -> Result<i64, ApiError> {
    let row: Option<(i64,)> = sqlx::query_as(r#"SELECT course_id FROM assignments WHERE id = $1"#)
        .bind(assignment_id)
        .fetch_optional(pool)
        .await?;

    Ok(row.ok_or(ApiError::NotFound)?.0)
}

async fn require_override_access(
    pool: &PgPool,
    override_id: i64,
    auth: &AuthUser,
    write: bool,
) -> Result<AssignmentOverride, ApiError> {
    let existing = fetch_override(pool, override_id).await?;
    let course_id = course_id_for_assignment(pool, existing.assignment_id).await?;

    let allowed = if write {
        check_teacher_or_admin(pool, auth.id, course_id, auth).await?
    } else {
        check_enrolled_or_admin(pool, auth.id, course_id, auth).await?
    };

    if !allowed {
        return Err(ApiError::Forbidden);
    }

    Ok(existing)
}

async fn ensure_override_in_assignment(
    pool: &PgPool,
    assignment_id: i64,
    override_id: i64,
) -> Result<(), ApiError> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM assignment_overrides
        WHERE id = $1 AND assignment_id = $2 AND workflow_state <> 'deleted'
        "#,
    )
    .bind(override_id)
    .bind(assignment_id)
    .fetch_optional(pool)
    .await?;

    row.ok_or(ApiError::NotFound)?;
    Ok(())
}

/// Canvas defaults a missing or blank override title to "No Title".
fn normalize_override_title(title: Option<String>) -> String {
    title
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "No Title".to_string())
}

async fn ensure_user_in_course(
    pool: &PgPool,
    course_id: i64,
    user_id: i64,
) -> Result<(), ApiError> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM enrollments
        WHERE course_id = $1 AND user_id = $2 AND workflow_state <> 'deleted'
        LIMIT 1
        "#,
    )
    .bind(course_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;

    row.ok_or(ApiError::NotFound)?;
    Ok(())
}

async fn ensure_student_in_course(
    pool: &PgPool,
    course_id: i64,
    user_id: i64,
) -> Result<(), ApiError> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM enrollments
        WHERE course_id = $1 AND user_id = $2 AND role = 'student'
          AND workflow_state <> 'deleted'
        LIMIT 1
        "#,
    )
    .bind(course_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;

    row.ok_or(ApiError::NotFound)?;
    Ok(())
}

async fn ensure_section_user(pool: &PgPool, section_id: i64, user_id: i64) -> Result<(), ApiError> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM enrollments
        WHERE course_section_id = $1 AND user_id = $2 AND workflow_state <> 'deleted'
        LIMIT 1
        "#,
    )
    .bind(section_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;

    row.ok_or(ApiError::NotFound)?;
    Ok(())
}

/// Canvas truthy query/body values (`true`, `1`, `yes`, `on`).
fn parse_bool(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Minimal percent-decoding for raw query/body components (same approach as
/// star-calendar's `context_codes[]` parsing: no new dependency).
fn decode_query_component(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let high = (bytes[index + 1] as char).to_digit(16);
                let low = (bytes[index + 2] as char).to_digit(16);
                match (high, low) {
                    (Some(high), Some(low)) => {
                        decoded.push((high * 16 + low) as u8);
                        index += 3;
                    }
                    _ => {
                        decoded.push(b'%');
                        index += 1;
                    }
                }
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Parse the `students/submissions` query string, accepting Canvas array
/// spellings (`student_ids[]=1&student_ids[]=2` or `student_ids=1,2`).
fn parse_student_submissions_query(
    raw_query: Option<&str>,
) -> Result<StudentSubmissionsQuery, ApiError> {
    let mut query = StudentSubmissionsQuery::default();
    let Some(raw_query) = raw_query else {
        return Ok(query);
    };

    for pair in raw_query.split('&') {
        let Some((raw_key, raw_value)) = pair.split_once('=') else {
            continue;
        };
        let key = decode_query_component(raw_key).to_ascii_lowercase();
        let key = key.strip_suffix("[]").unwrap_or(key.as_str()).to_string();
        let value = decode_query_component(raw_value);

        match key.as_str() {
            "student_ids" => query.student_ids.extend(
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .map(str::to_string),
            ),
            "assignment_ids" => {
                for part in value.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                    let id = part
                        .parse::<i64>()
                        .map_err(|_| ApiError::BadRequest("invalid assignment_ids".into()))?;
                    query.assignment_ids.push(id);
                }
            }
            "grouped" => query.grouped = parse_bool(&value),
            "include" => {
                if value == "provisional_grades" {
                    query.include_provisional_grades = true;
                }
            }
            "workflow_state" => query.workflow_state = Some(value).filter(|v| !v.is_empty()),
            "submitted_since" => query.submitted_since = Some(value).filter(|v| !v.is_empty()),
            "graded_since" => query.graded_since = Some(value).filter(|v| !v.is_empty()),
            "order" => query.order = Some(value).filter(|v| !v.is_empty()),
            "order_direction" => query.order_direction = Some(value).filter(|v| !v.is_empty()),
            _ => {}
        }
    }

    query.assignment_ids.sort_unstable();
    query.assignment_ids.dedup();
    Ok(query)
}

/// Parse a Canvas ISO8601 `submitted_since` / `graded_since` filter.
fn parse_since(value: Option<&str>, field: &str) -> Result<Option<DateTime<Utc>>, ApiError> {
    let Some(value) = value else {
        return Ok(None);
    };
    DateTime::parse_from_rfc3339(value)
        .map(|parsed| Some(parsed.with_timezone(&Utc)))
        .map_err(|_| ApiError::BadRequest(format!("Invalid datetime for {field}")))
}

async fn ensure_visible_students(
    pool: &PgPool,
    course_id: i64,
    ids: &[i64],
) -> Result<(), ApiError> {
    let visible: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(DISTINCT user_id) FROM enrollments
        WHERE course_id = $1 AND user_id = ANY($2)
          AND role = 'student' AND workflow_state <> 'deleted'
        "#,
    )
    .bind(course_id)
    .bind(ids)
    .fetch_one(pool)
    .await?;

    if visible as usize != ids.len() {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

async fn resolve_requested_student_ids(
    pool: &PgPool,
    course_id: i64,
    auth: &AuthUser,
    can_view_all: bool,
    requested: &[String],
) -> Result<Vec<i64>, ApiError> {
    if requested.is_empty() {
        // Canvas falls back to the caller's own id
        // (`app/controllers/submissions_api_controller.rb:389`) and, for a
        // caller who may view all grades, refuses the request when that id
        // is not one of the visible students (line 400).
        let ids = vec![auth.id];
        if can_view_all {
            ensure_visible_students(pool, course_id, &ids).await?;
        }
        return Ok(ids);
    }

    if requested.iter().any(|id| id.eq_ignore_ascii_case("all")) {
        if !can_view_all {
            return Ok(vec![auth.id]);
        }
        let ids: Vec<i64> = sqlx::query_scalar(
            r#"
            SELECT DISTINCT user_id FROM enrollments
            WHERE course_id = $1 AND role = 'student' AND workflow_state <> 'deleted'
            ORDER BY user_id
            "#,
        )
        .bind(course_id)
        .fetch_all(pool)
        .await?;
        return Ok(ids);
    }

    let mut ids = Vec::with_capacity(requested.len());
    for token in requested {
        let id = token
            .parse::<i64>()
            .map_err(|_| ApiError::BadRequest("invalid student_ids".into()))?;
        ids.push(id);
    }
    ids.sort_unstable();
    ids.dedup();

    if !can_view_all {
        if ids.iter().any(|id| *id != auth.id) {
            return Err(ApiError::Forbidden);
        }
        return Ok(ids);
    }

    let visible: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(DISTINCT user_id) FROM enrollments
        WHERE course_id = $1 AND user_id = ANY($2)
          AND role = 'student' AND workflow_state <> 'deleted'
        "#,
    )
    .bind(course_id)
    .bind(&ids)
    .fetch_one(pool)
    .await?;

    if visible as usize != ids.len() {
        return Err(ApiError::Forbidden);
    }

    Ok(ids)
}

async fn resolve_requested_assignment_ids(
    pool: &PgPool,
    course_id: i64,
    requested: &[i64],
) -> Result<Vec<i64>, ApiError> {
    if requested.is_empty() {
        let ids: Vec<i64> =
            sqlx::query_scalar(r#"SELECT id FROM assignments WHERE course_id = $1 ORDER BY id"#)
                .bind(course_id)
                .fetch_all(pool)
                .await?;
        return Ok(ids);
    }

    let found: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM assignments WHERE course_id = $1 AND id = ANY($2)"#,
    )
    .bind(course_id)
    .bind(requested)
    .fetch_one(pool)
    .await?;

    if found as usize != requested.len() {
        return Err(ApiError::Forbidden);
    }

    Ok(requested.to_vec())
}

async fn load_submission_attachments(
    pool: &PgPool,
    submission_ids: &[i64],
) -> Result<HashMap<i64, Vec<SubmissionAttachment>>, ApiError> {
    let mut attachments: HashMap<i64, Vec<SubmissionAttachment>> = HashMap::new();
    if submission_ids.is_empty() {
        return Ok(attachments);
    }

    let rows: Vec<SubmissionAttachmentRow> = sqlx::query_as(
        r#"
        SELECT submission_id, id, filename, display_name, content_type, size,
               created_at, updated_at
        FROM submission_files
        WHERE submission_id = ANY($1)
        ORDER BY id ASC
        "#,
    )
    .bind(submission_ids)
    .fetch_all(pool)
    .await?;

    for row in rows {
        attachments
            .entry(row.submission_id)
            .or_default()
            .push(row.attachment);
    }

    Ok(attachments)
}

/// Interpret a Canvas grade value: numbers and numeric strings are scores,
/// null/blank clears the grade. Letter grades need a grading scheme and are
/// rejected here (star-lms stores points only).
fn parse_grade_value(value: &serde_json::Value) -> Result<Option<f64>, ApiError> {
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Number(number) => number
            .as_f64()
            .map(Some)
            .ok_or_else(|| ApiError::BadRequest("invalid grade".into())),
        serde_json::Value::String(text) if text.trim().is_empty() => Ok(None),
        serde_json::Value::String(text) => text
            .trim()
            .parse::<f64>()
            .map(Some)
            .map_err(|_| ApiError::BadRequest("invalid grade".into())),
        _ => Err(ApiError::BadRequest("invalid grade".into())),
    }
}

/// Canvas' `Submission#missing?` for a submission that does not exist yet
/// (`app/models/submission.rb:2825-2834`).
///
/// The student has not submitted, so the submission is missing only when the
/// assignment is past due and expects a submission
/// (`app/models/abstract_assignment.rb:3646`).
async fn unsubmitted_is_missing(pool: &PgPool, assignment_id: i64) -> Result<bool, ApiError> {
    let row: Option<(Option<DateTime<Utc>>, Option<String>)> =
        sqlx::query_as("SELECT due_at, submission_types FROM assignments WHERE id = $1")
            .bind(assignment_id)
            .fetch_optional(pool)
            .await?;
    let Some((due_at, submission_types)) = row else {
        return Ok(false);
    };
    let Some(due_at) = due_at else {
        return Ok(false);
    };
    if due_at > Utc::now() {
        return Ok(false);
    }
    let Some(submission_types) = submission_types else {
        return Ok(false);
    };
    if submission_types.is_empty() {
        return Ok(false);
    }
    Ok(!matches!(
        submission_types.as_str(),
        "on_paper" | "external_tool" | "none" | "not_graded" | "wiki_page"
    ))
}

/// What Canvas' `submissions_api#update` action writes
/// (`app/controllers/submissions_api_controller.rb:911-950`).
///
/// The action reads `submission[posted_grade]` and `submission[excuse]`. A
/// request that carries neither writes nothing at all: it only has to hold
/// the `:comment` right (`app/models/submission.rb:599`, `:613`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum SubmissionGrade {
    /// No grade in the request: Canvas writes nothing.
    Nothing,
    /// `submission[posted_grade]`: the score to store.
    Score(f64),
    /// `submission[posted_grade]` was blank: the stored grade is cleared.
    Clear,
    /// `submission[excuse]`: the submission is excused.
    Excuse,
}

/// What a `submissions_api#update` request asks for.
///
/// Canvas reads the grade out of the body and then, separately, the status
/// keys (`canvas-src/app/controllers/submissions_api_controller.rb:910-928`).
/// The status is applied AFTER the grade, and it applies on its own too: a
/// request that carries only a status still writes it (`:963-996`).
struct SubmissionUpdate {
    grade: SubmissionGrade,
    /// `submission[late_policy_status]` — three-state, the way the parameter
    /// itself is: absent (the key is not in the request, nothing is written),
    /// present and null (the status is cleared), present and a value (the
    /// status is stored).
    ///
    /// Canvas reads the key only when it is there
    /// (`canvas-src/app/controllers/submissions_api_controller.rb:915-919`).
    late_policy_status: Option<Option<String>>,
    /// `submission[sticker]` — three-state, the way the parameter itself is:
    /// absent (the key is not in the request, nothing is written), present
    /// and null (the sticker is cleared), present and a value (the sticker is
    /// stored).
    ///
    /// Canvas reads the key only when it is there
    /// (`canvas-src/app/controllers/submissions_api_controller.rb:963-964`).
    sticker: Option<Option<String>>,
    /// `submission[custom_grade_status_id]` — the custom grade status a
    /// teacher picked.
    ///
    /// Canvas FINDS the status by id
    /// (`canvas-src/app/controllers/submissions_api_controller.rb:975-977`), so
    /// a NULL id is a 404 there and NOT a "clear": only ABSENT leaves the
    /// status alone.
    custom_grade_status_id: Option<Option<i64>>,
    /// `submission[seconds_late_override]` — the seconds-late a teacher
    /// overrides.
    ///
    /// Canvas writes it only when the submission's late policy status is
    /// "late" and the value is present
    /// (`canvas-src/app/controllers/submissions_api_controller.rb:985-987`),
    /// so a NULL value is not written at all.
    seconds_late_override: Option<Option<i64>>,
}

/// Read the grade out of a `submissions_api#update` body.
///
/// Canvas reads `params[:submission][:posted_grade]` and
/// `params[:submission][:excuse]` (`:911-916`). A null posted_grade is no
/// grade at all, so nothing is written (`:947`).
fn resolve_submission_update(payload: &serde_json::Value) -> Result<SubmissionUpdate, ApiError> {
    let Some(inner) = payload
        .get("submission")
        .and_then(|value| value.as_object())
    else {
        return Ok(SubmissionUpdate {
            grade: SubmissionGrade::Nothing,
            late_policy_status: None,
            sticker: None,
            custom_grade_status_id: None,
            seconds_late_override: None,
        });
    };

    // Canvas reads `late_policy_status` when the key is there
    // (`canvas-src/app/controllers/submissions_api_controller.rb:915-919`),
    // and applies it after the grade.
    let late_policy_status = match inner.get("late_policy_status") {
        None => None,
        Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::String(text)) => Some(Some(text.clone())),
        Some(_) => return Err(ApiError::BadRequest("invalid late_policy_status".into())),
    };

    // Canvas reads `sticker` when the key is there
    // (`canvas-src/app/controllers/submissions_api_controller.rb:963-964`),
    // and a sticker is a string.
    let sticker = match inner.get("sticker") {
        None => None,
        Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::String(text)) => Some(Some(text.clone())),
        Some(serde_json::Value::Number(number)) => Some(Some(number.to_string())),
        Some(_) => return Err(ApiError::BadRequest("invalid sticker".into())),
    };

    // Canvas FINDS the custom grade status by id
    // (`canvas-src/app/controllers/submissions_api_controller.rb:975-977`),
    // so a NULL id is not found either.
    let custom_grade_status_id = match inner.get("custom_grade_status_id") {
        None => None,
        Some(serde_json::Value::Null) => Some(None),
        Some(value) => Some(Some(json_id(value).ok_or_else(|| {
            ApiError::BadRequest("invalid custom_grade_status_id".into())
        })?)),
    };

    let seconds_late_override = match inner.get("seconds_late_override") {
        None => None,
        Some(serde_json::Value::Null) => Some(None),
        Some(value) => Some(Some(json_id(value).ok_or_else(|| {
            ApiError::BadRequest("invalid seconds_late_override".into())
        })?)),
    };

    if inner
        .get("excuse")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
    {
        return Ok(SubmissionUpdate {
            grade: SubmissionGrade::Excuse,
            late_policy_status,
            sticker,
            custom_grade_status_id,
            seconds_late_override,
        });
    }

    // Canvas reads `posted_grade` and nothing else out of the parameter
    // (`app/controllers/submissions_api_controller.rb:910-911`): a
    // `submission[grade]` or `submission[score]` is not a grade request, and
    // the port must not write one where Canvas writes none.
    let grade = if let Some(value) = inner.get("posted_grade") {
        if value.is_null() {
            SubmissionGrade::Nothing
        } else {
            match parse_grade_value(value)? {
                Some(score) => SubmissionGrade::Score(score),
                None => SubmissionGrade::Clear,
            }
        }
    } else {
        SubmissionGrade::Nothing
    };

    Ok(SubmissionUpdate {
        grade,
        late_policy_status,
        sticker,
        custom_grade_status_id,
        seconds_late_override,
    })
}

/// The text Canvas stores in `submissions.grade` for a points grade.
///
/// `score_to_grade` returns the score as a string and drops a whole
/// fraction (`app/models/abstract_assignment.rb:1793-1832`), so 88.0 is
/// stored as "88" and 87.5 as "87.5".
fn score_text(score: f64) -> String {
    format!("{score}")
}

/// Canvas `AbstractAssignment#post_manually?`
/// (`app/models/abstract_assignment.rb:4335-4340`): the assignment's OWN post
/// policy wins, and the course's default policy is the fallback
/// (`effective_post_policy` is `post_policy || course.default_post_policy`).
///
/// The policy is a row of the `post_policies` table (migration 0225), and
/// Canvas creates one for every assignment
/// (`app/models/abstract_assignment.rb:4646-4655`).
async fn assignment_posts_manually(
    pool: &PgPool,
    assignment_id: i64,
    course_id: i64,
) -> Result<bool, ApiError> {
    let row: Option<(bool,)> = sqlx::query_as(
        r#"
        SELECT post_manually
        FROM post_policies
        WHERE assignment_id = $1 OR (course_id = $2 AND assignment_id IS NULL)
        ORDER BY CASE WHEN assignment_id = $1 THEN 0 ELSE 1 END
        LIMIT 1
        "#,
    )
    .bind(assignment_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|(manually,)| manually).unwrap_or(false))
}

/// Write the grade, the way Canvas' `save_grade_to_submission` writes it
/// (`app/models/abstract_assignment.rb:2503-2585`).
///
/// * a score stores the score, its text form as the grade, the grader and
///   the graded timestamp, and moves the submission to `graded`;
/// * grading always writes `excused = false`, because the setter turns a
///   falsey value into false (`app/models/submission.rb:2996-3003`);
/// * an excuse stores `excused = true` and clears the score and the grade;
/// * `posted_at` is written ONLY when the assignment does not post by hand:
///   Canvas sets it `unless submission.posted_at.present? || post_manually?`
///   (`app/models/abstract_assignment.rb:2549-2550`), so a manually posted
///   assignment keeps the grade away from the student until it is posted.
///
/// Canvas creates the submission when it is not there
/// (`find_or_create_submission`, `app/models/abstract_assignment.rb:2591`),
/// so the write is an upsert on `(assignment_id, user_id)` — the unique index
/// Canvas' own schema carries
/// (`canvas-src/db/migrate/20101210192618_init_canvas_db.rb:4905`).
async fn write_grade(
    pool: &PgPool,
    course_id: i64,
    assignment_id: i64,
    user_id: i64,
    grader_id: i64,
    grade: SubmissionGrade,
    posts_manually: bool,
) -> Result<(), ApiError> {
    match grade {
        SubmissionGrade::Nothing => {}
        SubmissionGrade::Score(score) => {
            sqlx::query(
                r#"
                INSERT INTO submissions
                    (assignment_id, user_id, score, grade, excused, graded_at,
                     posted_at, grader_id, workflow_state)
                VALUES ($1, $2, $3, $4, false, now(),
                        CASE WHEN $5::boolean THEN NULL ELSE now() END, $6, 'graded')
                ON CONFLICT (assignment_id, user_id) DO UPDATE
                SET score = EXCLUDED.score,
                    grade = EXCLUDED.grade,
                    excused = false,
                    graded_at = now(),
                    posted_at = CASE WHEN $5::boolean THEN submissions.posted_at
                                     ELSE COALESCE(submissions.posted_at, now()) END,
                    grader_id = EXCLUDED.grader_id,
                    workflow_state = 'graded',
                    updated_at = now()
                "#,
            )
            .bind(assignment_id)
            .bind(user_id)
            .bind(score)
            .bind(score_text(score))
            .bind(posts_manually)
            .bind(grader_id)
            .execute(pool)
            .await?;
        }
        SubmissionGrade::Clear => {
            sqlx::query(
                r#"
                INSERT INTO submissions
                    (assignment_id, user_id, score, grade, excused, grader_id)
                VALUES ($1, $2, NULL, NULL, false, $3)
                ON CONFLICT (assignment_id, user_id) DO UPDATE
                SET score = NULL,
                    grade = NULL,
                    excused = false,
                    grader_id = EXCLUDED.grader_id,
                    updated_at = now()
                "#,
            )
            .bind(assignment_id)
            .bind(user_id)
            .bind(grader_id)
            .execute(pool)
            .await?;
        }
        SubmissionGrade::Excuse => {
            sqlx::query(
                r#"
                INSERT INTO submissions
                    (assignment_id, user_id, score, grade, excused, graded_at,
                     posted_at, grader_id, workflow_state)
                VALUES ($1, $2, NULL, NULL, true, now(),
                        CASE WHEN $3::boolean THEN NULL ELSE now() END, $4, 'graded')
                ON CONFLICT (assignment_id, user_id) DO UPDATE
                SET score = NULL,
                    grade = NULL,
                    excused = true,
                    graded_at = now(),
                    posted_at = CASE WHEN $3::boolean THEN submissions.posted_at
                                     ELSE COALESCE(submissions.posted_at, now()) END,
                    grader_id = EXCLUDED.grader_id,
                    workflow_state = 'graded',
                    updated_at = now()
                "#,
            )
            .bind(assignment_id)
            .bind(user_id)
            .bind(posts_manually)
            .bind(grader_id)
            .execute(pool)
            .await?;
        }
    }
    Ok(())
}

/// Apply a submission update to the row, the way Canvas' `grade_student`
/// does (`app/models/abstract_assignment.rb:2503-2585`).
async fn write_submission_update(
    pool: &PgPool,
    assignment_id: i64,
    user_id: i64,
    grader_id: i64,
    update: SubmissionUpdate,
    course_id: i64,
) -> Result<(), ApiError> {
    let posts_manually = assignment_posts_manually(pool, assignment_id, course_id).await?;
    write_grade(
        pool,
        assignment_id,
        user_id,
        grader_id,
        update.grade,
        posts_manually,
    )
    .await?;

    // Canvas applies the status keys AFTER the grade
    // (`canvas-src/app/controllers/submissions_api_controller.rb:963-996`),
    // and the block runs when one of `late_policy_status`,
    // `seconds_late_override` or `custom_grade_status_id` is in the request,
    // OR when `sticker` is (`:963-964`).
    //
    // Canvas' rules, as the port implements them:
    //
    // * `custom_grade_status_id` WINS over `late_policy_status`: Canvas finds
    //   the status in the context's account and writes it in an `if/elsif`
    //   (`:975-984`), so a request that carries both writes ONLY the custom
    //   status.
    // * a `custom_grade_status_id` that is not one of the course's root
    //   account's ACTIVE statuses is a 404 (`:975-977`), and so is a NULL
    //   one, because Canvas FINDS the status by id.
    // * `seconds_late_override` is written only when the submission's late
    //   policy status is "late" AFTER the branch above, and the value is
    //   present (`:985-987`).
    // * `sticker` is written on its own (`:988`), and a status key also
    //   sets the grader (`:989`).
    let late_policy_status_present = update.late_policy_status.is_some();
    let late_policy_status_value = update.late_policy_status.clone().flatten();
    let sticker_present = update.sticker.is_some();
    let sticker_value = update.sticker.clone().flatten();
    let custom_status_present = update.custom_grade_status_id.is_some();
    let seconds_late_override_present = update.seconds_late_override.is_some();

    let custom_status_id = match update.custom_grade_status_id {
        None => None,
        Some(status_id) => {
            let status_id = status_id.ok_or(ApiError::NotFound)?;
            if !custom_grade_status_is_the_courses(pool, status_id, course_id).await? {
                return Err(ApiError::NotFound);
            }
            Some(status_id)
        }
    };

    let status_key_present =
        late_policy_status_present || custom_status_present || seconds_late_override_present;
    if !status_key_present && !sticker_present {
        return Ok(());
    }

    // The late policy status the submission CARRIES after the branch above:
    // the new one when it is written, the one the row has otherwise.
    let current_late_policy_status: Option<String> = sqlx::query_scalar(
        "SELECT late_policy_status FROM submissions WHERE assignment_id = $1 AND user_id = $2",
    )
    .bind(assignment_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?
    .flatten();
    let effective_late_policy_status = if custom_status_id.is_none() {
        match late_policy_status_value.clone() {
            Some(value) => Some(value),
            None => current_late_policy_status,
        }
    } else {
        current_late_policy_status
    };

    // Canvas writes the seconds-late override only when the submission is
    // late and the value is present
    // (`canvas-src/app/controllers/submissions_api_controller.rb:985-987`).
    let seconds_late_override = match update.seconds_late_override.flatten() {
        Some(value) if effective_late_policy_status.as_deref() == Some("late") => Some(value),
        _ => None,
    };

    sqlx::query(
        r#"
        UPDATE submissions
        SET late_policy_status = CASE WHEN $5 THEN $4 ELSE late_policy_status END,
            custom_grade_status_id = CASE WHEN $7 THEN $6 ELSE custom_grade_status_id END,
            seconds_late_override = CASE WHEN $9 THEN $8 ELSE seconds_late_override END,
            sticker = CASE WHEN $11 THEN $10 ELSE sticker END,
            grader_id = CASE WHEN $3 THEN $12 ELSE grader_id END,
            updated_at = now()
        WHERE assignment_id = $1 AND user_id = $2
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    // A status key sets the grader (`canvas-src/app/controllers/submissions_api_controller.rb:989`);
    // the sticker alone does not.
    .bind(status_key_present)
    // `Some(None)` clears the status and `Some(Some(v))` stores it; the
    // outer `None` never reaches here, so a status that was not in the
    // request is not written at all.
    .bind(late_policy_status_value)
    .bind(late_policy_status_present && custom_status_id.is_none())
    .bind(custom_status_id)
    .bind(custom_status_id.is_some())
    .bind(seconds_late_override)
    .bind(seconds_late_override.is_some())
    .bind(sticker_value)
    .bind(sticker_present)
    .bind(grader_id)
    .execute(pool)
    .await?;

    Ok(())
}

/// Whether a custom grade status is one of the course's root account's
/// ACTIVE statuses.
///
/// Canvas' `Course#custom_grade_statuses` is
/// `has_many :custom_grade_statuses, -> { active }, through: :root_account`
/// (`canvas-src/app/models/course.rb:283`), and the update action FINDS the
/// status in that scope
/// (`canvas-src/app/controllers/submissions_api_controller.rb:975-977`), so a
/// status that is deleted, or that belongs to another account, is not found
/// — a 404.
///
/// The root account is Canvas' own: an account whose `root_account_id` is 0
/// IS the root (`canvas-src/app/models/account.rb:854-872`), and otherwise
/// the root is the account its `root_account_id` names.
async fn custom_grade_status_is_the_courses(
    pool: &PgPool,
    status_id: i64,
    course_id: i64,
) -> Result<bool, ApiError> {
    let found: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1
          FROM custom_grade_statuses status
          JOIN accounts course_account
            ON course_account.id = (SELECT c.account_id FROM courses c WHERE c.id = $2)
         WHERE status.id = $1
           AND status.workflow_state = 'active'
           AND status.root_account_id = COALESCE(
                 (SELECT root.id FROM accounts root WHERE root.id = course_account.root_account_id),
                 course_account.id)
        "#,
    )
    .bind(status_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;
    Ok(found.is_some())
}

/// Canvas' `submissions_api#update` answer
/// (`app/controllers/submissions_api_controller.rb:1046-1094`).
///
/// The body is the submission, then `submission_comments` (the action always
/// asks for them, line 1045), then `all_submissions` — the same submission
/// rendered again without the comments (line 1078).
async fn render_submission_update(
    state: &AppState,
    course_id: i64,
    assignment_id: i64,
    user_id: i64,
    base_url: &str,
    caller_id: i64,
    caller_holds_grading_right: bool,
) -> Result<SubmissionJson, ApiError> {
    let row: Option<SubmissionRow> = sqlx::query_as(&format!(
        "{SUBMISSION_SELECT} WHERE s.assignment_id = $1 AND s.user_id = $2"
    ))
    .bind(assignment_id)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?;

    let Some(row) = row else {
        return Err(ApiError::NotFound);
    };

    let (submission_user_id, posted_at) = (row.user_id, row.posted_at);
    let mut attachments = load_submission_attachments(&state.db, &[row.id])
        .await
        .unwrap_or_default();
    let files = attachments.remove(&row.id).unwrap_or_default();
    let submission_id = row.id;
    let mut entry = SubmissionJson::from_row(row, course_id, files, base_url);

    // Canvas renders the answer through the same serializer, so a student
    // who only commented does not learn an unposted grade from the update
    // answer either (`Submission#user_can_read_grade?`).
    let can_read_grade = grade_visible_to_caller(
        caller_holds_grading_right,
        caller_id,
        submission_user_id,
        posted_at,
    );
    if !can_read_grade {
        entry.hide_unread_grade();
    }

    // `all_submissions` carries the submission again, without the comments:
    // the action deletes `submission_comments` from the include list before
    // it renders them (`:1078`).
    let mut all = entry.clone();
    all.submission_comments = None;

    // The action's own include list is `submission_comments`
    // (`app/controllers/submissions_api_controller.rb:1046`).
    let caller = CommentCaller {
        can_read_grade,
        is_course_student: is_course_student(&state.db, course_id, caller_id).await?,
    };
    entry.submission_comments = Some(
        submission_comments_json(&state.db, submission_id, base_url, Some(course_id), caller)
            .await?,
    );
    entry.all_submissions = vec![all];
    Ok(entry)
}

/// Extract a single id from a JSON number or numeric string.
fn json_id(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(number) => number.as_i64(),
        serde_json::Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// Parse `submissionIds[]` from a JSON or form-encoded
/// `bulk_mark_read` body (Canvas sends both shapes).
fn parse_submission_id_list(body: &[u8]) -> Result<Vec<i64>, ApiError> {
    if body.is_empty() {
        return Ok(Vec::new());
    }

    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(body) {
        let Some(object) = json.as_object() else {
            return Ok(Vec::new());
        };
        for key in ["submissionIds", "submission_ids"] {
            if let Some(value) = object.get(key) {
                let items: Vec<&serde_json::Value> = match value {
                    serde_json::Value::Array(items) => items.iter().collect(),
                    other => vec![other],
                };
                return Ok(items.into_iter().filter_map(json_id).collect());
            }
        }
        return Ok(Vec::new());
    }

    let body = String::from_utf8_lossy(body);
    let mut ids = Vec::new();
    for pair in body.split('&') {
        let Some((raw_key, raw_value)) = pair.split_once('=') else {
            continue;
        };
        let key = decode_query_component(raw_key).to_ascii_lowercase();
        let key = key.strip_suffix("[]").unwrap_or(key.as_str()).to_string();
        if key != "submissionids" && key != "submission_ids" {
            continue;
        }
        for part in decode_query_component(raw_value).split(',') {
            if let Ok(id) = part.trim().parse::<i64>() {
                ids.push(id);
            }
        }
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

// ---------------------------------------------------------------------------
// Grade computation (pure functions — unit tested)
// ---------------------------------------------------------------------------

/// Compute the current grade percentage from scored submissions.
///
/// Formula: sum(scores) / sum(points_possible) * 100.0
/// Only includes assignments that have a graded submission (score IS NOT NULL).
/// Returns None if no graded submissions exist.
pub fn compute_grade_percent(scores: &[f64], points_possible: &[f64]) -> Option<f64> {
    let mut sum_score = 0.0;
    let mut sum_possible = 0.0;

    for (&score, &possible) in scores.iter().zip(points_possible.iter()) {
        // Only include graded assignments (score is not NaN/default)
        if score >= 0.0 && possible > 0.0 {
            sum_score += score;
            sum_possible += possible;
        }
    }

    if sum_possible > 0.0 {
        Some((sum_score / sum_possible) * 100.0)
    } else {
        None
    }
}

/// Compute grade from assignment records and submission records.
/// Returns (scores, points_possible) arrays aligned with assignments.
pub fn grade_arrays_from_submissions(
    assignments: &[Assignment],
    submissions: &[Submission],
) -> (Vec<f64>, Vec<f64>) {
    let mut scores = Vec::with_capacity(assignments.len());
    let mut points_possible = Vec::with_capacity(assignments.len());

    for a in assignments {
        let pts = a.points_possible;
        // Find submission for this assignment (if any)
        let score = submissions
            .iter()
            .find(|s| s.assignment_id == a.id)
            .and_then(|s| s.score);
        points_possible.push(pts);
        scores.push(score.unwrap_or(-1.0)); // -1 sentinel for ungraded
    }

    (scores, points_possible)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn list_course_assignments(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<Assignment>>, ApiError> {
    // Check enrolled or admin
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let rows: Vec<Assignment> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, description, points_possible::float8, due_at, created_at, updated_at
        FROM assignments
        WHERE course_id = $1
        ORDER BY created_at ASC
        "#,
    )
    .bind(course_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(rows))
}

async fn create_assignment(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<CreateAssignment>,
) -> Result<(StatusCode, Json<Assignment>), ApiError> {
    // Canvas `AssignmentsApiController#create` -> `manage_assignments_add`
    // (`app/controllers/assignments_api_controller.rb:872`).
    require_course_permission(&state.db, auth.id, course_id, "manage_assignments_add").await?;

    if payload.title.trim().is_empty() {
        return Err(ApiError::Validation("title is required".into()));
    }

    // Validate points_possible >= 0 if provided
    if let Some(pp) = payload.points_possible {
        if pp < 0.0 {
            return Err(ApiError::Validation("points_possible must be >= 0".into()));
        }
    }

    let row: Assignment = sqlx::query_as(
        r#"
        INSERT INTO assignments (course_id, title, description, points_possible, due_at)
        VALUES ($1, $2, $3, COALESCE($4, 0), $5)
        RETURNING id, course_id, title, description, points_possible::float8, due_at, created_at, updated_at
        "#,
    )
    .bind(course_id)
    .bind(&payload.title)
    .bind(&payload.description)
    .bind(payload.points_possible)
    .bind(payload.due_at)
    .fetch_one(&state.db)
    .await?;

    Ok((StatusCode::CREATED, Json(row)))
}

async fn get_assignment(
    State(state): State<AppState>,
    Path(assignment_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Assignment>, ApiError> {
    // Fetch assignment to get course_id
    let row: Option<Assignment> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, description, points_possible::float8, due_at, created_at, updated_at
        FROM assignments WHERE id = $1
        "#,
    )
    .bind(assignment_id)
    .fetch_optional(&state.db)
    .await?;

    let assignment = row.ok_or(ApiError::NotFound)?;

    // Check enrolled or admin
    if !check_enrolled_or_admin(&state.db, auth.id, assignment.course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    Ok(Json(assignment))
}

async fn update_assignment(
    State(state): State<AppState>,
    Path(assignment_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<UpdateAssignment>,
) -> Result<Json<Assignment>, ApiError> {
    // Fetch assignment to get course_id
    let row: Option<Assignment> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, description, points_possible::float8, due_at, created_at, updated_at
        FROM assignments WHERE id = $1
        "#,
    )
    .bind(assignment_id)
    .fetch_optional(&state.db)
    .await?;

    let existing = row.ok_or(ApiError::NotFound)?;

    // Canvas `AssignmentsApiController#update` -> `manage_assignments_edit`
    // (`app/controllers/assignments_api_controller.rb:1758`).
    require_course_permission(
        &state.db,
        auth.id,
        existing.course_id,
        "manage_assignments_edit",
    )
    .await?;

    let title = payload.title.unwrap_or(existing.title);
    let description = payload.description.or(existing.description);
    let points_possible = payload.points_possible.unwrap_or(existing.points_possible);
    let due_at = payload.due_at.or(existing.due_at);

    let updated: Assignment = sqlx::query_as(
        r#"
        UPDATE assignments
        SET title = $2, description = $3, points_possible = $4, due_at = $5, updated_at = now()
        WHERE id = $1
        RETURNING id, course_id, title, description, points_possible::float8, due_at, created_at, updated_at
        "#,
    )
    .bind(assignment_id)
    .bind(&title)
    .bind(&description)
    .bind(points_possible)
    .bind(due_at)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(updated))
}

async fn delete_assignment(
    State(state): State<AppState>,
    Path(assignment_id): Path<i64>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    // Fetch assignment to get course_id
    let row: Option<(i64,)> = sqlx::query_as(r#"SELECT course_id FROM assignments WHERE id = $1"#)
        .bind(assignment_id)
        .fetch_optional(&state.db)
        .await?;

    let course_id = row.ok_or(ApiError::NotFound)?.0;

    // Canvas `AssignmentsApiController#destroy` -> `manage_assignments_delete`.
    require_course_permission(&state.db, auth.id, course_id, "manage_assignments_delete").await?;

    let result = sqlx::query(r#"DELETE FROM assignments WHERE id = $1"#)
        .bind(assignment_id)
        .execute(&state.db)
        .await?;

    if result.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }

    Ok(StatusCode::NO_CONTENT)
}

async fn create_submission(
    State(state): State<AppState>,
    Path(assignment_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<CreateSubmission>,
) -> Result<(StatusCode, Json<Submission>), ApiError> {
    // Only students can submit
    if auth.role != "student" && auth.role != "teacher" && auth.role != "admin" {
        return Err(ApiError::Forbidden);
    }

    // Fetch assignment to get course_id and check enrollment
    let row: Option<(i64,)> = sqlx::query_as(r#"SELECT course_id FROM assignments WHERE id = $1"#)
        .bind(assignment_id)
        .fetch_optional(&state.db)
        .await?;

    let course_id = row.ok_or(ApiError::NotFound)?.0;

    // Check enrolled (students and teachers)
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Upsert: INSERT ... ON CONFLICT UPDATE
    let submission: Submission = sqlx::query_as(
        r#"
        INSERT INTO submissions (assignment_id, user_id, body, submission_type, anonymous_id)
        VALUES ($1, $2, $3, 'online_text_entry', gen_random_uuid()::text)
        ON CONFLICT (assignment_id, user_id) DO UPDATE
        SET body = $3, submission_type = 'online_text_entry', submitted_at = now(),
            anonymous_id = COALESCE(submissions.anonymous_id, gen_random_uuid()::text)
        RETURNING id, assignment_id, user_id, body, score::float8, submitted_at, created_at, updated_at
        "#,
    )
    .bind(assignment_id)
    .bind(auth.id)
    .bind(&payload.body)
    .fetch_one(&state.db)
    .await?;

    Ok((StatusCode::CREATED, Json(submission)))
}

async fn list_submissions(
    State(state): State<AppState>,
    Path(assignment_id): Path<i64>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    // Fetch assignment to get course_id
    let row: Option<(i64,)> = sqlx::query_as(r#"SELECT course_id FROM assignments WHERE id = $1"#)
        .bind(assignment_id)
        .fetch_optional(&state.db)
        .await?;

    let course_id = row.ok_or(ApiError::NotFound)?.0;

    // The flat route is the port's own alias of Canvas' nested index
    // (`/courses/:course_id/assignments/:assignment_id/submissions`) — it
    // answers the same Canvas shape, so the alias and the nested route
    // cannot drift apart.
    course_list_submissions(
        State(state),
        Path((course_id, assignment_id)),
        RawQuery(raw_query),
        headers,
        auth,
    )
    .await
}

// ---------------------------------------------------------------------------
// Canvas submissions API (SubmissionsApiController)
// ---------------------------------------------------------------------------

/// The two shapes Canvas' `for_students` answers.
///
/// The flat list is one body per submission; the grouped list is one entry
/// per student, in Canvas' order
/// (`app/controllers/submissions_api_controller.rb:560`).
enum StudentSubmissionsBody {
    Flat(Vec<SubmissionJson>),
    Grouped(Vec<GroupedStudentSubmissions>),
}

impl StudentSubmissionsBody {
    /// The body as TEXT, in Canvas' key order.
    fn into_response(self) -> Response {
        match self {
            Self::Flat(list) => canvas_json_response(canvas_json(&list)),
            Self::Grouped(list) => canvas_json_response(canvas_json(&list)),
        }
    }
}

/// GET /courses/{courseId}/students/submissions — Canvas `for_students`.
///
/// The body is the TYPED structs, serialized straight to bytes: Canvas writes
/// a submission's keys in the order its `submission_json` builds them
/// (`lib/api/v1/submission.rb:32`) and the replay compares the body as TEXT,
/// while a `serde_json::Value` holds a `serde_json::Map`, which is a
/// `BTreeMap` in this workspace (`migration/Cargo.toml:63` does not turn on
/// the `preserve_order` feature) and therefore comes out SORTED.
async fn list_student_submissions(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    let body =
        student_submissions_body(&state, course_id, raw_query.as_deref(), &headers, &auth).await?;
    Ok(body.into_response())
}

/// The `for_students` body, in the shape the caller asked for.
async fn student_submissions_body(
    state: &AppState,
    course_id: i64,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    auth: &AuthUser,
) -> Result<StudentSubmissionsBody, ApiError> {
    let base_url = request_base_url(headers);
    // Canvas `for_students`
    // (`app/controllers/submissions_api_controller.rb:384`) answers with the
    // caller's own submissions when they hold `read_grades`, and with 403
    // when they hold neither `manage_grades`/`view_all_grades` nor
    // `read_grades` (line 413). `read_grades` is not one of the permissions
    // that apply to concluded enrollments
    // (`config/initializers/permissions_registry.rb`), so a concluded
    // enrollment loses it.
    // `manage_grades` or `view_all_grades` on the course
    // (`app/controllers/submissions_api_controller.rb:392`).
    let can_view_all = star_permissions::check::require_any(
        &state.db,
        auth.id,
        &star_permissions::PermissionContext::Course { course_id },
        &["manage_grades", "view_all_grades"],
    )
    .await
    .is_ok();
    let can_read_grades = check_can_read_grades(&state.db, auth.id, course_id).await?;
    if !can_view_all && !can_read_grades {
        return Err(ApiError::Forbidden);
    }

    let query = parse_student_submissions_query(raw_query)?;
    let student_ids =
        resolve_requested_student_ids(&state.db, course_id, auth, can_view_all, &query.student_ids)
            .await?;
    if student_ids.len() > MAX_STUDENTS_PER_REQUEST {
        return Err(ApiError::BadRequest("too many students".into()));
    }
    let assignment_ids =
        resolve_requested_assignment_ids(&state.db, course_id, &query.assignment_ids).await?;

    let submitted_since = parse_since(query.submitted_since.as_deref(), "submitted_since")?;
    let graded_since = parse_since(query.graded_since.as_deref(), "graded_since")?;

    // Canvas: order=graded_at else id; descending sorts nulls last.
    let order_direction = if query
        .order_direction
        .as_deref()
        .is_some_and(|direction| direction.eq_ignore_ascii_case("descending"))
    {
        "DESC NULLS LAST"
    } else {
        "ASC"
    };
    let order_by = match query.order.as_deref() {
        Some("graded_at") => format!("s.graded_at {order_direction}, s.id {order_direction}"),
        _ => format!("s.id {order_direction}"),
    };

    let sql = format!(
        "{SUBMISSION_SELECT}
         WHERE s.user_id = ANY($1)
           AND s.assignment_id = ANY($2)
           AND ($3::text IS NULL OR s.workflow_state = $3)
           AND ($4::timestamptz IS NULL OR s.submitted_at > $4)
           AND ($5::timestamptz IS NULL OR s.graded_at > $5)
         ORDER BY {order_by}"
    );

    let rows: Vec<SubmissionRow> = sqlx::query_as(&sql)
        .bind(&student_ids)
        .bind(&assignment_ids)
        .bind(query.workflow_state.as_deref())
        .bind(submitted_since)
        .bind(graded_since)
        .fetch_all(&state.db)
        .await?;

    let row_ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let mut attachments = load_submission_attachments(&state.db, &row_ids).await?;

    // Canvas: include[]=provisional_grades is honored per submission, and
    // only for moderated assignments.
    let moderated_includes: HashMap<i64, ModeratedAssignment> = if query.include_provisional_grades
    {
        let mut map = HashMap::new();
        for id in &assignment_ids {
            if let Ok(assignment) = load_moderated_assignment(&state.db, course_id, *id).await {
                if assignment.moderated_grading {
                    map.insert(*id, assignment);
                }
            }
        }
        map
    } else {
        HashMap::new()
    };

    if !query.grouped {
        let mut submissions: Vec<SubmissionJson> = Vec::new();
        for row in rows {
            let files = attachments.remove(&row.id).unwrap_or_default();
            let (submission_user_id, posted_at) = (row.user_id, row.posted_at);
            let mut rendered = SubmissionJson::from_row(row, course_id, files, &base_url);
            // `can_view_all` is the `manage_grades`/`view_all_grades` right;
            // a student reading their own submissions through the
            // `read_grades` path only reads a posted grade
            // (`Submission#user_can_read_grade?`).
            if !grade_visible_to_caller(can_view_all, auth.id, submission_user_id, posted_at) {
                rendered.hide_unread_grade();
            }
            rendered.provisional_grades = append_provisional_grades_include(
                &state.db,
                &moderated_includes,
                rendered.id,
                course_id,
                auth.id,
                auth,
            )
            .await?;
            submissions.push(rendered);
        }
        return Ok(StudentSubmissionsBody::Flat(submissions));
    }

    // Grouped mode ignores order/order_direction (Canvas) and includes
    // enrolled students who have not submitted anything.
    let grouped_student_ids: Vec<i64> = sqlx::query_scalar(
        r#"
        SELECT DISTINCT u.id
        FROM users u
        JOIN enrollments e ON e.user_id = u.id
        WHERE e.course_id = $1 AND e.role = 'student'
          AND e.workflow_state <> 'deleted'
          AND u.id = ANY($2)
        ORDER BY u.id
        "#,
    )
    .bind(course_id)
    .bind(&student_ids)
    .fetch_all(&state.db)
    .await?;

    let mut submissions_by_user: HashMap<i64, Vec<SubmissionJson>> = HashMap::new();
    for row in rows {
        let files = attachments.remove(&row.id).unwrap_or_default();
        let (submission_user_id, posted_at) = (row.user_id, row.posted_at);
        let mut rendered = SubmissionJson::from_row(row, course_id, files, &base_url);
        if !grade_visible_to_caller(can_view_all, auth.id, submission_user_id, posted_at) {
            rendered.hide_unread_grade();
        }
        rendered.provisional_grades = append_provisional_grades_include(
            &state.db,
            &moderated_includes,
            rendered.id,
            course_id,
            auth.id,
            auth,
        )
        .await?;
        submissions_by_user
            .entry(rendered.user_id)
            .or_default()
            .push(rendered);
    }

    // Canvas builds the grouped entry as `{ user_id:, section_id:,
    // submissions: [] }` (`app/controllers/submissions_api_controller.rb:560`),
    // in THAT order.
    let grouped: Vec<GroupedStudentSubmissions> = grouped_student_ids
        .into_iter()
        .map(|user_id| GroupedStudentSubmissions {
            user_id,
            section_id: None,
            submissions: submissions_by_user.remove(&user_id).unwrap_or_default(),
        })
        .collect();

    Ok(StudentSubmissionsBody::Grouped(grouped))
}

/// GET /courses/{courseId}/assignments/{assignmentId}/submissions/{userId} —
/// Canvas `show`. Students may only read their own submission; missing
/// submissions come back as a synthesized unsubmitted record.
///
/// `include[]` accepts `submission_history`, `submission_comments`,
/// `rubric_assessment`, `user`, and `read_status`. Like Canvas, including
/// `read_status` reports the current state and then marks the submission
/// read for the caller.
/// Canvas `api_find_all` maps the literal `self` in a `:user_id` position to
/// the calling user (`lib/api.rb`), so one submissions route serves both the
/// numeric id and the `self` spelling. Anything else that is not an id is a
/// 404, matching Rails' `RecordNotFound` rescue.
fn resolve_user_id_param(raw: &str, caller_id: i64) -> Result<i64, ApiError> {
    if raw == "self" {
        return Ok(caller_id);
    }
    raw.parse().map_err(|_| ApiError::NotFound)
}

async fn get_student_submission(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id_raw)): Path<(i64, i64, String)>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    let base_url = request_base_url(&headers);
    let user_id = resolve_user_id_param(&user_id_raw, auth.id)?;
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    ensure_student_in_course(&state.db, course_id, user_id).await?;

    // Canvas `SubmissionsApiController#show` -> `authorized_action(@submission,
    // @current_user, :read)`: the submission's own user may read it, anyone
    // else needs the grading rights on the course
    // (`app/models/submission.rb:584-618`).
    if auth.id != user_id {
        require_grading_right(&state.db, auth.id, course_id).await?;
    }

    let query = parse_submission_includes(raw_query.as_deref());

    let row: Option<SubmissionRow> = sqlx::query_as(&format!(
        "{SUBMISSION_SELECT} WHERE s.assignment_id = $1 AND s.user_id = $2"
    ))
    .bind(assignment_id)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?;

    let Some(row) = row else {
        let missing = unsubmitted_is_missing(&state.db, assignment_id).await?;
        let mut unsubmitted =
            SubmissionJson::unsubmitted(course_id, assignment_id, user_id, &base_url, missing);
        if query.include_user {
            unsubmitted.user =
                canvas_user_display(&state.db, user_id, &base_url, Some(course_id)).await?;
        }
        if query.include_read_status {
            unsubmitted.read_state = Some("read".to_string());
        }
        return Ok(canvas_json_response(canvas_json(&unsubmitted)));
    };

    let mut attachments = load_submission_attachments(&state.db, &[row.id]).await?;
    let files = attachments.remove(&row.id).unwrap_or_default();
    let submission_id = row.id;
    let (submission_user_id, posted_at) = (row.user_id, row.posted_at);
    let mut entry = SubmissionJson::from_row(row, course_id, files, &base_url);

    // Canvas `SubmissionsApiController#show` renders through
    // `Submission#user_can_read_grade?` (`app/models/submission.rb:656-663`):
    // a caller who passed the grading-right gate above reads the grade; the
    // submission's own student reads it only once it is posted — an unposted
    // grade (Canvas' muted assignment / manual post policy) answers
    // `score`/`grade` as null to the student while the teacher still sees
    // it (`spec/apis/v1/submissions_api_spec.rb`, "does not show grades …
    // to students on muted assignments").
    let caller_holds_grading_right =
        auth.id != user_id || holds_grading_right(&state.db, auth.id, course_id).await?;
    let can_read_grade = grade_visible_to_caller(
        caller_holds_grading_right,
        auth.id,
        submission_user_id,
        posted_at,
    );
    if !can_read_grade {
        entry.hide_unread_grade();
    }

    if query.include_submission_history {
        entry.submission_history =
            Some(submission_history_json(&state.db, submission_id, course_id, &base_url).await?);
    }
    if query.include_submission_comments {
        // Canvas' `comments_excluding_drafts_for`
        // (`app/models/submission.rb:3007-3014`): a caller who may read the
        // grade and is not a student of the course reads the submission's
        // comments, hidden ones included; everybody else reads the visible
        // ones only.
        let caller = CommentCaller {
            can_read_grade,
            is_course_student: is_course_student(&state.db, course_id, auth.id).await?,
        };
        entry.submission_comments = Some(
            submission_comments_json(&state.db, submission_id, &base_url, Some(course_id), caller)
                .await?,
        );
    }
    if query.include_rubric_assessment {
        entry.rubric_assessment = Some(rubric_assessment_json(&state.db, submission_id).await?);
    }
    if query.include_user {
        entry.user = canvas_user_display(&state.db, user_id, &base_url, Some(course_id)).await?;
    }
    if query.include_read_status {
        // Canvas reports the state, then marks the submission read.
        let read_state: String = sqlx::query_scalar(
            r#"
            SELECT COALESCE(
                (SELECT read_state FROM submission_reads
                 WHERE submission_id = $1 AND user_id = $2),
                CASE WHEN EXISTS (
                    SELECT 1 FROM submission_comments c
                    WHERE c.submission_id = $1 AND c.author_id <> $2
                      AND c.workflow_state <> 'deleted'
                ) OR EXISTS (
                    SELECT 1 FROM submissions s WHERE s.id = $1 AND s.score IS NOT NULL
                ) THEN 'unread' ELSE 'read' END
            )
            "#,
        )
        .bind(submission_id)
        .bind(auth.id)
        .fetch_one(&state.db)
        .await?;
        let was_unread = read_state == "unread";
        entry.read_state = Some(read_state);
        if was_unread {
            sqlx::query(
                r#"
                INSERT INTO submission_reads
                    (submission_id, user_id, read_state, read_at, source)
                VALUES ($1, $2, 'read', now(), 'read_status')
                ON CONFLICT (submission_id, user_id) DO UPDATE
                SET read_state = 'read', read_at = now(), source = 'read_status',
                    updated_at = now()
                "#,
            )
            .bind(submission_id)
            .bind(auth.id)
            .execute(&state.db)
            .await?;
        }
    }
    if query.include_provisional_grades {
        // Canvas: the include is only honored for moderated assignments.
        let assignment = load_moderated_assignment(&state.db, course_id, assignment_id).await?;
        if assignment.moderated_grading {
            let submission_ref: ProvisionalSubmissionRef = sqlx::query_as(
                r#"SELECT id, user_id, anonymous_id, submitted_at FROM submissions WHERE id = $1"#,
            )
            .bind(submission_id)
            .fetch_one(&state.db)
            .await?;
            entry.provisional_grades = Some(serde_json::json!(
                submission_provisional_grades_json(
                    &state.db,
                    course_id,
                    &assignment,
                    &submission_ref,
                    auth.id,
                    &auth,
                )
                .await?
            ));
        }
    }

    Ok(canvas_json_response(canvas_json(&entry)))
}

/// `include[]` values accepted by the single-submission `show` route.
#[derive(Debug, Default)]
struct SubmissionIncludes {
    include_submission_history: bool,
    include_submission_comments: bool,
    include_rubric_assessment: bool,
    include_user: bool,
    include_read_status: bool,
    include_provisional_grades: bool,
}

/// Parsed `include[]` of the submissions list and show routes.
///
/// Canvas' `submissions_api_controller#index` takes no `student_ids` and no
/// `graded_since` — those belong to `for_students`
/// (`app/controllers/submissions_api_controller.rb:384`).
#[derive(Debug, Default)]
struct SubmissionListQuery {
    include_submission_history: bool,
    include_submission_comments: bool,
    include_rubric_assessment: bool,
    include_user: bool,
    include_read_status: bool,
}

impl SubmissionListQuery {
    /// Reuse the single-route include logic by copying its parsed flags.
    fn from_includes(includes: SubmissionIncludes) -> Self {
        Self {
            include_submission_history: includes.include_submission_history,
            include_submission_comments: includes.include_submission_comments,
            include_rubric_assessment: includes.include_rubric_assessment,
            include_user: includes.include_user,
            include_read_status: includes.include_read_status,
        }
    }
}

/// Parse `include[]` for the submissions list and show routes.
fn parse_include_query(raw_query: Option<&str>) -> SubmissionListQuery {
    SubmissionListQuery::from_includes(parse_submission_includes(raw_query))
}

async fn build_submission_entry(
    pool: &PgPool,
    row: SubmissionRow,
    course_id: i64,
    attachments: Vec<SubmissionAttachment>,
    query: &SubmissionListQuery,
    base_url: &str,
    caller: SubmissionCaller,
) -> Result<SubmissionJson, ApiError> {
    let submission_id = row.id;
    let user_id = row.user_id;
    let posted_at = row.posted_at;
    let mut entry = SubmissionJson::from_row(row, course_id, attachments, base_url);

    if query.include_submission_history {
        entry.submission_history =
            Some(submission_history_json(pool, submission_id, course_id, base_url).await?);
    }
    if query.include_submission_comments {
        // Canvas' `comments_excluding_drafts_for`
        // (`app/models/submission.rb:3007-3014`).
        let caller = caller.for_submission(user_id, posted_at);
        entry.submission_comments = Some(
            submission_comments_json(pool, submission_id, base_url, Some(course_id), caller)
                .await?,
        );
    }
    if query.include_rubric_assessment {
        entry.rubric_assessment = Some(rubric_assessment_json(pool, submission_id).await?);
    }
    if query.include_user {
        entry.user = canvas_user_display(pool, user_id, base_url, Some(course_id)).await?;
    }
    if query.include_read_status {
        // Canvas read_status include: the field reports the caller's current
        // read state (defaulting to read for submissions with no marker).
        entry.read_state = Some("read".to_string());
    }
    Ok(entry)
}

/// Parse `include[]` from the raw query string (Canvas array spelling).
fn parse_submission_includes(raw_query: Option<&str>) -> SubmissionIncludes {
    let mut includes = SubmissionIncludes::default();
    for pair in raw_query.unwrap_or_default().split('&') {
        let Some((raw_key, raw_value)) = pair.split_once('=') else {
            continue;
        };
        let key = decode_query_component(raw_key).to_ascii_lowercase();
        let key = key.strip_suffix("[]").unwrap_or(key.as_str());
        if key != "include" {
            continue;
        }
        match decode_query_component(raw_value).as_str() {
            "submission_history" => includes.include_submission_history = true,
            "submission_comments" => includes.include_submission_comments = true,
            "rubric_assessment" => includes.include_rubric_assessment = true,
            "user" => includes.include_user = true,
            "read_status" => includes.include_read_status = true,
            "provisional_grades" => includes.include_provisional_grades = true,
            _ => {}
        }
    }
    includes
}

/// The `submission_history` include: the earlier attempts of a submission.
///
/// Canvas renders the history through the same serializer as the submission
/// itself (`canvas-src/lib/api/v1/submission.rb:127-129`), so the entries
/// carry Canvas' key order too.
async fn submission_history_json(
    pool: &PgPool,
    submission_id: i64,
    course_id: i64,
    base_url: &str,
) -> Result<Vec<SubmissionJson>, ApiError> {
    let row: Option<SubmissionRow> =
        sqlx::query_as(&format!("{SUBMISSION_SELECT} WHERE s.id = $1"))
            .bind(submission_id)
            .fetch_optional(pool)
            .await?;
    let Some(row) = row else {
        return Ok(Vec::new());
    };
    let mut attachments = load_submission_attachments(pool, &[row.id]).await?;
    let files = attachments.remove(&row.id).unwrap_or_default();
    Ok(vec![SubmissionJson::from_row(
        row, course_id, files, base_url,
    )])
}

/// Row shape for the `submission_comments` include (id, author_id, author
/// name, comment, edited_at, created_at).
type SubmissionCommentRow = (
    i64,
    i64,
    Option<String>,
    String,
    Option<DateTime<Utc>>,
    DateTime<Utc>,
);

/// Who is asking, and what the caller may read.
///
/// * `holds_grading_right` is the `manage_grades`/`view_all_grades` right on
///   the course — the port's stand-in for Canvas'
///   `assignment.user_can_read_grades?`
///   (`canvas-src/app/models/abstract_assignment.rb:2230-2235`);
/// * `is_course_student` is `Course#user_is_student?`, which counts a
///   `StudentEnrollment` only.
#[derive(Debug, Clone, Copy)]
struct SubmissionCaller {
    id: i64,
    holds_grading_right: bool,
    is_course_student: bool,
}

/// The two facts about a caller that Canvas' `Submission#comments_excluding_drafts_for`
/// (`canvas-src/app/models/submission.rb:3007-3014`) reads to choose the
/// comment set.
#[derive(Debug, Clone, Copy)]
struct CommentCaller {
    /// `Submission#user_can_read_grade?` for this submission.
    can_read_grade: bool,
    /// `Course#user_is_student?` for the caller.
    is_course_student: bool,
}

impl SubmissionCaller {
    /// Canvas' `Submission#user_can_read_grade?`
    /// (`canvas-src/app/models/submission.rb:744-751`): the grader reads the
    /// grade, and the submission's own student reads it once it is posted.
    fn for_submission(
        &self,
        submission_user_id: i64,
        posted_at: Option<NaiveDateTime>,
    ) -> CommentCaller {
        CommentCaller {
            can_read_grade: grade_visible_to_caller(
                self.holds_grading_right,
                self.id,
                submission_user_id,
                posted_at,
            ),
            is_course_student: self.is_course_student,
        }
    }
}

/// Canvas `Course#user_is_student?` (`app/models/course.rb`): only a
/// `StudentEnrollment` makes the caller a student. The port's
/// `enrollments.role` carries the same distinction — an observer is a
/// `StudentViewEnrollment` in Canvas and is not a student there either.
async fn is_course_student(pool: &PgPool, course_id: i64, user_id: i64) -> Result<bool, ApiError> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM enrollments
        WHERE course_id = $1 AND user_id = $2 AND role = 'student'
          AND workflow_state <> 'deleted'
        LIMIT 1
        "#,
    )
    .bind(course_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;

    Ok(row.is_some())
}

/// The `submission_comments` include.
///
/// Canvas' rule is `Submission#comments_excluding_drafts_for`
/// (`canvas-src/app/models/submission.rb:3007-3014`):
///
/// ```text
/// comments = if user_can_read_grade?(user) && course.present? && !course.user_is_student?(user)
///              submission_comments            # every comment of the submission
///            else
///              visible_submission_comments    # published AND visible AND for the final grade
///            end
/// comments.published                          # a draft is never one of them
/// ```
///
/// * `submission_comments` is the association
///   (`app/models/submission.rb:161`): `where(provisional_grade_id: nil)`,
///   so a provisional comment is never in the set;
/// * `visible_submission_comments` (`:150-152`) is
///   `published.visible.for_final_grade`, so a HIDDEN comment is not in the
///   set either — and the grader branch above is the only one that sees a
///   hidden comment;
/// * `published` is `draft: false` (`app/models/submission_comment.rb:89`),
///   so a draft is never in the set at all.
///
/// The port's `submission_comments` table carries the `draft` column
/// (migration 0283), the `provisional_grade_id` column (migration 0108) and
/// the `hidden` column (migration 0292), so the whole rule is answerable.
async fn submission_comments_json(
    pool: &PgPool,
    submission_id: i64,
    base_url: &str,
    course_id: Option<i64>,
    caller: CommentCaller,
) -> Result<Vec<SubmissionCommentJson>, ApiError> {
    // The grader branch: the caller may read the grade and is not a student
    // of the course, so it reads the submission's comments — the hidden ones
    // included. Everybody else reads the visible ones.
    let reads_hidden = course_id.is_some() && caller.can_read_grade && !caller.is_course_student;
    let rows: Vec<SubmissionCommentRow> = sqlx::query_as(
        r#"
            SELECT c.id, c.author_id, u.name, c.comment, c.edited_at, c.created_at
            FROM submission_comments c
            LEFT JOIN users u ON u.id = c.author_id
            WHERE c.submission_id = $1
              AND c.provisional_grade_id IS NULL
              AND c.draft = false
              AND ($2 OR c.hidden = false)
              AND c.workflow_state <> 'deleted'
            ORDER BY c.created_at ASC, c.id ASC
            "#,
    )
    .bind(submission_id)
    .bind(reads_hidden)
    .fetch_all(pool)
    .await?;
    let mut comments = Vec::with_capacity(rows.len());
    for (id, author_id, author_name, comment, edited_at, created_at) in rows {
        let author = match canvas_user_display(pool, author_id, base_url, course_id).await? {
            Some(user) => AuthorJson::User(user),
            None => AuthorJson::Empty(EmptyJson {}),
        };
        comments.push(SubmissionCommentJson {
            id,
            author_id: Some(author_id),
            author_name,
            created_at: submission_json::canvas_time(created_at),
            edited_at: edited_at.map(submission_json::canvas_time),
            attempt: None,
            comment: Some(comment),
            author,
        });
    }
    Ok(comments)
}

async fn rubric_assessment_json(
    pool: &PgPool,
    submission_id: i64,
) -> Result<serde_json::Value, ApiError> {
    let row: Option<(Option<String>,)> = sqlx::query_as(
        r#"
        SELECT ra.data::text FROM rubric_assessments ra
        WHERE ra.submission_id = $1 AND ra.assessment_type = 'grading'
          AND ra.workflow_state = 'active'
        ORDER BY ra.id DESC
        LIMIT 1
        "#,
    )
    .bind(submission_id)
    .fetch_optional(pool)
    .await?;
    let Some((Some(data),)) = row else {
        return Ok(serde_json::Value::Null);
    };
    let data: serde_json::Value = serde_json::from_str(&data)
        .map_err(|e| ApiError::BadRequest(format!("invalid rubric assessment data: {e}")))?;
    // rubric_assessments.data is a JSONB array of criterion assessments
    // [{criterion_id, rating_id, points, comments}]; Canvas indexes it by
    // criterion id, keeping only rating_id/comments/points.
    let mut indexed = serde_json::Map::new();
    if let Some(items) = data.as_array() {
        for item in items {
            let Some(criterion_id) = item.get("criterion_id") else {
                continue;
            };
            let mut entry = serde_json::Map::new();
            if let Some(rating_id) = item.get("rating_id") {
                if !rating_id.is_null() {
                    entry.insert("rating_id".to_string(), rating_id.clone());
                }
            }
            if let Some(comments) = item.get("comments") {
                if !comments.is_null() {
                    entry.insert("comments".to_string(), comments.clone());
                }
            }
            if let Some(points) = item.get("points") {
                if !points.is_null() {
                    entry.insert("points".to_string(), points.clone());
                }
            }
            indexed.insert(criterion_id.to_string(), serde_json::Value::Object(entry));
        }
    }
    Ok(serde_json::Value::Object(indexed))
}

async fn submission_summary(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    // Canvas `SubmissionsApiController#submission_summary` ->
    // `authorized_action(@context, @current_user, [:manage_grades,
    // :view_all_grades])` (`app/controllers/submissions_api_controller.rb:1321`).
    require_grading_right(&state.db, auth.id, course_id).await?;

    // Canvas counts over the STUDENT SCOPE: `student_ids` are the context's
    // active students (`:1670-1676`), and BOTH counts are restricted to them
    // (`:1682-1688`). A submission by somebody who is not one of the
    // context's students — the grader's own submission, for one — is in
    // neither count.
    let (students, graded, ungraded): (i64, i64, i64) = sqlx::query_as(
        r#"
        WITH student_ids AS (
            SELECT DISTINCT e.user_id
            FROM enrollments e
            WHERE e.course_id = $1 AND e.role = 'student'
              AND e.type IS DISTINCT FROM 'StudentViewEnrollment'
              AND e.workflow_state = 'active'
        )
        SELECT
            (SELECT COUNT(*) FROM student_ids) AS students,
            (SELECT COUNT(*) FROM submissions s
             WHERE s.assignment_id = $2
               AND s.user_id IN (SELECT user_id FROM student_ids)
               AND ((s.score IS NOT NULL AND s.workflow_state = 'graded')
                    OR s.excused = TRUE)) AS graded,
            (SELECT COUNT(*) FROM submissions s
             WHERE s.assignment_id = $2
               AND s.user_id IN (SELECT user_id FROM student_ids)
               AND s.submission_type IS NOT NULL
               AND (s.excused = FALSE OR s.excused IS NULL)
               AND (s.workflow_state = 'pending_review'
                    OR (s.workflow_state IN ('submitted', 'graded')
                        AND (s.score IS NULL
                             OR s.grade_matches_current_submission = false)))) AS ungraded
        "#,
    )
    .bind(course_id)
    .bind(assignment_id)
    .fetch_one(&state.db)
    .await?;

    let not_submitted = (students - graded - ungraded).max(0);
    let summary = SubmissionSummaryJson {
        graded,
        ungraded,
        not_submitted,
    };
    Ok(canvas_json_response(canvas_json(&summary)))
}

async fn mark_submission_read_state(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    read: bool,
) -> Result<StatusCode, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    ensure_user_in_course(&state.db, course_id, user_id).await?;

    if auth.id != user_id && !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas find_or_create_submission: the marker can exist even when the
    // submission row does not yet, but a submission that never existed is a
    // 404 (assignment-scoped lookup).
    let submission_id: Option<i64> =
        sqlx::query_scalar("SELECT id FROM submissions WHERE assignment_id = $1 AND user_id = $2")
            .bind(assignment_id)
            .bind(user_id)
            .fetch_optional(&state.db)
            .await?;
    let submission_id = submission_id.ok_or(ApiError::NotFound)?;

    // Canvas change_read_state stores 'read'/'unread' for the submission's
    // user (the path user), not the caller.
    let new_state = if read { "read" } else { "unread" };
    sqlx::query(
        r#"
        INSERT INTO submission_reads
            (submission_id, user_id, read_state, read_at, source)
        VALUES ($1, $2, $3, now(), 'read_state')
        ON CONFLICT (submission_id, user_id) DO UPDATE
            SET read_state = $3,
                read_at = CASE WHEN $3 = 'read' THEN now() ELSE submission_reads.read_at END,
                source = 'read_state',
                updated_at = now()
        "#,
    )
    .bind(submission_id)
    .bind(user_id)
    .bind(new_state)
    .execute(&state.db)
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

async fn mark_submission_read(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id_raw)): Path<(i64, i64, String)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    let user_id = resolve_user_id_param(&user_id_raw, auth.id)?;
    mark_submission_read_state(
        State(state),
        Path((course_id, assignment_id, user_id)),
        auth,
        true,
    )
    .await
}

async fn mark_submission_unread(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id_raw)): Path<(i64, i64, String)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    let user_id = resolve_user_id_param(&user_id_raw, auth.id)?;
    mark_submission_read_state(
        State(state),
        Path((course_id, assignment_id, user_id)),
        auth,
        false,
    )
    .await
}

async fn bulk_update_grades(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
    body: Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    // Canvas reads `params[:grade_data]` first: a request without it is a
    // 400 even for a caller who may not grade
    // (`app/controllers/submissions_api_controller.rb:1388-1391`).
    let grade_data = parse_grade_data(&body)?;

    // Canvas `SubmissionsApiController#update_grades` -> `manage_grades`
    // (`app/controllers/submissions_api_controller.rb:1401-1405`). The right
    // is checked BEFORE the assignment is resolved, so the answer does not
    // leak which assignments exist.
    require_course_permission(&state.db, auth.id, course_id, "manage_grades").await?;

    // The port refuses a user that is not in the course with a 404
    // (`ensure_user_in_course`), and it refuses BEFORE it writes a grade —
    // so a refused request leaves every row alone.
    for raw_user_id in grade_data.keys() {
        let Ok(user_id) = raw_user_id.parse::<i64>() else {
            continue;
        };
        ensure_user_in_course(&state.db, course_id, user_id).await?;
    }

    // The assignment of the route is the only one the request grades: Canvas
    // wraps the payload in it (`app/controllers/submissions_api_controller.rb:1394-1396`:
    // `grade_data = { params[:assignment_id] => grade_data }`), and the keys
    // inside are the USER ids.
    apply_bulk_grade_data(
        &state,
        &auth,
        course_id,
        None,
        Some(assignment_id),
        &grade_data,
    )
    .await?;

    // Simplified synchronous Progress (see doc comment): the work is already
    // done when the response is returned.
    Ok(Json(serde_json::json!({
        "id": 0,
        "context_id": course_id,
        "context_type": "Course",
        "user_id": auth.id,
        "tag": "submissions_update",
        "completion": 100,
        "workflow_state": "completed",
        "created_at": Utc::now(),
        "updated_at": Utc::now(),
        "url": String::from("/api/v1/progress/0"),
    })))
}

async fn bulk_mark_read(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let submission_ids = parse_submission_id_list(&body)?;

    if !submission_ids.is_empty() {
        sqlx::query(
            r#"
            INSERT INTO submission_reads (submission_id, user_id, read_state)
            SELECT s.id, $2, 'read'
            FROM submissions s
            JOIN assignments a ON a.id = s.assignment_id
            WHERE s.id = ANY($1) AND s.user_id = $2 AND a.course_id = $3
            ON CONFLICT (submission_id, user_id) DO UPDATE
            SET read_state = 'read', updated_at = now()
            "#,
        )
        .bind(&submission_ids)
        .bind(auth.id)
        .bind(course_id)
        .execute(&state.db)
        .await?;
    }

    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Submission read states + anonymous submissions (Phase 4)
// ---------------------------------------------------------------------------

/// Canvas `AnonymousSubmission`: a submission serialized with the student
/// identity replaced by the assignment-scoped `anonymous_id`.
#[derive(Debug, Clone, Serialize)]
pub struct AnonymousSubmission {
    pub id: i64,
    pub assignment_id: i64,
    pub anonymous_id: String,
    pub attempt: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grade: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    pub submitted_at: DateTime<Utc>,
    pub workflow_state: String,
    pub url: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct AnonymousSubmissionRow {
    id: i64,
    assignment_id: i64,
    user_id: i64,
    anonymous_id: String,
    attempt: i32,
    body: Option<String>,
    grade: Option<String>,
    score: Option<f64>,
    submitted_at: DateTime<Utc>,
    workflow_state: String,
}

const ANONYMOUS_SUBMISSION_SELECT: &str = r#"
    SELECT s.id,
           s.assignment_id,
           s.user_id,
           s.anonymous_id,
           s.attempt,
           s.body,
           s.score::float8::text AS grade,
           s.score::float8 AS score,
           s.submitted_at,
           s.workflow_state
    FROM submissions s
"#;

impl AnonymousSubmission {
    fn from_row(row: AnonymousSubmissionRow, course_id: i64) -> Self {
        Self {
            url: format!(
                "/courses/{course_id}/assignments/{}/anonymous_submissions/{}",
                row.assignment_id, row.anonymous_id
            ),
            id: row.id,
            assignment_id: row.assignment_id,
            anonymous_id: row.anonymous_id,
            attempt: row.attempt,
            body: row.body,
            grade: row.grade,
            score: row.score,
            submitted_at: row.submitted_at,
            workflow_state: row.workflow_state,
        }
    }
}

async fn clear_unread(
    State(state): State<AppState>,
    Path((course_id, user_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    // Canvas `submissions_api_controller#submissions_clear_unread` is one
    // action for both the course and the section route
    // (`config/routes.rb:1538`), and it checks in a fixed order:
    //
    // 1. `get_context` loads the course first
    //    (`application_controller.rb:1492-1505`), so an unknown course is a
    //    404 even for a caller who could not act anyway.
    // 2. `authorized_action(Account.site_admin, @current_user,
    //    :manage_students)` (`submissions_api_controller.rb:1520`) — the
    //    shared permission evaluator answers it in the site admin account
    //    context, so a teacher, a student, and an ordinary account admin
    //    (a membership of a different account) are all refused with 403.
    //    The recorded corpus pins the denial for the course spelling too:
    //    `PUT /api/v1/courses/1/submissions/3/clear_unread` answers 403
    //    (`migration/rust/app-cases/http/submissions-api-put-courses-submissions-clear-unread.toml`).
    // 3. `User.find(user_id)` (`submissions_api_controller.rb:1523`) — an
    //    unknown target user is a 404, checked *after* the right.
    //
    // The route's second path segment is Canvas' `:user_id`, not a submission
    // id: the upsert below writes read markers for the *target* user's
    // submissions in this course, exactly like the section twin.
    let course: Option<(i64,)> = sqlx::query_as(r#"SELECT id FROM courses WHERE id = $1"#)
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;
    if course.is_none() {
        // Canvas loads the context before it checks the right, so an unknown
        // course is a 404 even for a caller who could not act anyway.
        return Err(ApiError::NotFound);
    }
    require_site_admin_manage_students(&state.db, auth.id).await?;

    let user: Option<(i64,)> = sqlx::query_as(r#"SELECT id FROM users WHERE id = $1"#)
        .bind(user_id)
        .fetch_optional(&state.db)
        .await?;
    if user.is_none() {
        return Err(ApiError::NotFound);
    }

    sqlx::query(
        r#"
        INSERT INTO submission_reads (submission_id, user_id, read_state, read_at, source)
        SELECT s.id, $2, 'read', now(), 'clear_unread'
        FROM submissions s
        JOIN assignments a ON a.id = s.assignment_id
        WHERE s.user_id = $2 AND a.course_id = $1
        ON CONFLICT (submission_id, user_id) DO UPDATE
        SET read_state = 'read', read_at = now(), source = 'clear_unread', updated_at = now()
        "#,
    )
    .bind(course_id)
    .bind(user_id)
    .execute(&state.db)
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Gradeable students + gradebook grid (Phase 5)
// ---------------------------------------------------------------------------

async fn gradeable_students(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    let base_url = request_base_url(&headers);
    let assignment = load_moderated_assignment(&state.db, course_id, assignment_id).await?;

    // Canvas `SubmissionsApiController#gradeable_students` ->
    // `authorized_action(@context, @current_user, [:manage_grades,
    // :view_all_grades])` (`app/controllers/submissions_api_controller.rb:1245`).
    require_grading_right(&state.db, auth.id, course_id).await?;

    let (sort_by_name, descending, allow_new_anonymous_id, include_provisional_grades) =
        parse_gradeable_students_query(raw_query.as_deref());

    // Canvas: include[]=provisional_grades additionally requires
    // permits_moderation? (render_unauthorized_action otherwise).
    if include_provisional_grades && !permits_moderation(&state.db, &assignment, auth.id).await? {
        return Err(ApiError::Unauthorized);
    }

    // Canvas: can_view_student_names = allow_new_anonymous_id ?
    // assignment.can_view_student_names?(user) : true. A teacher arriving
    // without the flag always sees names.
    let anonymize = allow_new_anonymous_id
        && assignment_anonymize_students_moderated(&state.db, &assignment).await?;

    // Canvas: sort=name orders by sortable_name when names are visible and
    // falls back to anonymous_id when hidden; the default order is user_id
    // when visible and anonymous_id when hidden.
    let direction = if descending { "DESC" } else { "ASC" };
    let order_by = if anonymize {
        format!("s.anonymous_id {direction}")
    } else if sort_by_name {
        // COALESCE mirrors Canvas' tolerance of users without a sortable
        // name; the secondary id keeps the order deterministic.
        format!("COALESCE(u.sortable_name, u.name) {direction}, u.id {direction}")
    } else {
        format!("s.user_id {direction}")
    };

    let sql = format!(
        r#"
        SELECT s.id, s.user_id, s.anonymous_id, u.name
        FROM submissions s
        JOIN assignments a ON a.id = s.assignment_id
        JOIN users u ON u.id = s.user_id
        JOIN enrollments e ON e.user_id = s.user_id AND e.course_id = a.course_id
        WHERE s.assignment_id = $1 AND e.role = 'student' AND e.workflow_state <> 'deleted'
        ORDER BY {order_by}
        "#
    );

    let rows: Vec<(i64, i64, Option<String>, String)> = sqlx::query_as(&sql)
        .bind(assignment_id)
        .fetch_all(&state.db)
        .await?;

    // Canvas renders one `user_display_json` per submission's user
    // (`canvas-src/app/controllers/submissions_api_controller.rb:1287`), and
    // the pseudonym instead when the names are hidden (line 1288).
    let display = |submission_id: i64,
                   user_id: i64,
                   anonymous_id: &Option<String>,
                   name: &str|
     -> GradeableStudentBody {
        if anonymize {
            // Canvas AnonymousUserDisplay (lib/api/v1/user.rb:247):
            // {anonymous_id, avatar_image_url (default fallback),
            // display_name}. The snapshot has no per-student pseudonym table
            // (spec open question 2), so display_name stays the placeholder
            // "Student".
            let _ = (submission_id, name);
            return GradeableStudentBody::Anonymous(AnonymousUserDisplay::new(
                anonymous_id.clone().unwrap_or_default(),
                &base_url,
                "Student".to_string(),
            ));
        }
        GradeableStudentBody::Named(GradeableStudentJson::named(UserDisplay {
            id: user_id,
            anonymous_id: UserDisplay::anonymous_id(user_id),
            display_name: name.to_string(),
            avatar_image_url: UserDisplay::fallback_avatar(&base_url),
            html_url: UserDisplay::html_url(&base_url, course_id, user_id),
            pronouns: None,
        }))
    };

    if !include_provisional_grades {
        let students: Vec<GradeableStudentBody> = rows
            .into_iter()
            .map(|(submission_id, user_id, anonymous_id, name)| {
                display(submission_id, user_id, &anonymous_id, &name)
            })
            .collect();
        return Ok(canvas_json_response(canvas_json(&students)));
    }

    // Canvas: in_moderation_set is true when a selection exists that points
    // at one of this submission's provisional grades (the quirk from
    // `submission.provisional_grades.find(&:selection)`); the pg list is
    // role-filtered like every other provisional include.
    let mut enriched: Vec<GradeableStudentBody> = Vec::new();
    for (submission_id, user_id, anonymous_id, name) in rows {
        let mut json = display(submission_id, user_id, &anonymous_id, &name);

        let submission_ref = ProvisionalSubmissionRef {
            id: submission_id,
            user_id,
            anonymous_id: anonymous_id.clone(),
            submitted_at: None,
        };

        // The selection whose selected pg belongs to this submission.
        let selected: Option<i64> = sqlx::query_scalar(
            r#"
            SELECT sel.selected_provisional_grade_id
            FROM moderated_grading_selections sel
            WHERE sel.assignment_id = $1 AND sel.student_id = $2
              AND sel.selected_provisional_grade_id IN (
                  SELECT id FROM provisional_grades WHERE submission_id = $3
              )
            "#,
        )
        .bind(assignment_id)
        .bind(user_id)
        .bind(submission_id)
        .fetch_optional(&state.db)
        .await?
        .flatten();

        let provisional_grades = Some(serde_json::json!(
            submission_provisional_grades_json(
                &state.db,
                course_id,
                &assignment,
                &submission_ref,
                auth.id,
                &auth,
            )
            .await?
        ));
        match &mut json {
            GradeableStudentBody::Named(named) => {
                named.in_moderation_set = Some(selected.is_some());
                named.selected_provisional_grade_id = Some(selected);
                named.provisional_grades = provisional_grades;
            }
            GradeableStudentBody::Anonymous(anonymous) => {
                anonymous.in_moderation_set = Some(selected.is_some());
                anonymous.selected_provisional_grade_id = Some(selected);
                anonymous.provisional_grades = provisional_grades;
            }
        }
        enriched.push(json);
    }

    Ok(canvas_json_response(canvas_json(&enriched)))
}

// ---------------------------------------------------------------------------
// Multiple gradeable students
// GET /courses/{courseId}/assignments/gradeable_students?assignment_ids[]
// (Canvas routes.rb:1494, submissions_api_controller#multiple_gradeable_students)
// ---------------------------------------------------------------------------

async fn multiple_gradeable_students(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    let base_url = request_base_url(&headers);
    let course: Option<(i64,)> = sqlx::query_as(r#"SELECT id FROM courses WHERE id = $1"#)
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;
    if course.is_none() {
        return Err(ApiError::NotFound);
    }

    // Canvas `gradeable_students` needs `manage_grades` *or*
    // `view_all_grades` (`app/controllers/submissions_api_controller.rb:1245`).
    // `view_all_grades` carries `applies_to_concluded: true`
    // (`config/initializers/permissions_registry.rb:1963`), so a concluded
    // teacher keeps it — the shared permission layer applies that carve-out.
    require_grading_right(&state.db, auth.id, course_id).await?;

    // assignment_ids[] filter (Canvas: Array(params[:assignment_ids]))
    let assignment_ids: Vec<i64> = raw_query
        .as_deref()
        .map(|q| {
            q.split('&')
                .filter_map(|p| p.strip_prefix("assignment_ids[]="))
                .filter_map(|v| v.parse::<i64>().ok())
                .collect()
        })
        .unwrap_or_default();

    // Canvas asks for the students who may submit one of the REQUESTED
    // assignments (`:1320-1322`):
    //
    //     assignment_ids = Array(params[:assignment_ids])
    //     visible_assignment_user_ids = ...assignments_visible_to_students(
    //       assignment_ids:, course_ids: context.id).map(&:user_id)
    //     student_scope = student_scope.where(id: visible_assignment_user_ids)
    //
    // An empty `assignment_ids` is an empty ARRAY, and the visibility query
    // filters on `o.id IN (:assignment_id)` — an empty list matches nothing
    // (`app/services/assignment_visibility/repositories/assignment_visible_to_student_repository.rb:164`).
    // So a request without `assignment_ids[]` answers `[]`; it does NOT mean
    // "every assignment of the course".
    if assignment_ids.is_empty() {
        return Ok(canvas_json_response(canvas_json(&Vec::<
            GradeableStudentBody,
        >::new())));
    }

    // Students visible to the caller, ordered by id like
    // `student_scope.order(:id)`.
    let students: Vec<(i64, String)> = sqlx::query_as(
        r#"
        SELECT DISTINCT u.id, u.name
        FROM users u
        JOIN enrollments e ON e.user_id = u.id
        WHERE e.course_id = $1 AND e.role = 'student'
          AND e.workflow_state <> 'deleted'
        ORDER BY u.id
        "#,
    )
    .bind(course_id)
    .fetch_all(&state.db)
    .await?;

    // visible_assignment_ids_in_course_by_user: the course's assignments,
    // narrowed to the requested ids.
    let visible_ids: Vec<i64> = sqlx::query_scalar(
        r#"SELECT id FROM assignments WHERE course_id = $1 AND id = ANY($2) ORDER BY id"#,
    )
    .bind(course_id)
    .bind(&assignment_ids)
    .fetch_all(&state.db)
    .await?;

    let displays: Vec<GradeableStudentBody> = students
        .into_iter()
        .map(|(user_id, name)| {
            // Canvas user_display_json (lib/api/v1/user.rb:222) with the
            // course as the parent context, plus the `assignment_ids` key the
            // action writes last (`:1337`).
            GradeableStudentBody::Named(GradeableStudentJson {
                id: user_id,
                anonymous_id: UserDisplay::anonymous_id(user_id),
                display_name: name,
                avatar_image_url: UserDisplay::fallback_avatar(&base_url),
                html_url: UserDisplay::html_url(&base_url, course_id, user_id),
                pronouns: None,
                in_moderation_set: None,
                selected_provisional_grade_id: None,
                provisional_grades: None,
                assignment_ids: Some(visible_ids.clone()),
            })
        })
        .collect();

    Ok(canvas_json_response(canvas_json(&displays)))
}

/// Parse `sort`, `order`, `allow_new_anonymous_id`, and `include[]` from
/// the query string.
fn parse_gradeable_students_query(raw_query: Option<&str>) -> (bool, bool, bool, bool) {
    let mut sort_by_name = false;
    let mut descending = false;
    let mut allow_new_anonymous_id = false;
    let mut include_provisional_grades = false;

    for pair in raw_query.unwrap_or_default().split('&') {
        let mut parts = pair.splitn(2, '=');
        let key = parts.next().unwrap_or_default();
        let value = parts.next().unwrap_or_default();
        match key {
            "sort" => sort_by_name = value == "name",
            "order" => descending = value.eq_ignore_ascii_case("desc"),
            "allow_new_anonymous_id" => allow_new_anonymous_id = value == "true" || value == "1",
            "include[]" | "include" => {
                include_provisional_grades = value == "provisional_grades";
            }
            _ => {}
        }
    }

    (
        sort_by_name,
        descending,
        allow_new_anonymous_id,
        include_provisional_grades,
    )
}

async fn show_anonymous_submission(
    State(state): State<AppState>,
    Path((course_id, assignment_id, anonymous_id)): Path<(i64, i64, String)>,
    auth: AuthUser,
) -> Result<Json<AnonymousSubmission>, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    let row: Option<AnonymousSubmissionRow> = sqlx::query_as(&format!(
        "{ANONYMOUS_SUBMISSION_SELECT} WHERE s.assignment_id = $1 AND s.anonymous_id = $2"
    ))
    .bind(assignment_id)
    .bind(&anonymous_id)
    .fetch_optional(&state.db)
    .await?;

    let row = row.ok_or(ApiError::NotFound)?;

    if auth.id != row.user_id
        && !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await?
    {
        return Err(ApiError::Forbidden);
    }

    Ok(Json(AnonymousSubmission::from_row(row, course_id)))
}

async fn update_anonymous_submission(
    State(state): State<AppState>,
    Path((course_id, assignment_id, anonymous_id)): Path<(i64, i64, String)>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<AnonymousSubmissionUpdate>,
) -> Result<Json<AnonymousSubmission>, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    // Canvas finds the submission BEFORE it authorizes anything:
    // `@assignment.submissions.find_by!(anonymous_id: params[:anonymous_id])`
    // (`canvas-src/app/controllers/submissions_api_controller.rb:1219`). A
    // `RecordNotFound` there is a 404, and the body is parsed later, inside
    // `update` — so a request with no body at all still answers 404 for an
    // anonymous id that does not exist.
    let submission_id: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM submissions WHERE assignment_id = $1 AND anonymous_id = $2",
    )
    .bind(assignment_id)
    .bind(&anonymous_id)
    .fetch_optional(&state.db)
    .await?;
    let submission_id = submission_id.ok_or(ApiError::NotFound)?;

    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas writes a grade only when the request carries one
    // (`submission[:grade] || submission[:excuse]`,
    // `canvas-src/app/controllers/submissions_api_controller.rb:945-953`); a
    // request without a grade creates the submission and changes nothing
    // else.
    if let Some(score) = payload.grade() {
        sqlx::query(
            r#"
            UPDATE submissions
            SET score = $2,
                grade = $3,
                excused = false,
                graded_at = now(),
                grader_id = $4,
                workflow_state = 'graded',
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(submission_id)
        .bind(score)
        // Canvas stores the grade TEXT next to the score:
        // `assignment.score_to_grade(score, grade)`
        // (`canvas-src/app/models/abstract_assignment.rb:1793-1832`).
        .bind(score_text(score))
        .bind(auth.id)
        .execute(&state.db)
        .await?;
    }

    let row: AnonymousSubmissionRow =
        sqlx::query_as(&format!("{ANONYMOUS_SUBMISSION_SELECT} WHERE s.id = $1"))
            .bind(submission_id)
            .fetch_one(&state.db)
            .await?;

    Ok(Json(AnonymousSubmission::from_row(row, course_id)))
}

// ---------------------------------------------------------------------------
// Anonymous submissions: section twins (spec p5 slice E, #30)
// ---------------------------------------------------------------------------

/// Minimal section row for the section-scoped anonymous submission routes.
#[derive(Debug, Clone, sqlx::FromRow)]
struct SectionRef {
    course_id: i64,
}

async fn load_section_course(pool: &PgPool, section_id: i64) -> Result<i64, ApiError> {
    let section: Option<SectionRef> =
        sqlx::query_as("SELECT course_id FROM course_sections WHERE id = $1")
            .bind(section_id)
            .fetch_optional(pool)
            .await?;
    Ok(section.ok_or(ApiError::NotFound)?.course_id)
}

// ---------------------------------------------------------------------------
// Section submissions twins
// Canvas: sections_api_controller#submissions / #submission
// GET/PUT /sections/{sectionId}/assignments/{assignmentId}/submissions
// GET/PUT /sections/{sectionId}/assignments/{assignmentId}/submissions/{userId}
// ---------------------------------------------------------------------------

/// Parse query params shared by section submissions twin routes.
fn parse_section_submissions_query(raw: Option<&str>) -> SubmissionListQuery {
    parse_include_query(raw)
}

async fn section_list_submissions(
    State(state): State<AppState>,
    Path((section_id, assignment_id)): Path<(i64, i64)>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    let base_url = request_base_url(&headers);
    let course_id = load_section_course(&state.db, section_id).await?;
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    // Canvas' section twin of `submissions_api#index` asks for the same
    // right as the course route: `manage_grades` or `view_all_grades` on
    // the context (`app/controllers/submissions_api_controller.rb:256`).
    require_grading_right(&state.db, auth.id, course_id).await?;

    let query = parse_section_submissions_query(raw_query.as_deref());

    // Canvas' section twin of `submissions_api#index`: the section is the
    // context, so the answer holds the section's students.
    let entries = list_submissions_for_context(
        &state,
        course_id,
        assignment_id,
        Some(section_id),
        &query,
        &base_url,
        auth.id,
    )
    .await?;

    Ok(canvas_json_response(canvas_json(&entries)))
}

async fn section_get_submission(
    State(state): State<AppState>,
    Path((section_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    let base_url = request_base_url(&headers);
    let course_id = load_section_course(&state.db, section_id).await?;
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    ensure_section_user(&state.db, section_id, user_id).await?;

    if auth.id != user_id && !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    // The caller reads the grade when the caller is the student themself (the
    // grade is theirs) or when the caller holds the grading right; the
    // comment include follows the same rule
    // (`Submission#comments_excluding_drafts_for`).
    let caller_holds_grading_right = auth.id != user_id;

    let query = parse_include_query(raw_query.as_deref());
    let row: Option<SubmissionRow> = sqlx::query_as(&format!(
        "{SUBMISSION_SELECT} WHERE s.assignment_id = $1 AND s.user_id = $2"
    ))
    .bind(assignment_id)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?;

    match row {
        Some(row) => {
            let mut attachments = load_submission_attachments(&state.db, &[row.id])
                .await
                .unwrap_or_default();
            let files = attachments.remove(&row.id).unwrap_or_default();
            let entry = build_submission_entry(
                &state.db,
                row,
                course_id,
                files,
                &query,
                &base_url,
                SubmissionCaller {
                    id: auth.id,
                    holds_grading_right: caller_holds_grading_right,
                    is_course_student: is_course_student(&state.db, course_id, auth.id).await?,
                },
            )
            .await?;
            Ok(canvas_json_response(canvas_json(&entry)))
        }
        None => {
            // Canvas `submission` creates a stub for gradeable students who
            // have never submitted — mirrors `find_or_create_submission`.
            let enrolled: bool = sqlx::query_scalar(
                r#"
                SELECT EXISTS (
                    SELECT 1 FROM enrollments
                    WHERE course_id = $1 AND user_id = $2
                      AND role = 'student' AND workflow_state <> 'deleted'
                )
                "#,
            )
            .bind(course_id)
            .bind(user_id)
            .fetch_one(&state.db)
            .await?;

            if !enrolled {
                return Err(ApiError::NotFound);
            }

            let missing = unsubmitted_is_missing(&state.db, assignment_id).await?;
            let unsubmitted =
                SubmissionJson::unsubmitted(course_id, assignment_id, user_id, &base_url, missing);
            Ok(canvas_json_response(canvas_json(&unsubmitted)))
        }
    }
}

async fn section_update_submission(
    State(state): State<AppState>,
    Path((section_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    RawQuery(_raw_query): RawQuery,
    headers: HeaderMap,
    auth: AuthUser,
    ApiJson(payload): ApiJson<serde_json::Value>,
) -> Result<Response, ApiError> {
    let base_url = request_base_url(&headers);
    let course_id = load_section_course(&state.db, section_id).await?;
    ensure_section_user(&state.db, section_id, user_id).await?;

    // Canvas' section twin of `submissions_api#update`: the section's course
    // is the context the rights are checked against.
    update_submission(
        &state,
        course_id,
        assignment_id,
        user_id,
        &auth,
        &payload,
        &base_url,
    )
    .await
}

async fn section_show_anonymous_submission(
    State(state): State<AppState>,
    Path((section_id, assignment_id, anonymous_id)): Path<(i64, i64, String)>,
    auth: AuthUser,
) -> Result<Json<AnonymousSubmission>, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    let row: Option<AnonymousSubmissionRow> = sqlx::query_as(&format!(
        "{ANONYMOUS_SUBMISSION_SELECT} \
         WHERE s.assignment_id = $1 AND s.anonymous_id = $2 \
           AND s.user_id IN (SELECT user_id FROM enrollments \
                              WHERE course_section_id = $3 \
                                AND workflow_state <> 'deleted')"
    ))
    .bind(assignment_id)
    .bind(&anonymous_id)
    .bind(section_id)
    .fetch_optional(&state.db)
    .await?;

    let row = row.ok_or(ApiError::NotFound)?;

    if auth.id != row.user_id
        && !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await?
    {
        return Err(ApiError::Forbidden);
    }

    Ok(Json(AnonymousSubmission::from_row(row, course_id)))
}

async fn section_update_anonymous_submission(
    State(state): State<AppState>,
    Path((section_id, assignment_id, anonymous_id)): Path<(i64, i64, String)>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<AnonymousSubmissionUpdate>,
) -> Result<Json<AnonymousSubmission>, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let submission_id: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT s.id FROM submissions s
        WHERE s.assignment_id = $1 AND s.anonymous_id = $2
          AND s.user_id IN (SELECT user_id FROM enrollments
                             WHERE course_section_id = $3
                               AND workflow_state <> 'deleted')
        "#,
    )
    .bind(assignment_id)
    .bind(&anonymous_id)
    .bind(section_id)
    .fetch_optional(&state.db)
    .await?;
    let submission_id = submission_id.ok_or(ApiError::NotFound)?;

    // Canvas writes a grade only when the request carries one
    // (`submission[:grade] || submission[:excuse]`,
    // `canvas-src/app/controllers/submissions_api_controller.rb:945-953`); a
    // request without a grade creates the submission and changes nothing
    // else.
    if let Some(score) = payload.grade() {
        sqlx::query(
            r#"
            UPDATE submissions
            SET score = $2,
                grade = $3,
                excused = false,
                graded_at = now(),
                grader_id = $4,
                workflow_state = 'graded',
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(submission_id)
        .bind(score)
        // Canvas stores the grade TEXT next to the score:
        // `assignment.score_to_grade(score, grade)`
        // (`canvas-src/app/models/abstract_assignment.rb:1793-1832`).
        .bind(score_text(score))
        .bind(auth.id)
        .execute(&state.db)
        .await?;
    }

    let row: AnonymousSubmissionRow =
        sqlx::query_as(&format!("{ANONYMOUS_SUBMISSION_SELECT} WHERE s.id = $1"))
            .bind(submission_id)
            .fetch_one(&state.db)
            .await?;

    Ok(Json(AnonymousSubmission::from_row(row, course_id)))
}

async fn create_submission_file(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id_raw)): Path<(i64, i64, String)>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<SubmissionFileRequest>,
) -> Result<(StatusCode, Json<SubmissionAttachment>), ApiError> {
    let user_id = resolve_user_id_param(&user_id_raw, auth.id)?;
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    ensure_student_in_course(&state.db, course_id, user_id).await?;

    if auth.id != user_id && !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas `infer_upload_filename`
    // (`canvas-src/lib/api/v1/attachment.rb:244-248`):
    // `params[:name] || params[:filename] || infer_filename_from_url(params[:url])`.
    let filename = payload
        .filename
        .or(payload.name)
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());

    let Some(filename) = filename else {
        // Canvas' preflight raises here — `assert_attachment` is a
        // `before_validation` (`canvas-src/app/models/attachment.rb:140`) and
        // it throws `:abort` without a file name — and the generic handler
        // answers 500 (`canvas-src/app/controllers/application_controller.rb:2321`).
        // The port does not answer 422 here: a request with no file is not a
        // validation error in Canvas, it is an unhandled exception.
        return Err(ApiError::canvas_internal_error_with_report(
            next_error_report_id().to_string(),
        ));
    };
    let display_name = payload
        .display_name
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| filename.clone());
    let content_type = payload
        .content_type
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "application/octet-stream".to_string());
    let size = payload.size.unwrap_or(0).max(0);

    let submission_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO submissions (assignment_id, user_id)
        VALUES ($1, $2)
        ON CONFLICT (assignment_id, user_id)
        DO UPDATE SET updated_at = submissions.updated_at
        RETURNING id
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .fetch_one(&state.db)
    .await?;

    let attachment: SubmissionAttachment = sqlx::query_as(
        r#"
        INSERT INTO submission_files
            (submission_id, user_id, filename, display_name, content_type, size)
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING id, filename, display_name, content_type, size, created_at, updated_at
        "#,
    )
    .bind(submission_id)
    .bind(user_id)
    .bind(&filename)
    .bind(&display_name)
    .bind(&content_type)
    .bind(size)
    .fetch_one(&state.db)
    .await?;

    // Canvas' upload preflight submits the assignment by default.
    if payload.submit_assignment.unwrap_or(true) {
        sqlx::query(
            r#"
            UPDATE submissions
            SET submission_type = 'online_upload',
                submitted_at = now(),
                workflow_state = CASE WHEN score IS NULL THEN 'submitted' ELSE 'graded' END,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(submission_id)
        .execute(&state.db)
        .await?;
    }

    Ok((StatusCode::CREATED, Json(attachment)))
}

// ---------------------------------------------------------------------------
// Canvas nested route aliases
// ---------------------------------------------------------------------------

async fn course_get_assignment(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Assignment>, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    get_assignment(State(state), Path(assignment_id), auth).await
}

async fn course_update_assignment(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<UpdateAssignment>,
) -> Result<Json<Assignment>, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    update_assignment(State(state), Path(assignment_id), auth, Json(payload)).await
}

async fn course_delete_assignment(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    delete_assignment(State(state), Path(assignment_id), auth).await
}

async fn course_list_submissions(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    let base_url = request_base_url(&headers);
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    // Canvas `SubmissionsApiController#index` ->
    // `authorized_action(@context, @current_user, [:manage_grades,
    // :view_all_grades])` (`app/controllers/submissions_api_controller.rb:256`).
    require_grading_right(&state.db, auth.id, course_id).await?;

    let query = parse_include_query(raw_query.as_deref());
    let entries = list_submissions_for_context(
        &state,
        course_id,
        assignment_id,
        None,
        &query,
        &base_url,
        auth.id,
    )
    .await?;
    Ok(canvas_json_response(canvas_json(&entries)))
}

/// Canvas `SubmissionsApiController#index`
/// (`app/controllers/submissions_api_controller.rb:255-309`).
///
/// The action needs `manage_grades` or `view_all_grades` on the context
/// (line 256) and then answers one `submission_json` per submission of the
/// assignment, for the students of the context, ordered by user id
/// (line 285). A section context answers for the section's students only.
async fn list_submissions_for_context(
    state: &AppState,
    course_id: i64,
    assignment_id: i64,
    section_id: Option<i64>,
    query: &SubmissionListQuery,
    base_url: &str,
    caller_id: i64,
) -> Result<Vec<SubmissionJson>, ApiError> {
    // Canvas' `student_enrollments` scope is the context's students
    // (`app/models/course.rb`, `app/models/section.rb`).
    let student_ids: Vec<i64> = match section_id {
        Some(section_id) => {
            sqlx::query_scalar(
                r#"
                SELECT DISTINCT user_id FROM enrollments
                WHERE course_section_id = $1 AND role = 'student'
                  AND workflow_state <> 'deleted'
                ORDER BY user_id
                "#,
            )
            .bind(section_id)
            .fetch_all(&state.db)
            .await?
        }
        None => {
            sqlx::query_scalar(
                r#"
                SELECT DISTINCT user_id FROM enrollments
                WHERE course_id = $1 AND role = 'student'
                  AND workflow_state <> 'deleted'
                ORDER BY user_id
                "#,
            )
            .bind(course_id)
            .fetch_all(&state.db)
            .await?
        }
    };

    if student_ids.is_empty() {
        return Ok(Vec::new());
    }

    let rows: Vec<SubmissionRow> = sqlx::query_as(&format!(
        "{SUBMISSION_SELECT} WHERE s.assignment_id = $1 AND s.user_id = ANY($2) ORDER BY s.user_id"
    ))
    .bind(assignment_id)
    .bind(&student_ids)
    .fetch_all(&state.db)
    .await?;

    let submission_ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let mut attachments = load_submission_attachments(&state.db, &submission_ids).await?;
    // The route needs the grading right (`require_grading_right`), so the
    // caller reads the grades — and the comments, hidden ones included,
    // unless the caller is a student of the course
    // (`Submission#comments_excluding_drafts_for`).
    let caller_is_course_student = is_course_student(&state.db, course_id, caller_id).await?;

    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        let files = attachments.remove(&row.id).unwrap_or_default();
        entries.push(
            build_submission_entry(
                &state.db,
                row,
                course_id,
                files,
                query,
                base_url,
                SubmissionCaller {
                    id: caller_id,
                    holds_grading_right: true,
                    is_course_student: caller_is_course_student,
                },
            )
            .await?,
        );
    }
    Ok(entries)
}

async fn course_create_submission(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<CreateSubmission>,
) -> Result<(StatusCode, Json<Submission>), ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    create_submission(State(state), Path(assignment_id), auth, Json(payload)).await
}

async fn course_grade_submission(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id_raw)): Path<(i64, i64, String)>,
    headers: HeaderMap,
    auth: AuthUser,
    ApiJson(payload): ApiJson<serde_json::Value>,
) -> Result<Response, ApiError> {
    let base_url = request_base_url(&headers);
    let user_id = resolve_user_id_param(&user_id_raw, auth.id)?;
    update_submission(
        &state,
        course_id,
        assignment_id,
        user_id,
        &auth,
        &payload,
        &base_url,
    )
    .await
}

/// Canvas `SubmissionsApiController#update`
/// (`app/controllers/submissions_api_controller.rb:873-1094`).
///
/// The action asks for the `:grade` right when the request carries a
/// `submission` or a `rubric_assessment` parameter, and for the weaker
/// `:comment` right otherwise (`:899-903`). The two rights are different:
/// `:grade` is `manage_grades` on the assignment's context, while
/// `:comment` is the submission's own student or anybody with
/// `manage_grades` (`app/models/submission.rb:599`, `:613`).
///
/// A request that carries no grade writes nothing and still answers the
/// submission (`:947-950`).
async fn update_submission(
    state: &AppState,
    course_id: i64,
    assignment_id: i64,
    user_id: i64,
    auth: &AuthUser,
    payload: &serde_json::Value,
    base_url: &str,
) -> Result<Response, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    let assignment = load_moderated_assignment(&state.db, course_id, assignment_id).await?;
    let submission_params = payload
        .get("submission")
        .and_then(|value| value.as_object());
    let posted_grade = submission_params.and_then(|params| params.get("posted_grade"));
    let provisional =
        json_value_to_boolean(submission_params.and_then(|params| params.get("provisional")));
    let final_flag =
        json_value_to_boolean(submission_params.and_then(|params| params.get("final")));

    // Canvas rejects a non-provisional posted_grade on a moderated,
    // unpublished assignment (render_unauthorized_action) before it resolves
    // the user (`:891-897`).
    if let Some(grade) = posted_grade {
        if !grade.is_null()
            && !provisional
            && assignment.moderated_grading
            && !assignment.grades_published()
        {
            return Err(ApiError::Unauthorized);
        }
    }

    ensure_student_in_course(&state.db, course_id, user_id).await?;

    let rubric_assessment = payload
        .get("rubric_assessment")
        .and_then(|value| value.as_object());
    let wants_grade = submission_params.is_some() || rubric_assessment.is_some();

    if wants_grade {
        // Canvas requires :grade, i.e. `manage_grades` on the course
        // (`app/models/submission.rb:615-618`).
        require_course_permission(&state.db, auth.id, course_id, "manage_grades").await?;
    } else if auth.id != user_id {
        // `:comment` is the submission's own student, or anybody with
        // `manage_grades` (`app/models/submission.rb:599`, `:613`).
        require_course_permission(&state.db, auth.id, course_id, "manage_grades").await?;
    }

    if provisional {
        let value = grade_submission_provisional(
            state.clone(),
            assignment,
            user_id,
            auth.clone(),
            payload,
            posted_grade,
            final_flag,
        )
        .await?;
        return Ok(canvas_json_response(canvas_json(&value.0)));
    }

    // Canvas creates the submission row when the student has none
    // (`find_or_create_by!`, `:905`).
    sqlx::query(
        r#"
        INSERT INTO submissions (assignment_id, user_id)
        VALUES ($1, $2)
        ON CONFLICT (assignment_id, user_id) DO NOTHING
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .execute(&state.db)
    .await?;

    let update = resolve_submission_update(payload)?;
    write_submission_update(
        &state.db,
        assignment_id,
        user_id,
        auth.id,
        update,
        course_id,
    )
    .await?;

    // The caller reads the grade in the answer like Canvas'
    // `Submission#user_can_read_grade?`: the grader passed the `manage_grades`
    // gate above; the submission's own student — who may have reached this
    // point with a comment-only request — only reads a posted grade.
    let caller_holds_grading_right = wants_grade
        || auth.id != user_id
        || holds_grading_right(&state.db, auth.id, course_id).await?;

    let entry = render_submission_update(
        state,
        course_id,
        assignment_id,
        user_id,
        base_url,
        auth.id,
        caller_holds_grading_right,
    )
    .await?;
    Ok(canvas_json_response(canvas_json(&entry)))
}

async fn grade_submission_provisional(
    state: AppState,
    assignment: ModeratedAssignment,
    user_id: i64,
    auth: AuthUser,
    payload: &serde_json::Value,
    posted_grade: Option<&serde_json::Value>,
    final_flag: bool,
) -> Result<Json<serde_json::Value>, ApiError> {
    // find_or_create_submission — the row exists afterwards, ungraded.
    let inserted: Option<Submission> = sqlx::query_as(
        r#"
        INSERT INTO submissions (assignment_id, user_id)
        VALUES ($1, $2)
        ON CONFLICT (assignment_id, user_id) DO NOTHING
        RETURNING id, assignment_id, user_id, body, score::float8, submitted_at,
                  created_at, updated_at
        "#,
    )
    .bind(assignment.id)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?;
    let submission: Submission = match inserted {
        Some(submission) => submission,
        None => {
            sqlx::query_as(
                r#"
                SELECT id, assignment_id, user_id, body, score::float8, submitted_at,
                       created_at, updated_at
                FROM submissions WHERE assignment_id = $1 AND user_id = $2
                "#,
            )
            .bind(assignment.id)
            .bind(user_id)
            .fetch_one(&state.db)
            .await?
        }
    };
    let submission_id = submission.id;

    // Canvas: submission[:final] = value_to_boolean(final) &&
    // permits_moderation? — silently downgraded without the right.
    let wants_final = final_flag && permits_moderation(&state.db, &assignment, auth.id).await?;

    // The grade itself (posted_grade path); `None` means a comment-only or
    // empty provisional request.
    let score = match posted_grade {
        None => None,
        Some(value) => parse_grade_value(value)?,
    };

    // ensure_grader_can_adjudicate: every provisional grade occupies a grader
    // slot on a moderated assignment (moderation_graders row, slot_taken).
    if assignment.moderated_grading {
        ensure_grader_slot(&state.db, &assignment, auth.id).await?;
    }

    let comment_text = payload
        .get("comment")
        .and_then(|value| value.get("text_comment"))
        .and_then(|value| value.as_str());

    if score.is_some() || comment_text.is_some() {
        if let Some(score_value) = score {
            // find_or_create_provisional_grade!(grader, grade:, score:,
            // final:) — grade defaults to the points-form string (Canvas
            // score_to_grade for grading_type "points").
            let grade_text = format_points_grade(score_value);
            upsert_provisional_grade(
                &state.db,
                &assignment,
                &auth,
                submission_id,
                wants_final,
                Some(score_value),
                Some(grade_text),
            )
            .await?;
        } else {
            // Comment-only provisional: a gradeless provisional row owned by
            // the commenter (graded_at stays NULL), with the comment attached.
            let pg = upsert_provisional_grade(
                &state.db,
                &assignment,
                &auth,
                submission_id,
                false,
                None,
                None,
            )
            .await?;
            if let Some(text) = comment_text {
                sqlx::query(
                    r#"
                    INSERT INTO submission_comments
                        (submission_id, author_id, comment, provisional_grade_id)
                    VALUES ($1, $2, $3, $4)
                    "#,
                )
                .bind(submission_id)
                .bind(auth.id)
                .bind(text)
                .bind(pg.id)
                .execute(&state.db)
                .await?;
            }
        }
        // Canvas touches the submission when a provisional grade is saved.
        sqlx::query("UPDATE submissions SET updated_at = now() WHERE id = $1")
            .bind(submission_id)
            .execute(&state.db)
            .await?;
    }

    // Response: the submission plus provisional_grades when the assignment is
    // moderated (Canvas adds the include when the request was provisional).
    let mut value =
        serde_json::to_value(&submission).map_err(|e| ApiError::BadRequest(e.to_string()))?;
    if assignment.moderated_grading {
        let submission_ref = ProvisionalSubmissionRef {
            id: submission_id,
            user_id,
            anonymous_id: None,
            submitted_at: Some(submission.submitted_at),
        };
        // The anonymous id matters when names are hidden; fetch it.
        let anonymous_id: Option<String> =
            sqlx::query_scalar("SELECT anonymous_id FROM submissions WHERE id = $1")
                .bind(submission_id)
                .fetch_one(&state.db)
                .await?;
        let submission_ref = ProvisionalSubmissionRef {
            anonymous_id,
            ..submission_ref
        };
        value["provisional_grades"] = serde_json::json!(
            submission_provisional_grades_json(
                &state.db,
                assignment.course_id,
                &assignment,
                &submission_ref,
                auth.id,
                &auth,
            )
            .await?
        );
    }
    Ok(Json(value))
}

async fn ensure_grader_slot(
    pool: &PgPool,
    assignment: &ModeratedAssignment,
    grader_id: i64,
) -> Result<(), ApiError> {
    let existing: Option<(bool,)> = sqlx::query_as(
        "SELECT slot_taken FROM moderation_graders WHERE assignment_id = $1 AND user_id = $2",
    )
    .bind(assignment.id)
    .bind(grader_id)
    .fetch_optional(pool)
    .await?;

    let limit_reached = moderated_grader_limit_reached(pool, assignment).await?;

    match existing {
        None => {
            // create_moderation_grader(occupy_slot: true) with a fresh
            // 5-char anonymous id (Canvas Anonymity.generate_id).
            if limit_reached && assignment.final_grader_id != Some(grader_id) {
                return Err(ApiError::BadRequest(
                    "The maximum number of graders has been reached for this assignment.".into(),
                ));
            }
            insert_moderation_grader_slot(pool, assignment.id, grader_id).await?;
        }
        Some((slot_taken,)) => {
            if !slot_taken {
                if limit_reached && assignment.final_grader_id != Some(grader_id) {
                    return Err(ApiError::BadRequest(
                        "The maximum number of graders has been reached for this assignment."
                            .into(),
                    ));
                }
                sqlx::query(
                    "UPDATE moderation_graders SET slot_taken = TRUE, updated_at = now() \
                     WHERE assignment_id = $1 AND user_id = $2",
                )
                .bind(assignment.id)
                .bind(grader_id)
                .execute(pool)
                .await?;
            }
        }
    }
    Ok(())
}

async fn insert_moderation_grader_slot(
    pool: &PgPool,
    assignment_id: i64,
    grader_id: i64,
) -> Result<(), ApiError> {
    // Simple deterministic-enough generator without a dependency: mix the
    // assignment/grader ids and time into 5 chars of [A-Za-z0-9].
    for _ in 0..5 {
        let entropy = format!(
            "{}-{}-{}",
            assignment_id,
            grader_id,
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        );
        let hash = format!("{:x}", fnv1a_hash(&entropy));
        let candidate: String = hash.chars().take(5).collect();
        if candidate.len() == 5 && candidate.chars().all(|c| c.is_ascii_alphanumeric()) {
            let inserted = sqlx::query(
                r#"
                INSERT INTO moderation_graders (assignment_id, user_id, anonymous_id, slot_taken)
                VALUES ($1, $2, $3, TRUE)
                ON CONFLICT (assignment_id, user_id) DO NOTHING
                "#,
            )
            .bind(assignment_id)
            .bind(grader_id)
            .bind(&candidate)
            .execute(pool)
            .await?;
            if inserted.rows_affected() > 0 {
                return Ok(());
            }
        }
    }
    Err(ApiError::Db(
        "could not allocate grader anonymous id".into(),
    ))
}

/// A tiny FNV-1a hash standing in for a random id source.
fn fnv1a_hash(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Canvas `round_if_whole(score).to_s` for the default points grading type:
/// whole numbers lose the decimal ("90"), others keep it ("88.5").
fn format_points_grade(score: f64) -> String {
    if score.trunc() == score && score.abs() < 1e15 {
        format!("{}", score as i64)
    } else {
        format!("{score}")
    }
}

async fn upsert_provisional_grade(
    pool: &PgPool,
    assignment: &ModeratedAssignment,
    auth: &AuthUser,
    submission_id: i64,
    final_grade: bool,
    score: Option<f64>,
    grade: Option<String>,
) -> Result<ProvisionalGradeRow, ApiError> {
    if final_grade {
        // must_have_non_final_provisional_grade_to_create_final
        let non_final: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM provisional_grades WHERE submission_id = $1 AND NOT final",
        )
        .bind(submission_id)
        .fetch_optional(pool)
        .await?;
        if non_final.is_none() {
            return Err(ApiError::BadRequest(
                "Cannot give a final mark for a student with no other provisional grades".into(),
            ));
        }
    }

    let existing: Option<ProvisionalGradeRow> = if final_grade {
        sqlx::query_as(
            r#"
            SELECT id, submission_id, scorer_id, score::float8, grade, graded_at,
                   final AS is_final, graded_anonymously, created_at
            FROM provisional_grades WHERE submission_id = $1 AND final
            "#,
        )
        .bind(submission_id)
        .fetch_optional(pool)
        .await?
    } else {
        sqlx::query_as(
            r#"
            SELECT id, submission_id, scorer_id, score::float8, grade, graded_at,
                   final AS is_final, graded_anonymously, created_at
            FROM provisional_grades WHERE submission_id = $1 AND NOT final AND scorer_id = $2
            "#,
        )
        .bind(submission_id)
        .bind(auth.id)
        .fetch_optional(pool)
        .await?
    };

    // set_graded_at: graded_at is set whenever a grade or score is recorded.
    let graded_at = if score.is_some() || grade.is_some() {
        Some(Utc::now())
    } else {
        None
    };

    let was_existing = existing.is_some();
    let saved: ProvisionalGradeRow = match existing {
        Some(existing) => {
            // update_provisional_grade: a selected provisional grade cannot
            // be modified by its scorer (only the final grader may).
            if score.is_some() || grade.is_some() {
                let selected: Option<(i32,)> = sqlx::query_as(
                    r#"
                    SELECT 1 FROM moderated_grading_selections
                    WHERE selected_provisional_grade_id = $1
                    "#,
                )
                .bind(existing.id)
                .fetch_optional(pool)
                .await?;
                if selected.is_some() && assignment.final_grader_id != Some(auth.id) {
                    return Err(ApiError::BadRequest(
                        "provisional grade has already been selected".into(),
                    ));
                }
            }
            sqlx::query_as(
                r#"
                UPDATE provisional_grades
                SET score = $2, grade = $3, graded_at = $4, final = $5, updated_at = now()
                WHERE id = $1
                RETURNING id, submission_id, scorer_id, score::float8, grade, graded_at,
                          final AS is_final, graded_anonymously, created_at
                "#,
            )
            .bind(existing.id)
            .bind(score)
            .bind(&grade)
            .bind(graded_at)
            .bind(final_grade)
            .fetch_one(pool)
            .await?
        }
        None => {
            // must_be_final_or_student_in_need_of_provisional_grade: a new
            // non-final grade requires a moderated-grader slot for the scorer.
            if !final_grade && !can_be_moderated_grader(pool, assignment, auth.id, auth).await? {
                return Err(ApiError::BadRequest(
                    "Student already has the maximum number of provisional grades".into(),
                ));
            }
            sqlx::query_as(
                r#"
                INSERT INTO provisional_grades
                    (submission_id, scorer_id, score, grade, graded_at, final)
                VALUES ($1, $2, $3, $4, $5, $6)
                RETURNING id, submission_id, scorer_id, score::float8, grade, graded_at,
                          final AS is_final, graded_anonymously, created_at
                "#,
            )
            .bind(submission_id)
            .bind(auth.id)
            .bind(score)
            .bind(&grade)
            .bind(graded_at)
            .bind(final_grade)
            .fetch_one(pool)
            .await?
        }
    };

    let event_type = if was_existing {
        "provisional_grade_updated"
    } else {
        "provisional_grade_created"
    };
    create_provisional_grade_event(
        pool,
        assignment.id,
        auth.id,
        submission_id,
        event_type,
        provisional_grade_event_payload(&saved),
    )
    .await?;

    Ok(saved)
}

// ---------------------------------------------------------------------------
// Moderated / provisional grading (Canvas ModerationSetController,
// ProvisionalGradesController, AnonymousProvisionalGradesController — #31)
// ---------------------------------------------------------------------------

/// Moderation-relevant assignment columns (Canvas `AbstractAssignment`).
#[derive(Debug, Clone)]
struct ModeratedAssignment {
    id: i64,
    course_id: i64,
    final_grader_id: Option<i64>,
    moderated_grading: bool,
    grades_published_at: Option<DateTime<Utc>>,
    grader_count: i32,
    grader_names_visible_to_final_grader: bool,
    grader_comments_visible_to_graders: bool,
    graders_anonymous_to_graders: bool,
    anonymous_grading: bool,
}

impl ModeratedAssignment {
    /// Canvas `AbstractAssignment#grades_published?`: `!moderated_grading? ||
    /// grades_published_at.present?`.
    fn grades_published(&self) -> bool {
        !self.moderated_grading || self.grades_published_at.is_some()
    }
}

async fn load_moderated_assignment(
    pool: &PgPool,
    course_id: i64,
    assignment_id: i64,
) -> Result<ModeratedAssignment, ApiError> {
    let row = sqlx::query_as::<
        _,
        (
            i64,
            Option<i64>,
            bool,
            Option<DateTime<Utc>>,
            i32,
            bool,
            bool,
            bool,
            bool,
        ),
    >(
        r#"
        SELECT id, final_grader_id, moderated_grading, grades_published_at, grader_count,
               grader_names_visible_to_final_grader, grader_comments_visible_to_graders,
               graders_anonymous_to_graders, anonymous_grading
        FROM assignments WHERE id = $1 AND course_id = $2
        "#,
    )
    .bind(assignment_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;

    let Some((
        id,
        final_grader_id,
        moderated_grading,
        grades_published_at,
        grader_count,
        grader_names_visible_to_final_grader,
        grader_comments_visible_to_graders,
        graders_anonymous_to_graders,
        anonymous_grading,
    )) = row
    else {
        return Err(ApiError::NotFound);
    };

    Ok(ModeratedAssignment {
        id,
        course_id,
        final_grader_id,
        moderated_grading,
        grades_published_at,
        grader_count,
        grader_names_visible_to_final_grader,
        grader_comments_visible_to_graders,
        graders_anonymous_to_graders,
        anonymous_grading,
    })
}

async fn account_membership_allows(
    pool: &PgPool,
    course_id: i64,
    user_id: i64,
) -> Result<bool, ApiError> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        WITH RECURSIVE account_chain AS (
            SELECT id, parent_account_id, 0 AS depth
            FROM accounts
            WHERE id = (SELECT account_id FROM courses WHERE id = $2)
              AND workflow_state <> 'deleted'
            UNION ALL
            SELECT parent.id, parent.parent_account_id, chain.depth + 1
            FROM accounts parent
            JOIN account_chain chain ON parent.id = chain.parent_account_id
            WHERE parent.workflow_state <> 'deleted'
              AND chain.depth < 10
        )
        SELECT 1
        FROM account_users au
        JOIN account_chain chain ON chain.id = au.account_id
        WHERE au.user_id = $1
        LIMIT 1
        "#,
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

async fn permits_moderation(
    pool: &PgPool,
    assignment: &ModeratedAssignment,
    user_id: i64,
) -> Result<bool, ApiError> {
    if assignment.final_grader_id == Some(user_id) {
        return Ok(true);
    }
    account_membership_allows(pool, assignment.course_id, user_id).await
}

async fn can_view_other_grader_identities(
    pool: &PgPool,
    assignment: &ModeratedAssignment,
    user_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if !check_teacher_or_admin(pool, user_id, assignment.course_id, auth).await? {
        return Ok(false);
    }
    if !(assignment.moderated_grading && !assignment.grades_published()) {
        return Ok(true);
    }
    if assignment.final_grader_id == Some(user_id) {
        return Ok(assignment.grader_names_visible_to_final_grader);
    }
    if account_membership_allows(pool, assignment.course_id, user_id).await? {
        return Ok(true);
    }
    if !assignment.grader_comments_visible_to_graders {
        return Ok(false);
    }
    Ok(!assignment.graders_anonymous_to_graders)
}

async fn moderated_grader_limit_reached(
    pool: &PgPool,
    assignment: &ModeratedAssignment,
) -> Result<bool, ApiError> {
    if !assignment.moderated_grading {
        return Ok(false);
    }
    let taken: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM moderation_graders
        WHERE assignment_id = $1 AND slot_taken
          AND ($2::bigint IS NULL OR user_id <> $2)
        "#,
    )
    .bind(assignment.id)
    .bind(assignment.final_grader_id)
    .fetch_one(pool)
    .await?;
    Ok(taken >= i64::from(assignment.grader_count))
}

async fn assignment_anonymize_students_moderated(
    pool: &PgPool,
    assignment: &ModeratedAssignment,
) -> Result<bool, ApiError> {
    if !assignment.anonymous_grading {
        return Ok(false);
    }
    if assignment.moderated_grading {
        return Ok(!assignment.grades_published());
    }
    // unposted_anonymous_submissions? — same proxy the pre-moderation helper
    // uses: the snapshot has no posted_at, so `graded_at IS NULL` marks the
    // submissions that still need posting.
    let unposted: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM submissions s
        JOIN enrollments e ON e.user_id = s.user_id
        WHERE s.assignment_id = $1 AND s.graded_at IS NULL
          AND e.course_id = $2 AND e.role = 'student'
          AND e.workflow_state NOT IN ('rejected', 'deleted')
        LIMIT 1
        "#,
    )
    .bind(assignment.id)
    .bind(assignment.course_id)
    .fetch_optional(pool)
    .await?;
    Ok(unposted.is_some())
}

async fn can_view_student_names(
    pool: &PgPool,
    assignment: &ModeratedAssignment,
    user_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if assignment_anonymize_students_moderated(pool, assignment).await? {
        return Ok(false);
    }
    check_teacher_or_admin(pool, user_id, assignment.course_id, auth).await
}

async fn can_be_moderated_grader(
    pool: &PgPool,
    assignment: &ModeratedAssignment,
    user_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if !check_teacher_or_admin(pool, user_id, assignment.course_id, auth).await? {
        return Ok(false);
    }
    if !moderated_grader_limit_reached(pool, assignment).await? {
        return Ok(true);
    }
    if assignment.final_grader_id == Some(user_id) {
        return Ok(true);
    }
    let slot: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM moderation_graders WHERE assignment_id = $1 AND user_id = $2 AND slot_taken"#,
    )
    .bind(assignment.id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    Ok(slot.is_some())
}

async fn grader_ids_to_anonymous_ids(
    pool: &PgPool,
    assignment_id: i64,
) -> Result<HashMap<i64, String>, ApiError> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT user_id, anonymous_id FROM moderation_graders WHERE assignment_id = $1",
    )
    .bind(assignment_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

/// One `provisional_grades` row (Canvas `ModeratedGrading::ProvisionalGrade`).
#[derive(Debug, Clone, sqlx::FromRow)]
struct ProvisionalGradeRow {
    id: i64,
    submission_id: i64,
    scorer_id: i64,
    score: Option<f64>,
    grade: Option<String>,
    graded_at: Option<DateTime<Utc>>,
    #[sqlx(rename = "is_final")]
    final_grade: bool,
    graded_anonymously: Option<bool>,
    created_at: DateTime<Utc>,
}

/// Submission facts needed to serialize a provisional grade.
#[derive(Debug, Clone, sqlx::FromRow)]
struct ProvisionalSubmissionRef {
    id: i64,
    user_id: i64,
    anonymous_id: Option<String>,
    submitted_at: Option<DateTime<Utc>>,
}

/// Canvas `value_to_boolean` for JSON payload values: booleans pass through,
/// strings/numbers use Canvas's truthy spellings, anything else is false.
fn json_value_to_boolean(value: Option<&serde_json::Value>) -> bool {
    match value {
        Some(serde_json::Value::Bool(flag)) => *flag,
        Some(serde_json::Value::String(text)) => matches!(
            text.trim().to_ascii_lowercase().as_str(),
            "true" | "t" | "1" | "yes" | "y" | "on"
        ),
        Some(serde_json::Value::Number(number)) => {
            number.as_f64().map(|value| value != 0.0).unwrap_or(false)
        }
        _ => false,
    }
}

/// Canvas `lib/api/v1/submission.rb#provisional_grade_json`:
/// `grade_attributes` (`grade`, `score`, `graded_at`, `scorer_id`, `final`,
/// `graded_anonymously`, `provisional_grade_id`,
/// `grade_matches_current_submission`, `entered_score`, `entered_grade`) plus
/// `speedgrader_url`. When the caller cannot see grader identities,
/// `scorer_id` is replaced by `anonymous_grader_id`.
fn provisional_grade_json(
    course_id: i64,
    assignment_id: i64,
    submission: &ProvisionalSubmissionRef,
    pg: &ProvisionalGradeRow,
    can_view_names: bool,
    can_view_grader_identities: bool,
    grader_anonymous_ids: &HashMap<i64, String>,
) -> serde_json::Value {
    let grade_matches_current_submission = submission.submitted_at.is_none()
        || pg.graded_at.is_none()
        || submission.submitted_at <= pg.graded_at;

    let speedgrader_url = if can_view_names {
        format!(
            "/courses/{course_id}/gradebook/speed_grader?assignment_id={assignment_id}&student_id={}",
            submission.user_id
        )
    } else {
        format!(
            "/courses/{course_id}/gradebook/speed_grader?assignment_id={assignment_id}&anonymous_id={}",
            submission.anonymous_id.as_deref().unwrap_or("")
        )
    };

    let mut json = serde_json::json!({
        "grade": pg.grade,
        "score": pg.score,
        "graded_at": pg.graded_at,
        "final": pg.final_grade,
        "graded_anonymously": pg.graded_anonymously,
        "provisional_grade_id": pg.id,
        "grade_matches_current_submission": grade_matches_current_submission,
        "entered_score": pg.score,
        "entered_grade": pg.grade,
        "speedgrader_url": speedgrader_url,
    });

    if can_view_grader_identities {
        json["scorer_id"] = serde_json::json!(pg.scorer_id);
    } else {
        json["anonymous_grader_id"] = serde_json::json!(grader_anonymous_ids.get(&pg.scorer_id));
    }

    json
}

async fn submission_provisional_grades_json(
    pool: &PgPool,
    course_id: i64,
    assignment: &ModeratedAssignment,
    submission: &ProvisionalSubmissionRef,
    current_user_id: i64,
    auth: &AuthUser,
) -> Result<Vec<serde_json::Value>, ApiError> {
    let mut rows: Vec<ProvisionalGradeRow> = sqlx::query_as(
        r#"
        SELECT id, submission_id, scorer_id, score::float8, grade, graded_at,
               final AS is_final, graded_anonymously, created_at
        FROM provisional_grades WHERE submission_id = $1
        "#,
    )
    .bind(submission.id)
    .fetch_all(pool)
    .await?;

    let is_moderator = permits_moderation(pool, assignment, current_user_id).await?;
    if is_moderator {
        // sort_by { |pg| pg.final ? CanvasSort::Last : pg.created_at }:
        // created_at ascending with the final grade moved to the end.
        rows.sort_by(|a, b| match (a.final_grade, b.final_grade) {
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            _ => a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)),
        });
    } else {
        rows.retain(|pg| pg.scorer_id == current_user_id);
    }

    let can_view_names = can_view_student_names(pool, assignment, current_user_id, auth).await?;
    let can_view_identities =
        can_view_other_grader_identities(pool, assignment, current_user_id, auth).await?;
    let anonymous_ids = if can_view_identities {
        HashMap::new()
    } else {
        grader_ids_to_anonymous_ids(pool, assignment.id).await?
    };

    let list = rows
        .iter()
        .map(|pg| {
            provisional_grade_json(
                course_id,
                assignment.id,
                submission,
                pg,
                can_view_names,
                can_view_identities,
                &anonymous_ids,
            )
        })
        .collect();
    Ok(list)
}

async fn visible_student_ids(pool: &PgPool, course_id: i64) -> Result<Vec<i64>, ApiError> {
    let ids: Vec<i64> = sqlx::query_scalar(
        r#"
        SELECT DISTINCT e.user_id FROM enrollments e
        WHERE e.course_id = $1 AND e.role = 'student'
          AND e.workflow_state NOT IN ('rejected', 'deleted')
        "#,
    )
    .bind(course_id)
    .fetch_all(pool)
    .await?;
    Ok(ids)
}

async fn append_provisional_grades_include(
    pool: &PgPool,
    moderated_includes: &HashMap<i64, ModeratedAssignment>,
    submission_id: Option<i64>,
    course_id: i64,
    current_user_id: i64,
    auth: &AuthUser,
) -> Result<Option<serde_json::Value>, ApiError> {
    let Some(submission_id) = submission_id else {
        return Ok(None);
    };
    if moderated_includes.is_empty() {
        return Ok(None);
    }
    let submission_ref: Option<ProvisionalSubmissionRef> = sqlx::query_as(
        r#"SELECT id, user_id, anonymous_id, submitted_at FROM submissions WHERE id = $1"#,
    )
    .bind(submission_id)
    .fetch_optional(pool)
    .await?;
    let Some(submission_ref) = submission_ref else {
        return Ok(None);
    };
    // The submission's assignment must be one of the moderated ones.
    let assignment_id: Option<i64> =
        sqlx::query_scalar("SELECT assignment_id FROM submissions WHERE id = $1")
            .bind(submission_id)
            .fetch_one(pool)
            .await?;
    let Some(assignment) = assignment_id.and_then(|id| moderated_includes.get(&id)) else {
        return Ok(None);
    };
    Ok(Some(serde_json::json!(
        submission_provisional_grades_json(
            pool,
            course_id,
            assignment,
            &submission_ref,
            current_user_id,
            auth,
        )
        .await?
    )))
}

/// Parse an id array (`student_ids[]`, `provisional_grade_ids[]`) from a
/// JSON or form-encoded body (Canvas accepts both shapes; same approach as
/// `parse_submission_id_list`). Form values repeat the key or use commas.
fn parse_body_id_list(body: &[u8], key_name: &str) -> Result<Vec<i64>, ApiError> {
    if body.is_empty() {
        return Ok(Vec::new());
    }

    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(body) {
        let Some(object) = json.as_object() else {
            return Ok(Vec::new());
        };
        if let Some(value) = object.get(key_name) {
            let items: Vec<&serde_json::Value> = match value {
                serde_json::Value::Array(items) => items.iter().collect(),
                other => vec![other],
            };
            return Ok(items.into_iter().filter_map(json_id).collect());
        }
        return Ok(Vec::new());
    }

    let body = String::from_utf8_lossy(body);
    let mut ids = Vec::new();
    for pair in body.split('&') {
        let Some((raw_key, raw_value)) = pair.split_once('=') else {
            continue;
        };
        let key = decode_query_component(raw_key).to_ascii_lowercase();
        let key = key.strip_suffix("[]").unwrap_or(key.as_str()).to_string();
        if key != key_name {
            continue;
        }
        for part in decode_query_component(raw_value).split(',') {
            if let Ok(id) = part.trim().parse::<i64>() {
                ids.push(id);
            }
        }
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

/// A user row of the moderation set (Canvas users_json payload in the
/// snapshot's user shape).
#[derive(Debug, Clone, sqlx::FromRow)]
struct ModerationSetUser {
    id: i64,
    name: String,
    sortable_name: Option<String>,
    email: String,
    role: String,
    created_at: DateTime<Utc>,
}

impl ModerationSetUser {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "name": self.name,
            "sortable_name": self.sortable_name.clone().unwrap_or_else(|| self.name.clone()),
            "email": self.email,
            "role": self.role,
            "created_at": self.created_at,
        })
    }
}

const MODERATION_SET_USER_SELECT: &str =
    "SELECT u.id, u.name, u.sortable_name, u.email, u.role, u.created_at FROM users u";

async fn moderation_set_index(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    let assignment = load_moderated_assignment(&state.db, course_id, assignment_id).await?;
    if !permits_moderation(&state.db, &assignment, auth.id).await? {
        return Err(ApiError::Unauthorized);
    }

    let rows: Vec<ModerationSetUser> = sqlx::query_as(&format!(
        "{MODERATION_SET_USER_SELECT} \
         WHERE u.id IN (
             SELECT student_id FROM moderated_grading_selections WHERE assignment_id = $1
         ) ORDER BY u.id"
    ))
    .bind(assignment_id)
    .fetch_all(&state.db)
    .await?;

    let users = rows.iter().map(ModerationSetUser::to_json).collect();
    Ok(Json(users))
}

async fn moderation_set_create(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
    body: Bytes,
) -> Result<Response, ApiError> {
    let assignment = load_moderated_assignment(&state.db, course_id, assignment_id).await?;
    if !permits_moderation(&state.db, &assignment, auth.id).await? {
        return Err(ApiError::Unauthorized);
    }

    let student_ids = parse_body_id_list(&body, "student_ids")?;
    if student_ids.is_empty() {
        // Canvas: render json: [], status: :bad_request
        return Ok((StatusCode::BAD_REQUEST, Json(Vec::<i64>::new())).into_response());
    }

    // The visible subset of the requested students (response + creation set).
    let visible: Vec<i64> = visible_student_ids(&state.db, course_id).await?;
    let visible_requested: Vec<i64> = student_ids
        .iter()
        .copied()
        .filter(|id| visible.contains(id))
        .collect();

    // incremental_create: insert selections only for students not yet in the
    // set (existing selections are kept — `ON CONFLICT DO NOTHING`).
    sqlx::query(
        r#"
        INSERT INTO moderated_grading_selections (assignment_id, student_id)
        SELECT $1, unnest($2::bigint[])
        ON CONFLICT (assignment_id, student_id) DO NOTHING
        "#,
    )
    .bind(assignment_id)
    .bind(&visible_requested)
    .execute(&state.db)
    .await?;

    let rows: Vec<ModerationSetUser> = sqlx::query_as(&format!(
        "{MODERATION_SET_USER_SELECT} WHERE u.id = ANY($1) ORDER BY u.id"
    ))
    .bind(&visible_requested)
    .fetch_all(&state.db)
    .await?;

    let users: Vec<serde_json::Value> = rows.iter().map(ModerationSetUser::to_json).collect();
    Ok(Json(users).into_response())
}

/// Canvas renders specific JSON bodies with non-200 statuses on the
/// moderation routes; `ApiError` stays plain text for generic failures.
fn canvas_message(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "message": message }))).into_response()
}

/// Canvas `ModeratedGrading::Selection#as_json` shape (plus the
/// `anonymous_id` swap when student names are hidden): the response of the
/// `select`/`bulk_select` routes.
fn selection_json(
    assignment_id: i64,
    student_id: i64,
    selected_provisional_grade_id: Option<i64>,
    can_view_names: bool,
    submission_anonymous_id: Option<&str>,
) -> serde_json::Value {
    if can_view_names {
        serde_json::json!({
            "assignment_id": assignment_id,
            "student_id": student_id,
            "selected_provisional_grade_id": selected_provisional_grade_id,
        })
    } else {
        serde_json::json!({
            "assignment_id": assignment_id,
            "anonymous_id": submission_anonymous_id,
            "selected_provisional_grade_id": selected_provisional_grade_id,
        })
    }
}

async fn create_moderation_event(
    pool: &PgPool,
    assignment_id: i64,
    user_id: i64,
    submission_id: Option<i64>,
    selected_provisional_grade_id: Option<i64>,
    student_id: i64,
) -> Result<(), ApiError> {
    sqlx::query(
        r#"
        INSERT INTO anonymous_or_moderation_events
            (assignment_id, user_id, submission_id, event_type, payload)
        VALUES ($1, $2, $3, 'provisional_grade_selected',
                jsonb_build_object('id', $4, 'student_id', $5))
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .bind(submission_id)
    .bind(selected_provisional_grade_id)
    .bind(student_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn create_provisional_grade_event(
    pool: &PgPool,
    assignment_id: i64,
    user_id: i64,
    submission_id: i64,
    event_type: &str,
    payload: serde_json::Value,
) -> Result<(), ApiError> {
    sqlx::query(
        r#"
        INSERT INTO anonymous_or_moderation_events
            (assignment_id, user_id, submission_id, event_type, payload)
        VALUES ($1, $2, $3, $4, $5)
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .bind(submission_id)
    .bind(event_type)
    .bind(payload)
    .execute(pool)
    .await?;
    Ok(())
}

/// The provisional-grade audit payload (Canvas AUDITABLE_ATTRIBUTES plus the
/// row id).
fn provisional_grade_event_payload(pg: &ProvisionalGradeRow) -> serde_json::Value {
    serde_json::json!({
        "id": pg.id,
        "score": pg.score,
        "grade": pg.grade,
        "graded_at": pg.graded_at,
        "final": pg.final_grade,
        "graded_anonymously": pg.graded_anonymously,
        "scorer_id": pg.scorer_id,
    })
}

async fn find_provisional_grade(
    pool: &PgPool,
    assignment_id: i64,
    provisional_grade_id: i64,
) -> Result<Option<ProvisionalGradeRow>, ApiError> {
    let pg: Option<ProvisionalGradeRow> = sqlx::query_as(
        r#"
        SELECT pg.id, pg.submission_id, pg.scorer_id, pg.score::float8, pg.grade,
               pg.graded_at, pg.final AS is_final, pg.graded_anonymously, pg.created_at
        FROM provisional_grades pg
        JOIN submissions s ON s.id = pg.submission_id
        WHERE pg.id = $1 AND s.assignment_id = $2
        "#,
    )
    .bind(provisional_grade_id)
    .bind(assignment_id)
    .fetch_optional(pool)
    .await?;
    Ok(pg)
}

async fn provisional_grades_select(
    State(state): State<AppState>,
    Path((course_id, assignment_id, provisional_grade_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    let assignment = load_moderated_assignment(&state.db, course_id, assignment_id).await?;
    if !permits_moderation(&state.db, &assignment, auth.id).await? {
        return Err(ApiError::Unauthorized);
    }

    let Some(pg) = find_provisional_grade(&state.db, assignment_id, provisional_grade_id).await?
    else {
        return Err(ApiError::NotFound);
    };

    let submission: ProvisionalSubmissionRef = sqlx::query_as(
        r#"SELECT id, user_id, anonymous_id, submitted_at FROM submissions WHERE id = $1"#,
    )
    .bind(pg.submission_id)
    .fetch_one(&state.db)
    .await?;

    let selection: Option<(i64, Option<i64>)> = sqlx::query_as(
        r#"
        SELECT id, selected_provisional_grade_id
        FROM moderated_grading_selections
        WHERE assignment_id = $1 AND student_id = $2
        "#,
    )
    .bind(assignment_id)
    .bind(submission.user_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((selection_id, _)) = selection else {
        return Ok(canvas_message(
            StatusCode::BAD_REQUEST,
            "student not in moderation set",
        ));
    };

    sqlx::query(
        r#"
        UPDATE moderated_grading_selections
        SET selected_provisional_grade_id = $2, updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(selection_id)
    .bind(provisional_grade_id)
    .execute(&state.db)
    .await?;

    create_moderation_event(
        &state.db,
        assignment_id,
        auth.id,
        Some(pg.submission_id),
        Some(provisional_grade_id),
        submission.user_id,
    )
    .await?;

    // Canvas touches the submission so SpeedGrader reloads the grades.
    sqlx::query("UPDATE submissions SET updated_at = now() WHERE id = $1")
        .bind(pg.submission_id)
        .execute(&state.db)
        .await?;

    let view_names = can_view_student_names(&state.db, &assignment, auth.id, &auth).await?;
    let json = selection_json(
        assignment_id,
        submission.user_id,
        Some(provisional_grade_id),
        view_names,
        submission.anonymous_id.as_deref(),
    );
    Ok(Json(json).into_response())
}

async fn provisional_grades_bulk_select(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
    body: Bytes,
) -> Result<Response, ApiError> {
    let assignment = load_moderated_assignment(&state.db, course_id, assignment_id).await?;
    if !permits_moderation(&state.db, &assignment, auth.id).await? {
        return Err(ApiError::Unauthorized);
    }

    let requested_ids = parse_body_id_list(&body, "provisional_grade_ids")?;
    // Canvas: @assignment.provisional_grades.where(id: ids) — ids from other
    // assignments are simply absent from the map.
    let mut grades: Vec<ProvisionalGradeRow> = Vec::new();
    for requested in &requested_ids {
        if let Some(pg) = find_provisional_grade(&state.db, assignment_id, *requested).await? {
            grades.push(pg);
        }
    }

    let submission_ids: Vec<i64> = grades.iter().map(|pg| pg.submission_id).collect();
    let submissions: Vec<ProvisionalSubmissionRef> = sqlx::query_as(
        r#"SELECT id, user_id, anonymous_id, submitted_at FROM submissions WHERE id = ANY($1)"#,
    )
    .bind(&submission_ids)
    .fetch_all(&state.db)
    .await?;
    let submissions_by_id: HashMap<i64, ProvisionalSubmissionRef> =
        submissions.into_iter().map(|s| (s.id, s)).collect();

    // Canvas builds {student_id => {...}} keyed by first appearance in the
    // request order (later ids for the same student win); the response keeps
    // that order.
    let mut student_order: Vec<i64> = Vec::new();
    let mut chosen: HashMap<i64, (i64, i64)> = HashMap::new(); // student -> (pg id, submission id)
    for requested in &requested_ids {
        let Some(pg) = grades.iter().find(|pg| pg.id == *requested) else {
            continue;
        };
        let Some(submission) = submissions_by_id.get(&pg.submission_id) else {
            continue;
        };
        if !chosen.contains_key(&submission.user_id) {
            student_order.push(submission.user_id);
        }
        chosen.insert(submission.user_id, (pg.id, pg.submission_id));
    }

    let selections: Vec<(i64, i64, Option<i64>)> = sqlx::query_as(
        r#"
        SELECT id, student_id, selected_provisional_grade_id
        FROM moderated_grading_selections
        WHERE assignment_id = $1 AND student_id = ANY($2)
        "#,
    )
    .bind(assignment_id)
    .bind(&student_order)
    .fetch_all(&state.db)
    .await?;
    let selections_by_student: HashMap<i64, (i64, Option<i64>)> = selections
        .into_iter()
        .map(|(id, student_id, selected)| (student_id, (id, selected)))
        .collect();

    // Canvas dereferences the selection inside the transaction; a student
    // without a selection row aborts the whole request (the transaction
    // rolls back and Rails answers 500).
    if let Some(student_id) = student_order
        .iter()
        .find(|student| !selections_by_student.contains_key(student))
    {
        return Err(ApiError::Db(format!(
            "student {student_id} not in moderation set"
        )));
    }

    let view_names = can_view_student_names(&state.db, &assignment, auth.id, &auth).await?;

    let mut json: Vec<serde_json::Value> = Vec::new();
    let mut changed_submission_ids: Vec<i64> = Vec::new();
    for student_id in student_order {
        let (provisional_grade_id, submission_id) = chosen[&student_id];
        let (selection_id, previous) = selections_by_student[&student_id];
        // Only changed selections are saved, returned, and generate events.
        if previous == Some(provisional_grade_id) {
            continue;
        }

        sqlx::query(
            r#"
            UPDATE moderated_grading_selections
            SET selected_provisional_grade_id = $2, updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(selection_id)
        .bind(provisional_grade_id)
        .execute(&state.db)
        .await?;

        create_moderation_event(
            &state.db,
            assignment_id,
            auth.id,
            Some(submission_id),
            Some(provisional_grade_id),
            student_id,
        )
        .await?;

        changed_submission_ids.push(submission_id);
        let submission = submissions_by_id[&submission_id].clone();
        json.push(selection_json(
            assignment_id,
            student_id,
            Some(provisional_grade_id),
            view_names,
            submission.anonymous_id.as_deref(),
        ));
    }

    // Canvas: Submission.where(id: changed).touch_all (SpeedGrader reload).
    sqlx::query("UPDATE submissions SET updated_at = now() WHERE id = ANY($1)")
        .bind(&changed_submission_ids)
        .execute(&state.db)
        .await?;

    Ok(Json(json).into_response())
}

/// How a status request addresses the student.
enum StudentRef {
    UserId(i64),
    AnonymousId(String),
}

/// Extract a single query-string value (first occurrence wins).
fn parse_query_value(raw_query: Option<&str>, key: &str) -> Option<String> {
    for pair in raw_query.unwrap_or_default().split('&') {
        let Some((raw_key, raw_value)) = pair.split_once('=') else {
            continue;
        };
        let decoded_key = decode_query_component(raw_key);
        let decoded_key = decoded_key.strip_suffix("[]").unwrap_or(&decoded_key);
        if decoded_key == key {
            return Some(decode_query_component(raw_value));
        }
    }
    None
}

async fn provisional_grades_status_common(
    state: AppState,
    course_id: i64,
    assignment_id: i64,
    student_ref: StudentRef,
    last_updated_at: Option<String>,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    let assignment = load_moderated_assignment(&state.db, course_id, assignment_id).await?;

    // Canvas resolves the student's submission first (`find_by!` → 404),
    // before the course permission check.
    let submission: Option<ProvisionalSubmissionRef> = match &student_ref {
        StudentRef::UserId(user_id) => {
            sqlx::query_as(
                r#"SELECT id, user_id, anonymous_id, submitted_at FROM submissions
                   WHERE assignment_id = $1 AND user_id = $2"#,
            )
            .bind(assignment_id)
            .bind(user_id)
            .fetch_optional(&state.db)
            .await?
        }
        StudentRef::AnonymousId(anonymous_id) => {
            sqlx::query_as(
                r#"SELECT id, user_id, anonymous_id, submitted_at FROM submissions
                   WHERE assignment_id = $1 AND anonymous_id = $2"#,
            )
            .bind(assignment_id)
            .bind(anonymous_id)
            .fetch_optional(&state.db)
            .await?
        }
    };
    let Some(submission) = submission else {
        return Err(ApiError::NotFound);
    };

    // authorized_action(@context, [:manage_grades, :view_all_grades])
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Unauthorized);
    }

    if !assignment.moderated_grading {
        return Ok(canvas_message(
            StatusCode::BAD_REQUEST,
            "Assignment does not use moderated grading",
        ));
    }
    if assignment.grades_published() {
        return Ok(canvas_message(
            StatusCode::BAD_REQUEST,
            "Assignment grades have already been published",
        ));
    }

    let mut json = serde_json::json!({
        "needs_provisional_grade":
            can_be_moderated_grader(&state.db, &assignment, auth.id, &auth).await?,
    });

    let Some(last_updated_raw) = last_updated_at else {
        return Ok(Json(json).into_response());
    };

    // Canvas: submission&.updated_at.to_i == Time.zone.parse(...).to_i —
    // second precision; an unparseable timestamp never matches.
    let last_updated_epoch = chrono::DateTime::parse_from_rfc3339(&last_updated_raw)
        .ok()
        .map(|parsed| parsed.with_timezone(&Utc).timestamp());
    let submission_updated: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar("SELECT updated_at FROM submissions WHERE id = $1")
            .bind(submission.id)
            .fetch_one(&state.db)
            .await?;
    if submission_updated.map(|ts| ts.timestamp()) == last_updated_epoch {
        return Ok(Json(json).into_response());
    }
    if !permits_moderation(&state.db, &assignment, auth.id).await? {
        return Err(ApiError::Unauthorized);
    }

    let selection: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT selected_provisional_grade_id
        FROM moderated_grading_selections
        WHERE assignment_id = $1 AND student_id = $2
        "#,
    )
    .bind(assignment_id)
    .bind(submission.user_id)
    .fetch_optional(&state.db)
    .await?
    .flatten();

    let include_scorer_names =
        can_view_other_grader_identities(&state.db, &assignment, auth.id, &auth).await?;
    let view_names = can_view_student_names(&state.db, &assignment, auth.id, &auth).await?;
    let anonymous_ids = if include_scorer_names {
        HashMap::new()
    } else {
        grader_ids_to_anonymous_ids(&state.db, assignment_id).await?
    };

    // Canvas orders by id and splits the final grade into its own key.
    let rows: Vec<ProvisionalGradeRow> = sqlx::query_as(
        r#"
        SELECT id, submission_id, scorer_id, score::float8, grade, graded_at,
               final AS is_final, graded_anonymously, created_at
        FROM provisional_grades WHERE submission_id = $1 ORDER BY id
        "#,
    )
    .bind(submission.id)
    .fetch_all(&state.db)
    .await?;

    let mut provisional_grades: Vec<serde_json::Value> = Vec::new();
    let mut final_provisional_grade: Option<serde_json::Value> = None;
    for pg in &rows {
        let mut pg_json = provisional_grade_json(
            course_id,
            assignment_id,
            &submission,
            pg,
            view_names,
            include_scorer_names,
            &anonymous_ids,
        );
        pg_json["selected"] = serde_json::json!(selection == Some(pg.id));
        pg_json["readonly"] = serde_json::json!(!pg.final_grade && pg.scorer_id != auth.id);
        if include_scorer_names {
            let scorer_name: Option<(String,)> =
                sqlx::query_as("SELECT name FROM users WHERE id = $1")
                    .bind(pg.scorer_id)
                    .fetch_optional(&state.db)
                    .await?;
            if let Some((name,)) = scorer_name {
                pg_json["scorer_name"] = serde_json::json!(name);
            }
        }
        if pg.final_grade {
            final_provisional_grade = Some(pg_json);
        } else {
            provisional_grades.push(pg_json);
        }
    }
    json["provisional_grades"] = serde_json::json!(provisional_grades);
    if let Some(final_grade) = final_provisional_grade {
        json["final_provisional_grade"] = final_grade;
    }

    Ok(Json(json).into_response())
}

async fn provisional_grades_status(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    RawQuery(raw_query): RawQuery,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    // Canvas find_by!(user_id: params.fetch(:student_id)): a missing or
    // unknown student is a 404.
    let student_id =
        parse_query_value(raw_query.as_deref(), "student_id").and_then(|value| value.parse().ok());
    let Some(student_id) = student_id else {
        return Err(ApiError::NotFound);
    };
    provisional_grades_status_common(
        state,
        course_id,
        assignment_id,
        StudentRef::UserId(student_id),
        parse_query_value(raw_query.as_deref(), "last_updated_at"),
        auth,
    )
    .await
}

async fn anonymous_provisional_grades_status(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    RawQuery(raw_query): RawQuery,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    let Some(anonymous_id) = parse_query_value(raw_query.as_deref(), "anonymous_id") else {
        return Err(ApiError::NotFound);
    };
    provisional_grades_status_common(
        state,
        course_id,
        assignment_id,
        StudentRef::AnonymousId(anonymous_id),
        parse_query_value(raw_query.as_deref(), "last_updated_at"),
        auth,
    )
    .await
}

/// A provisional grade considered for publishing.
#[derive(Debug, Clone, sqlx::FromRow)]
struct PublishGrade {
    id: i64,
    submission_id: i64,
    scorer_id: i64,
    score: Option<f64>,
    graded_at: Option<DateTime<Utc>>,
}

impl PublishGrade {
    /// Canvas `ModeratedGrading::ProvisionalGrade.graded`: graded_at is set.
    fn is_graded(&self) -> bool {
        self.graded_at.is_some()
    }
}

async fn provisional_grades_publish(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    let assignment = load_moderated_assignment(&state.db, course_id, assignment_id).await?;

    // manage_grades AND permits_moderation (Canvas order).
    let can_manage = check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await?;
    if !can_manage || !permits_moderation(&state.db, &assignment, auth.id).await? {
        return Err(ApiError::Unauthorized);
    }

    if !assignment.moderated_grading {
        return Ok(canvas_message(
            StatusCode::BAD_REQUEST,
            "Assignment does not use moderated grading",
        ));
    }
    if assignment.grades_published() {
        return Ok(canvas_message(
            StatusCode::BAD_REQUEST,
            "Assignment grades have already been published",
        ));
    }

    let visible = visible_student_ids(&state.db, course_id).await?;

    // Submissions of visible students that have at least one provisional
    // grade; the rest are skipped entirely (Canvas `graded_submissions`).
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT s.id, s.user_id
        FROM submissions s
        WHERE s.assignment_id = $1
          AND s.user_id = ANY($2)
          AND EXISTS (SELECT 1 FROM provisional_grades pg WHERE pg.submission_id = s.id)
        ORDER BY s.id
        "#,
    )
    .bind(assignment_id)
    .bind(&visible)
    .fetch_all(&state.db)
    .await?;

    let mut grades_to_publish: Vec<PublishGrade> = Vec::new();
    for (submission_id, user_id) in &rows {
        let pgs: Vec<PublishGrade> = sqlx::query_as(
            r#"
            SELECT id, submission_id, scorer_id, score::float8, graded_at
            FROM provisional_grades WHERE submission_id = $1 ORDER BY id
            "#,
        )
        .bind(submission_id)
        .fetch_all(&state.db)
        .await?;

        // A selection row pointing at one of this submission's grades wins.
        let selected_id: Option<i64> = sqlx::query_scalar(
            r#"
            SELECT selected_provisional_grade_id
            FROM moderated_grading_selections
            WHERE assignment_id = $1 AND student_id = $2
            "#,
        )
        .bind(assignment_id)
        .bind(user_id)
        .fetch_optional(&state.db)
        .await?
        .flatten();

        let mut chosen = selected_id.and_then(|id| pgs.iter().find(|pg| pg.id == id).cloned());

        // Else exactly one graded provisional grade.
        if chosen.is_none() {
            let graded: Vec<&PublishGrade> = pgs.iter().filter(|pg| pg.is_graded()).collect();
            if graded.len() == 1 {
                chosen = Some((*graded[0]).clone());
            }
        }

        // Else the first comment-only grade when no graded ones exist.
        if chosen.is_none() && !pgs.iter().any(|pg| pg.is_graded()) {
            chosen = pgs.iter().find(|pg| !pg.is_graded()).cloned();
        }

        let Some(chosen) = chosen else {
            return Ok(canvas_message(
                StatusCode::UNPROCESSABLE_ENTITY,
                "All submissions must have a selected grade",
            ));
        };
        grades_to_publish.push(chosen);
    }

    // publish! per grade (Canvas skips per-submission score recompute and
    // recomputes the course once; the snapshot computes gradebook grades on
    // read, so nothing stored needs recomputing).
    for grade in &grades_to_publish {
        sqlx::query(
            r#"
            UPDATE submissions
            SET score = $2, graded_at = now(), grader_id = $3,
                workflow_state = CASE WHEN $2::float8 IS NOT NULL
                                      THEN 'graded' ELSE workflow_state END,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(grade.submission_id)
        .bind(grade.score)
        .bind(grade.scorer_id)
        .execute(&state.db)
        .await?;

        // publish_submission_comments!: provisional comments are duplicated
        // as published comments (provisional_grade_id cleared).
        sqlx::query(
            r#"
            INSERT INTO submission_comments
                (submission_id, author_id, comment, workflow_state)
            SELECT submission_id, author_id, comment, workflow_state
            FROM submission_comments
            WHERE provisional_grade_id = $1 AND workflow_state <> 'deleted'
            "#,
        )
        .bind(grade.id)
        .execute(&state.db)
        .await?;
    }

    sqlx::query(
        "UPDATE assignments SET grades_published_at = now(), updated_at = now() WHERE id = $1",
    )
    .bind(assignment_id)
    .execute(&state.db)
    .await?;

    Ok(Json(serde_json::json!({ "message": "OK" })).into_response())
}

// ---------------------------------------------------------------------------
// Peer reviews (Canvas PeerReviewsApiController)
// ---------------------------------------------------------------------------

/// Canvas `AssessmentRequest` peer review
/// (lib/api/v1/assessment_request.rb): the reviewed submission id is exposed
/// as `asset_id` with `asset_type` always "Submission".
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct PeerReview {
    pub id: i64,
    pub user_id: i64,
    pub assessor_id: i64,
    pub asset_id: i64,
    pub asset_type: String,
    pub workflow_state: String,
}

/// `include[]` values accepted by the peer review routes.
#[derive(Debug, Default)]
struct PeerReviewQuery {
    submission_id: Option<i64>,
    include_user: bool,
    include_submission_comments: bool,
}

/// Parse `include[]` and `submission_id` from the raw query string.
fn parse_peer_review_query(raw_query: Option<&str>) -> PeerReviewQuery {
    let mut query = PeerReviewQuery::default();
    for pair in raw_query.unwrap_or_default().split('&') {
        let Some((raw_key, raw_value)) = pair.split_once('=') else {
            continue;
        };
        let key = decode_query_component(raw_key).to_ascii_lowercase();
        let key = key.strip_suffix("[]").unwrap_or(key.as_str()).to_string();
        let value = decode_query_component(raw_value);
        match key.as_str() {
            "submission_id" => query.submission_id = value.parse::<i64>().ok(),
            "include" => {
                if value == "user" {
                    query.include_user = true;
                } else if value == "submission_comments" {
                    query.include_submission_comments = true;
                }
            }
            _ => {}
        }
    }
    query
}

async fn user_display(pool: &PgPool, user_id: i64) -> Result<serde_json::Value, ApiError> {
    let row: Option<(String,)> = sqlx::query_as(r#"SELECT name FROM users WHERE id = $1"#)
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
    Ok(row
        .map(|(name,)| serde_json::json!({ "id": user_id, "display_name": name }))
        .unwrap_or(serde_json::Value::Null))
}

/// Canvas' `user_display_json`
/// (`canvas-src/lib/api/v1/user.rb:222-245`), in Canvas' order.
///
/// * `id` — the user's id;
/// * `anonymous_id` — `user.id.to_s(36)` (line 235);
/// * `display_name` — the user's short name (line 236);
/// * `avatar_image_url` — the DEFAULT FALLBACK avatar, because the seeded
///   users have no avatar of their own (line 237);
/// * `html_url` — the ABSOLUTE url `polymorphic_url` builds (line 238): the
///   user inside the course, or the user on its own when there is no course
///   context;
/// * `pronouns` — the user's pronouns (line 239).
async fn canvas_user_display(
    pool: &PgPool,
    user_id: i64,
    base_url: &str,
    course_id: Option<i64>,
) -> Result<Option<UserDisplay>, ApiError> {
    let row: Option<(String,)> = sqlx::query_as(r#"SELECT name FROM users WHERE id = $1"#)
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
    let Some((name,)) = row else {
        return Ok(None);
    };
    let html_url = match course_id {
        Some(course_id) => UserDisplay::html_url(base_url, course_id, user_id),
        None => format!("{base_url}/users/{user_id}"),
    };
    Ok(Some(UserDisplay {
        id: user_id,
        anonymous_id: UserDisplay::anonymous_id(user_id),
        display_name: name,
        avatar_image_url: UserDisplay::fallback_avatar(base_url),
        html_url,
        // The port's `users` table carries no pronouns column, so the answer
        // is null — the value the recording carries as well.
        pronouns: None,
    }))
}

async fn ensure_submission_in_assignment(
    pool: &PgPool,
    assignment_id: i64,
    submission_id: i64,
) -> Result<(i64, i64), ApiError> {
    let row: Option<(i64, i64)> =
        sqlx::query_as(r#"SELECT user_id, assignment_id FROM submissions WHERE id = $1"#)
            .bind(submission_id)
            .fetch_optional(pool)
            .await?;
    let (user_id, submission_assignment_id) = row.ok_or(ApiError::NotFound)?;
    if submission_assignment_id != assignment_id {
        return Err(ApiError::NotFound);
    }
    Ok((user_id, submission_id))
}

async fn select_peer_reviews(
    pool: &PgPool,
    assignment_id: i64,
    submission_id: Option<i64>,
) -> Result<Vec<PeerReview>, ApiError> {
    let sql = r#"
        SELECT ar.id, ar.user_id, ar.assessor_id, ar.asset_id, ar.asset_type, ar.workflow_state
        FROM assessment_requests ar
        JOIN submissions s ON s.id = ar.asset_id
        WHERE s.assignment_id = $1
          AND ($2::bigint IS NULL OR ar.asset_id = $2)
        ORDER BY ar.id ASC
    "#;
    let rows: Vec<PeerReview> = sqlx::query_as(sql)
        .bind(assignment_id)
        .bind(submission_id)
        .fetch_all(pool)
        .await?;
    Ok(rows)
}

async fn list_peer_reviews(
    State(state): State<AppState>,
    Path(path): Path<Vec<i64>>,
    RawQuery(raw_query): RawQuery,
    auth: AuthUser,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    // Two captures on the assignment route, three on the submission route
    // (Canvas renders both with the same `index` action).
    let (course_id, assignment_id, submission_id) = match path.as_slice() {
        [course_id, assignment_id] => (*course_id, *assignment_id, None),
        [course_id, assignment_id, submission_id] => {
            (*course_id, *assignment_id, Some(*submission_id))
        }
        _ => return Err(ApiError::NotFound),
    };

    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    let can_grade = check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await?;
    if !can_grade && !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let query = parse_peer_review_query(raw_query.as_deref());
    let submission_id = query.submission_id.or(submission_id);
    let mut reviews = select_peer_reviews(&state.db, assignment_id, submission_id).await?;
    if !can_grade {
        reviews.retain(|review| review.user_id == auth.id);
    }

    let mut entries = Vec::with_capacity(reviews.len());
    for review in reviews {
        let mut entry = serde_json::json!({
            "id": review.id,
            "user_id": review.user_id,
            "assessor_id": review.assessor_id,
            "asset_id": review.asset_id,
            "asset_type": review.asset_type,
            "workflow_state": review.workflow_state,
        });
        if query.include_user {
            entry["user"] = user_display(&state.db, review.user_id).await?;
            entry["assessor"] = user_display(&state.db, review.assessor_id).await?;
        }
        if query.include_submission_comments {
            let rows: Vec<(i64, i64, String, DateTime<Utc>)> = sqlx::query_as(
                r#"
                SELECT id, author_id, comment, created_at
                FROM submission_comments
                WHERE submission_id = $1 AND workflow_state <> 'deleted'
                ORDER BY id ASC
                "#,
            )
            .bind(review.asset_id)
            .fetch_all(&state.db)
            .await?;
            let comments: Vec<serde_json::Value> = rows
                .into_iter()
                .map(|(id, author_id, comment, created_at)| {
                    serde_json::json!({
                        "id": id,
                        "author_id": author_id,
                        "comment": comment,
                        "created_at": created_at,
                    })
                })
                .collect();
            entry["submission_comments"] = serde_json::json!(comments);
        }
        entries.push(entry);
    }

    Ok(Json(entries))
}

async fn create_peer_review(
    State(state): State<AppState>,
    Path((course_id, assignment_id, submission_id)): Path<(i64, i64, i64)>,
    RawQuery(raw_query): RawQuery,
    auth: AuthUser,
    body: Bytes,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    let (student_id, _) =
        ensure_submission_in_assignment(&state.db, assignment_id, submission_id).await?;

    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let reviewer_id: i64 = parse_peer_review_user_id(&body)?;

    // Canvas `peer_review_assets` resolves the reviewer among visible
    // students; an unknown or non-student reviewer is a 404.
    let reviewer_is_student: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM enrollments
            WHERE course_id = $1 AND user_id = $2
              AND role = 'student' AND workflow_state <> 'deleted'
        )
        "#,
    )
    .bind(course_id)
    .bind(reviewer_id)
    .fetch_one(&state.db)
    .await?;
    if !reviewer_is_student {
        return Err(ApiError::NotFound);
    }

    if reviewer_id == student_id {
        return Err(ApiError::BadRequest("Create failed".into()));
    }

    // Canvas `assign_peer_review` also ensures the reviewer has a submission.
    sqlx::query(
        r#"
        INSERT INTO submissions (assignment_id, user_id)
        VALUES ($1, $2)
        ON CONFLICT (assignment_id, user_id)
        DO UPDATE SET updated_at = submissions.updated_at
        "#,
    )
    .bind(assignment_id)
    .bind(reviewer_id)
    .execute(&state.db)
    .await?;

    let review: PeerReview = sqlx::query_as(
        r#"
        INSERT INTO assessment_requests
            (user_id, assessor_id, asset_id, asset_type, workflow_state)
        VALUES ($1, $2, $3, 'Submission', 'assigned')
        ON CONFLICT (asset_id, assessor_id) DO UPDATE
        SET updated_at = now()
        RETURNING id, user_id, assessor_id, asset_id, asset_type, workflow_state
        "#,
    )
    .bind(student_id)
    .bind(reviewer_id)
    .bind(submission_id)
    .fetch_one(&state.db)
    .await?;

    // Canvas keeps the per-submission assessment_request_count bumped on the
    // submission row; star-lms mirrors it on the assignment's
    // peer_review_count for the whole set of assigned reviews.
    sqlx::query(
        r#"
        UPDATE assignments
        SET peer_review_count = (
            SELECT COUNT(*) FROM assessment_requests ar
            JOIN submissions s ON s.id = ar.asset_id
            WHERE s.assignment_id = $1
        ), updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(assignment_id)
    .execute(&state.db)
    .await?;

    let mut entry = serde_json::json!({
        "id": review.id,
        "user_id": review.user_id,
        "assessor_id": review.assessor_id,
        "asset_id": review.asset_id,
        "asset_type": review.asset_type,
        "workflow_state": review.workflow_state,
    });
    let query = parse_peer_review_query(raw_query.as_deref());
    if query.include_user {
        entry["user"] = user_display(&state.db, review.user_id).await?;
        entry["assessor"] = user_display(&state.db, review.assessor_id).await?;
    }

    Ok((StatusCode::CREATED, Json(entry)))
}

/// Extract `user_id` from a JSON or form-encoded peer review body.
fn parse_peer_review_user_id(body: &[u8]) -> Result<i64, ApiError> {
    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(body) {
        if let Some(id) = json.get("user_id").and_then(json_id) {
            return Ok(id);
        }
    }
    let body = String::from_utf8_lossy(body);
    for pair in body.split('&') {
        let Some((raw_key, raw_value)) = pair.split_once('=') else {
            continue;
        };
        let key = decode_query_component(raw_key).to_ascii_lowercase();
        if key == "user_id" {
            if let Ok(id) = decode_query_component(raw_value).trim().parse::<i64>() {
                return Ok(id);
            }
        }
    }
    Err(ApiError::BadRequest("user_id is required".into()))
}

async fn destroy_peer_review(
    State(state): State<AppState>,
    Path((course_id, assignment_id, submission_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    body: Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    let (student_id, _) =
        ensure_submission_in_assignment(&state.db, assignment_id, submission_id).await?;

    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let reviewer_id = parse_peer_review_user_id(&body)?;

    let review: Option<PeerReview> = sqlx::query_as(
        r#"
        DELETE FROM assessment_requests
        WHERE asset_id = $1 AND assessor_id = $2 AND user_id = $3
        RETURNING id, user_id, assessor_id, asset_id, asset_type, workflow_state
        "#,
    )
    .bind(submission_id)
    .bind(reviewer_id)
    .bind(student_id)
    .fetch_optional(&state.db)
    .await?;

    let review = review.ok_or_else(|| ApiError::BadRequest("Delete failed".into()))?;

    sqlx::query(
        r#"
        UPDATE assignments
        SET peer_review_count = (
            SELECT COUNT(*) FROM assessment_requests ar
            JOIN submissions s ON s.id = ar.asset_id
            WHERE s.assignment_id = $1
        ), updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(assignment_id)
    .execute(&state.db)
    .await?;

    Ok(Json(serde_json::json!({
        "id": review.id,
        "user_id": review.user_id,
        "assessor_id": review.assessor_id,
        "asset_id": review.asset_id,
        "asset_type": review.asset_type,
        "workflow_state": review.workflow_state,
    })))
}

async fn render_peer_reviews(
    pool: &PgPool,
    query: &PeerReviewQuery,
    reviews: Vec<PeerReview>,
) -> Result<Vec<serde_json::Value>, ApiError> {
    let mut entries = Vec::with_capacity(reviews.len());
    for review in reviews {
        let mut entry = serde_json::json!({
            "id": review.id,
            "user_id": review.user_id,
            "assessor_id": review.assessor_id,
            "asset_id": review.asset_id,
            "asset_type": review.asset_type,
            "workflow_state": review.workflow_state,
        });
        if query.include_user {
            entry["user"] = user_display(pool, review.user_id).await?;
            entry["assessor"] = user_display(pool, review.assessor_id).await?;
        }
        entries.push(entry);
    }
    Ok(entries)
}

async fn list_section_peer_reviews(
    State(state): State<AppState>,
    Path(path): Path<Vec<i64>>,
    RawQuery(raw_query): RawQuery,
    auth: AuthUser,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    let Some((&section_id, rest)) = path.split_first() else {
        return Err(ApiError::NotFound);
    };
    let course_id = load_section_course(&state.db, section_id).await?;
    let mut resolved = vec![course_id];
    resolved.extend_from_slice(rest);
    list_peer_reviews(State(state), Path(resolved), RawQuery(raw_query), auth).await
}

async fn create_section_peer_review(
    State(state): State<AppState>,
    Path((section_id, assignment_id, submission_id)): Path<(i64, i64, i64)>,
    RawQuery(raw_query): RawQuery,
    auth: AuthUser,
    body: Bytes,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    create_peer_review(
        State(state),
        Path((course_id, assignment_id, submission_id)),
        RawQuery(raw_query),
        auth,
        body,
    )
    .await
}

async fn destroy_section_peer_review(
    State(state): State<AppState>,
    Path((section_id, assignment_id, submission_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    body: Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    destroy_peer_review(
        State(state),
        Path((course_id, assignment_id, submission_id)),
        auth,
        body,
    )
    .await
}

async fn allocate_peer_review(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    RawQuery(raw_query): RawQuery,
    auth: AuthUser,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    // Canvas validates the assignment settings first: peer reviews must be
    // enabled with a positive per-student count.
    let (peer_reviews, peer_review_count): (bool, i32) =
        sqlx::query_as("SELECT peer_reviews, peer_review_count FROM assignments WHERE id = $1")
            .bind(assignment_id)
            .fetch_one(&state.db)
            .await?;
    if !peer_reviews || peer_review_count <= 0 {
        return Err(ApiError::Forbidden);
    }

    // The assessor must be an active student of the course (Canvas checks
    // the StudentEnrollment state; teachers and admins never allocate).
    let is_student: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM enrollments
            WHERE course_id = $1 AND user_id = $2 AND role = 'student'
        )
        "#,
    )
    .bind(course_id)
    .bind(auth.id)
    .fetch_one(&state.db)
    .await?;
    if !is_student {
        return Err(ApiError::Forbidden);
    }

    // Reviews the caller already holds for this assignment.
    let assigned: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM assessment_requests ar
        JOIN submissions s ON s.id = ar.asset_id
        WHERE s.assignment_id = $1 AND ar.assessor_id = $2
        "#,
    )
    .bind(assignment_id)
    .bind(auth.id)
    .fetch_one(&state.db)
    .await?;
    if assigned >= i64::from(peer_review_count) {
        // Canvas: "You have been assigned all required peer reviews".
        return Err(ApiError::Forbidden);
    }

    // Ongoing (incomplete) reviews are returned together with new ones.
    let ongoing: Vec<PeerReview> = sqlx::query_as(
        r#"
        SELECT ar.id, ar.user_id, ar.assessor_id, ar.asset_id, ar.asset_type, ar.workflow_state
        FROM assessment_requests ar
        JOIN submissions s ON s.id = ar.asset_id
        WHERE s.assignment_id = $1 AND ar.assessor_id = $2 AND ar.workflow_state = 'assigned'
        ORDER BY ar.id ASC
        "#,
    )
    .bind(assignment_id)
    .bind(auth.id)
    .fetch_all(&state.db)
    .await?;

    // Available submissions: another student's submitted work the caller has
    // not been assigned yet, least-reviewed first (Canvas
    // `select_submissions_to_allocate` sorts by review count, then date).
    // star-lms marks "having a submission" by a non-null body.
    let available: Vec<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT s.id, s.user_id FROM submissions s
        WHERE s.assignment_id = $1
          AND s.user_id <> $2
          AND s.body IS NOT NULL
          AND NOT EXISTS (
              SELECT 1 FROM assessment_requests ar
              WHERE ar.asset_id = s.id AND ar.assessor_id = $2
          )
        ORDER BY (
            SELECT COUNT(*) FROM assessment_requests ar2 WHERE ar2.asset_id = s.id
        ) ASC, s.submitted_at ASC, s.id ASC
        "#,
    )
    .bind(assignment_id)
    .bind(auth.id)
    .fetch_all(&state.db)
    .await?;

    if assigned == 0 && available.is_empty() {
        // Canvas: "There are no peer reviews available to allocate to you."
        return Err(ApiError::BadRequest(
            "There are no peer reviews available to allocate to you.".into(),
        ));
    }

    let remaining = (i64::from(peer_review_count) - assigned).max(0) as usize;
    let mut requests = ongoing;
    for (submission_id, reviewee_id) in available.into_iter().take(remaining) {
        let review: PeerReview = sqlx::query_as(
            r#"
            INSERT INTO assessment_requests
                (user_id, assessor_id, asset_id, asset_type, workflow_state)
            VALUES ($1, $2, $3, 'Submission', 'assigned')
            ON CONFLICT (asset_id, assessor_id) DO UPDATE
            SET updated_at = now()
            RETURNING id, user_id, assessor_id, asset_id, asset_type, workflow_state
            "#,
        )
        .bind(reviewee_id)
        .bind(auth.id)
        .bind(submission_id)
        .fetch_one(&state.db)
        .await?;
        requests.push(review);
    }

    // Keep the assignment's review counter in step (same mirror the manual
    // create/destroy routes maintain).
    sqlx::query(
        r#"
        UPDATE assignments
        SET peer_review_count = (
            SELECT COUNT(*) FROM assessment_requests ar
            JOIN submissions s ON s.id = ar.asset_id
            WHERE s.assignment_id = $1
        ), updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(assignment_id)
    .execute(&state.db)
    .await?;

    let query = parse_peer_review_query(raw_query.as_deref());
    let entries = render_peer_reviews(&state.db, &query, requests).await?;
    Ok(Json(entries))
}

// ---------------------------------------------------------------------------
// Assignment overrides (Canvas AssignmentOverridesController)
// ---------------------------------------------------------------------------

async fn list_assignment_overrides(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<AssignmentOverride>>, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let rows: Vec<AssignmentOverride> = sqlx::query_as(
        r#"
        SELECT id, assignment_id, title, due_at, unlock_at, lock_at,
               student_ids, course_section_id, group_id, workflow_state
        FROM assignment_overrides
        WHERE assignment_id = $1 AND workflow_state <> 'deleted'
        ORDER BY id ASC
        "#,
    )
    .bind(assignment_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(rows))
}

async fn create_assignment_override(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<OverrideRequest>,
) -> Result<(StatusCode, Json<AssignmentOverride>), ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let target = resolve_and_validate_target(
        &state.db,
        course_id,
        payload.student_ids,
        payload.group_id,
        payload.course_section_id,
    )
    .await?;
    let (student_ids, course_section_id, group_id) = target.into_columns();
    let title = normalize_override_title(payload.title);

    let row: AssignmentOverride = sqlx::query_as(
        r#"
        INSERT INTO assignment_overrides
            (assignment_id, title, due_at, unlock_at, lock_at,
             student_ids, course_section_id, group_id)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        RETURNING id, assignment_id, title, due_at, unlock_at, lock_at,
                  student_ids, course_section_id, group_id, workflow_state
        "#,
    )
    .bind(assignment_id)
    .bind(&title)
    .bind(payload.due_at)
    .bind(payload.unlock_at)
    .bind(payload.lock_at)
    .bind(&student_ids)
    .bind(course_section_id)
    .bind(group_id)
    .fetch_one(&state.db)
    .await?;

    Ok((StatusCode::CREATED, Json(row)))
}

async fn get_assignment_override(
    State(state): State<AppState>,
    Path(override_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<AssignmentOverride>, ApiError> {
    let row = require_override_access(&state.db, override_id, &auth, false).await?;
    Ok(Json(row))
}

async fn update_assignment_override(
    State(state): State<AppState>,
    Path(override_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<OverrideRequest>,
) -> Result<Json<AssignmentOverride>, ApiError> {
    let existing = require_override_access(&state.db, override_id, &auth, true).await?;
    let course_id = course_id_for_assignment(&state.db, existing.assignment_id).await?;

    // Canvas: target sets of group/section overrides cannot be changed. An
    // ad-hoc override accepts a new student_ids set; when omitted the
    // existing targets are kept.
    let (student_ids, course_section_id, group_id): (Vec<i64>, Option<i64>, Option<i64>) =
        if existing.student_ids.is_empty() {
            (Vec::new(), existing.course_section_id, existing.group_id)
        } else if let Some(ids) = payload.student_ids {
            resolve_and_validate_target(&state.db, course_id, Some(ids), None, None)
                .await?
                .into_columns()
        } else {
            (existing.student_ids.clone(), None, None)
        };

    let title = match payload.title {
        Some(title) => normalize_override_title(Some(title)),
        None => existing.title,
    };

    let updated: AssignmentOverride = sqlx::query_as(
        r#"
        UPDATE assignment_overrides
        SET title = $2, due_at = $3, unlock_at = $4, lock_at = $5,
            student_ids = $6, course_section_id = $7, group_id = $8,
            updated_at = now()
        WHERE id = $1 AND workflow_state <> 'deleted'
        RETURNING id, assignment_id, title, due_at, unlock_at, lock_at,
                  student_ids, course_section_id, group_id, workflow_state
        "#,
    )
    .bind(override_id)
    .bind(&title)
    .bind(payload.due_at)
    .bind(payload.unlock_at)
    .bind(payload.lock_at)
    .bind(&student_ids)
    .bind(course_section_id)
    .bind(group_id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(updated))
}

async fn delete_assignment_override(
    State(state): State<AppState>,
    Path(override_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<AssignmentOverride>, ApiError> {
    require_override_access(&state.db, override_id, &auth, true).await?;

    let row: Option<AssignmentOverride> = sqlx::query_as(
        r#"
        UPDATE assignment_overrides
        SET workflow_state = 'deleted', updated_at = now()
        WHERE id = $1 AND workflow_state <> 'deleted'
        RETURNING id, assignment_id, title, due_at, unlock_at, lock_at,
                  student_ids, course_section_id, group_id, workflow_state
        "#,
    )
    .bind(override_id)
    .fetch_optional(&state.db)
    .await?;

    row.map(Json).ok_or(ApiError::NotFound)
}

// --- Canvas nested aliases (course + assignment scoped) --------------------

async fn course_get_assignment_override(
    State(state): State<AppState>,
    Path((course_id, assignment_id, override_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<AssignmentOverride>, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    ensure_override_in_assignment(&state.db, assignment_id, override_id).await?;
    get_assignment_override(State(state), Path(override_id), auth).await
}

async fn course_update_assignment_override(
    State(state): State<AppState>,
    Path((course_id, assignment_id, override_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<OverrideRequest>,
) -> Result<Json<AssignmentOverride>, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    ensure_override_in_assignment(&state.db, assignment_id, override_id).await?;
    update_assignment_override(State(state), Path(override_id), auth, Json(payload)).await
}

async fn course_delete_assignment_override(
    State(state): State<AppState>,
    Path((course_id, assignment_id, override_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<AssignmentOverride>, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    ensure_override_in_assignment(&state.db, assignment_id, override_id).await?;
    delete_assignment_override(State(state), Path(override_id), auth).await
}

// ---------------------------------------------------------------------------
// Assignment overrides — batch + alias routes (Canvas
// AssignmentOverridesController#batch_retrieve / batch_create / batch_update /
// group_alias / section_alias; issue #55)
// ---------------------------------------------------------------------------

async fn ensure_course_not_deleted(pool: &PgPool, course_id: i64) -> Result<(), ApiError> {
    let row: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM courses WHERE id = $1 AND workflow_state <> 'deleted'")
            .bind(course_id)
            .fetch_optional(pool)
            .await?;

    row.ok_or(ApiError::NotFound)?;
    Ok(())
}

/// Ruby `to_i` semantics for JSON parameter values: numbers pass through,
/// strings contribute their leading digits, anything else is 0.
fn ruby_to_i(value: &serde_json::Value) -> i64 {
    match value {
        serde_json::Value::Number(n) => n
            .as_i64()
            .unwrap_or_else(|| n.as_f64().map(|f| f as i64).unwrap_or(0)),
        serde_json::Value::String(s) => {
            let mut out = String::new();
            for (i, c) in s.trim().chars().enumerate() {
                let keep = c.is_ascii_digit() || (i == 0 && (c == '-' || c == '+'));
                if !keep {
                    break;
                }
                out.push(c);
            }
            out.parse::<i64>().unwrap_or(0)
        }
        _ => 0,
    }
}

/// One `assignment_overrides[]` entry from a batch request (Canvas shape).
///
/// Dates keep the Canvas absent / null / value distinction: `None` = key not
/// sent (clears the override on update), `Some(None)` = explicit null or
/// blank string, `Some(Some(dt))` = parsed timestamp.
#[derive(Debug, Default, Clone)]
struct BatchOverrideEntry {
    assignment_id: Option<i64>,
    id: Option<i64>,
    title: Option<String>,
    student_ids: Option<Vec<i64>>,
    group_id: Option<i64>,
    course_section_id: Option<i64>,
    due_at: Option<Option<DateTime<Utc>>>,
    unlock_at: Option<Option<DateTime<Utc>>>,
    lock_at: Option<Option<DateTime<Utc>>>,
}

/// Parse a Canvas timestamp like `Time.zone.parse`: RFC3339 first, then
/// timezone-less ISO strings interpreted as UTC.
fn parse_canvas_datetime(raw: &str) -> Option<DateTime<Utc>> {
    if let Ok(parsed) = DateTime::parse_from_rfc3339(raw) {
        return Some(parsed.with_timezone(&Utc));
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"] {
        if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(raw, format) {
            return Some(naive.and_utc());
        }
    }
    // Date-only values resolve to midnight UTC (Canvas uses the course zone;
    // star-lms is UTC-only).
    chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .ok()
        .map(|date| date.and_hms_opt(0, 0, 0).unwrap().and_utc())
}

/// Parse one date field of a batch entry. Returns the Canvas error string on
/// unparseable values (`invalid due_at "foo"` — Ruby `inspect` quoting).
fn parse_batch_date(
    value: &serde_json::Value,
    field: &str,
) -> Result<Option<Option<DateTime<Utc>>>, String> {
    match value {
        serde_json::Value::Null => Ok(Some(None)),
        serde_json::Value::String(s) => {
            if s.trim().is_empty() {
                Ok(Some(None))
            } else {
                parse_canvas_datetime(s)
                    .map(|dt| Some(Some(dt)))
                    .ok_or_else(|| format!("invalid {field} \"{s}\""))
            }
        }
        other => Err(format!("invalid {field} {other}")),
    }
}

/// Interpret one JSON entry into a [`BatchOverrideEntry`], mirroring Canvas
/// `interpret_assignment_override_data`'s structure checks. Target semantics
/// (student/group/section validation) run separately because they need the
/// database.
fn parse_batch_entry(value: &serde_json::Value) -> BatchOverrideEntry {
    let mut entry = BatchOverrideEntry::default();
    let Some(map) = value.as_object() else {
        return entry;
    };
    if let Some(raw) = map.get("assignment_id") {
        entry.assignment_id = Some(ruby_to_i(raw));
    }
    if let Some(raw) = map.get("id") {
        entry.id = Some(ruby_to_i(raw));
    }
    if let Some(raw) = map.get("title") {
        entry.title = raw.as_str().map(str::to_string);
    }
    if let Some(raw) = map.get("student_ids") {
        // JSON null is falsy in Canvas and skips the ADHOC branch entirely.
        if !raw.is_null() {
            let ids = raw
                .as_array()
                .map(|items| items.iter().map(ruby_to_i).collect())
                .unwrap_or_default();
            entry.student_ids = Some(ids);
        }
    }
    if let Some(raw) = map.get("group_id") {
        if !raw.is_null() {
            if let Some(number) = raw.as_i64() {
                entry.group_id = Some(number);
            } else if let Some(text) = raw.as_str() {
                if !text.trim().is_empty() {
                    entry.group_id = Some(ruby_to_i(raw));
                }
            } else {
                entry.group_id = Some(ruby_to_i(raw));
            }
        }
    }
    if let Some(raw) = map.get("course_section_id") {
        if !raw.is_null() {
            if let Some(number) = raw.as_i64() {
                entry.course_section_id = Some(number);
            } else if let Some(text) = raw.as_str() {
                if !text.trim().is_empty() {
                    entry.course_section_id = Some(ruby_to_i(raw));
                }
            } else {
                entry.course_section_id = Some(ruby_to_i(raw));
            }
        }
    }
    for (field, slot) in [
        ("due_at", &mut entry.due_at),
        ("unlock_at", &mut entry.unlock_at),
        ("lock_at", &mut entry.lock_at),
    ] {
        if let Some(raw) = map.get(field) {
            // Structure errors surface during validation; keep parsing lenient
            // here so per-entry errors stay aligned with the request.
            if let Ok(parsed) = parse_batch_date(raw, field) {
                *slot = parsed;
            }
        }
    }
    entry
}

/// Outcome of Canvas `deserialize_overrides` for a JSON request.
enum DeserializedOverrides {
    Blank,
    NotAnArray,
    Entries(Vec<serde_json::Value>),
}

/// Port of Canvas `deserialize_overrides`: a bare array passes through, a map
/// whose keys are exactly "0".."n-1" becomes an array, anything else is blank.
fn deserialize_overrides(raw: &serde_json::Value) -> DeserializedOverrides {
    match raw {
        serde_json::Value::Null => DeserializedOverrides::Blank,
        serde_json::Value::Array(items) => {
            if items.is_empty() {
                DeserializedOverrides::Blank
            } else {
                DeserializedOverrides::Entries(items.clone())
            }
        }
        serde_json::Value::Object(map) => {
            let numeric: Vec<i64> = map
                .keys()
                .map(|key| key.parse::<i64>().ok())
                .collect::<Option<Vec<i64>>>()
                .unwrap_or_default();
            if numeric.len() == map.len() && !numeric.is_empty() && {
                let mut sorted = numeric.clone();
                sorted.sort_unstable();
                sorted == (0..sorted.len() as i64).collect::<Vec<_>>()
            } {
                let ordered: Vec<serde_json::Value> = (0..numeric.len() as i64)
                    .map(|index| map[&index.to_string()].clone())
                    .collect();
                DeserializedOverrides::Entries(ordered)
            } else {
                DeserializedOverrides::Blank
            }
        }
        _ => DeserializedOverrides::NotAnArray,
    }
}

/// Extract the `assignment_overrides` payload from a JSON request body:
/// either a bare array or `{"assignment_overrides": [...]}`.
fn body_override_payload(payload: &serde_json::Value) -> serde_json::Value {
    match payload {
        serde_json::Value::Array(_) => payload.clone(),
        serde_json::Value::Object(map) => map
            .get("assignment_overrides")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        _ => serde_json::Value::Null,
    }
}

/// Canvas error body for the batch endpoints: `{"errors": [...]}` with 400.
fn batch_error_body(errors: serde_json::Value) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "errors": errors })),
    )
}

/// The target set a batch entry resolves to, once validated against the
/// course (Canvas `interpret_assignment_override_data`).
#[derive(Debug, Clone)]
enum ResolvedBatchTarget {
    Adhoc(Vec<i64>),
    Group(i64),
    Section(i64),
}

async fn validate_batch_student_ids(
    pool: &PgPool,
    course_id: i64,
    student_ids: &[i64],
) -> Result<Result<Vec<i64>, String>, ApiError> {
    let enrolled: Vec<i64> = sqlx::query_scalar(
        r#"
        SELECT DISTINCT user_id FROM enrollments
        WHERE course_id = $1 AND user_id = ANY($2)
          AND role = 'student' AND workflow_state <> 'deleted'
        ORDER BY user_id
        "#,
    )
    .bind(course_id)
    .bind(student_ids)
    .fetch_all(pool)
    .await?;

    // Unmatched ids report as `unknown student ids: [...]` (Ruby inspect
    // quoting); duplicate ids in the request are fine (Canvas stores the
    // distinct student set).
    let bad: Vec<String> = student_ids
        .iter()
        .filter(|id| !enrolled.contains(id))
        .map(|id| id.to_string())
        .collect();
    if !bad.is_empty() {
        let inspected = bad
            .iter()
            .map(|id| format!("\"{id}\""))
            .collect::<Vec<_>>()
            .join(", ");
        return Ok(Err(format!("unknown student ids: [{inspected}]")));
    }

    Ok(Ok(enrolled))
}

async fn resolve_batch_target(
    pool: &PgPool,
    course_id: i64,
    entry: &BatchOverrideEntry,
) -> Result<Result<Option<ResolvedBatchTarget>, String>, ApiError> {
    if let Some(ids) = &entry.student_ids {
        if ids.is_empty() {
            return Ok(Err("invalid student_ids []".to_string()));
        }
        return match validate_batch_student_ids(pool, course_id, ids).await? {
            Ok(valid) => Ok(Ok(Some(ResolvedBatchTarget::Adhoc(valid)))),
            Err(message) => Ok(Err(message)),
        };
    }

    if let Some(group_id) = entry.group_id {
        let row: Option<String> = sqlx::query_scalar(
            "SELECT name FROM groups WHERE id = $1 AND course_id = $2 AND workflow_state <> 'deleted'",
        )
        .bind(group_id)
        .bind(course_id)
        .fetch_optional(pool)
        .await?;
        if row.is_none() {
            return Ok(Err(format!("unknown group id {group_id}")));
        }
        return Ok(Ok(Some(ResolvedBatchTarget::Group(group_id))));
    }

    if let Some(section_id) = entry.course_section_id {
        let row: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM course_sections WHERE id = $1 AND course_id = $2 AND workflow_state <> 'deleted'",
        )
        .bind(section_id)
        .bind(course_id)
        .fetch_optional(pool)
        .await?;
        if row.is_none() {
            return Ok(Err(format!("unknown section id {section_id}")));
        }
        return Ok(Ok(Some(ResolvedBatchTarget::Section(section_id))));
    }

    Ok(Ok(None))
}

/// Canvas `title_from_students`: "1 student" / "N students".
fn title_from_student_count(count: usize) -> String {
    if count == 1 {
        "1 student".to_string()
    } else {
        format!("{count} students")
    }
}

async fn visible_override_ids(
    pool: &PgPool,
    course_id: i64,
    assignment_id: i64,
    auth: &AuthUser,
) -> Result<HashSet<i64>, ApiError> {
    if check_teacher_or_admin(pool, auth.id, course_id, auth).await? {
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM assignment_overrides \
             WHERE assignment_id = $1 AND workflow_state <> 'deleted'",
        )
        .bind(assignment_id)
        .fetch_all(pool)
        .await?;
        return Ok(ids.into_iter().collect());
    }

    let ids: Vec<i64> = sqlx::query_scalar(
        r#"
        SELECT o.id FROM assignment_overrides o
        WHERE o.assignment_id = $1 AND o.workflow_state <> 'deleted'
          AND (
            $2 = ANY(o.student_ids)
            OR o.group_id IN (
              SELECT gm.group_id FROM group_memberships gm
              JOIN groups g ON g.id = gm.group_id
              WHERE gm.user_id = $2 AND gm.workflow_state = 'accepted'
                AND g.course_id = $3 AND g.workflow_state <> 'deleted'
            )
            OR o.course_section_id IN (
              SELECT e.course_section_id FROM enrollments e
              WHERE e.user_id = $2 AND e.course_id = $3
                AND e.workflow_state <> 'deleted' AND e.course_section_id IS NOT NULL
            )
          )
        "#,
    )
    .bind(assignment_id)
    .bind(auth.id)
    .bind(course_id)
    .fetch_all(pool)
    .await?;

    Ok(ids.into_iter().collect())
}

async fn fetch_overrides_by_ids(
    pool: &PgPool,
    ids: &[i64],
) -> Result<HashMap<i64, AssignmentOverride>, ApiError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<AssignmentOverride> = sqlx::query_as(
        r#"
        SELECT id, assignment_id, title, due_at, unlock_at, lock_at,
               student_ids, course_section_id, group_id, workflow_state
        FROM assignment_overrides
        WHERE id = ANY($1) AND workflow_state <> 'deleted'
        "#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;

    Ok(rows.into_iter().map(|row| (row.id, row)).collect())
}

async fn batch_retrieve_assignment_overrides(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    RawQuery(raw_query): RawQuery,
    auth: AuthUser,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    ensure_course_not_deleted(&state.db, course_id).await?;

    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Parse the query string the way Rails builds params for the `[][k]`
    // and indexed `[0][k]` spellings.
    let mut append_form: Vec<Vec<(String, i64)>> = Vec::new();
    let mut indexed_form: HashMap<i64, Vec<(String, i64)>> = HashMap::new();
    let mut hash_form = false;
    let mut scalar_form = false;
    if let Some(query) = raw_query.as_deref() {
        for pair in query.split('&') {
            let Some((raw_key, raw_value)) = pair.split_once('=') else {
                continue;
            };
            let key = decode_query_component(raw_key);
            if key == "assignment_overrides" {
                scalar_form = true;
                continue;
            }
            let Some(rest) = key.strip_prefix("assignment_overrides[") else {
                continue;
            };
            // rest is `<middle>][<inner>]` for the array spellings, or
            // `<key>]` for the hash spelling Rails parses as a plain map.
            let Some(brace) = rest.strip_suffix(']') else {
                continue;
            };
            let Some((middle, inner)) = brace.split_once("][") else {
                hash_form = true;
                continue;
            };
            let value = ruby_to_i(&serde_json::Value::String(decode_query_component(
                raw_value,
            )));
            if middle.is_empty() {
                // `[][k]`: a repeated key starts the next entry (Rails).
                match append_form.last_mut() {
                    Some(current) if !current.iter().any(|(existing, _)| existing == inner) => {
                        current.push((inner.to_string(), value));
                    }
                    _ => append_form.push(vec![(inner.to_string(), value)]),
                }
            } else if !middle.is_empty() && middle.chars().all(|c| c.is_ascii_digit()) {
                match middle.parse::<i64>() {
                    Ok(index) if index >= 0 => {
                        indexed_form
                            .entry(index)
                            .or_default()
                            .push((inner.to_string(), value));
                    }
                    _ => hash_form = true,
                }
            } else {
                hash_form = true;
            }
        }
    }
    if append_form.is_empty() && indexed_form.is_empty() {
        // A hash with non-numeric keys deserializes to nil in Canvas
        // ("no ... values present"); a bare scalar param is truthy but not
        // an array ("must specify an array ...").
        if !hash_form && scalar_form {
            return Ok(batch_error_body(serde_json::json!([
                "must specify an array with entry format { id, assignment_id }"
            ])));
        }
        return Ok(batch_error_body(serde_json::json!([
            "no assignment_overrides values present"
        ])));
    }

    // Indexed maps must cover exactly 0..n-1 (Canvas deserialize_overrides).
    let mut entries: Vec<Vec<(String, i64)>> = append_form;
    if !indexed_form.is_empty() {
        let mut indices: Vec<i64> = indexed_form.keys().copied().collect();
        indices.sort_unstable();
        if indices != (0..indices.len() as i64).collect::<Vec<_>>() {
            return Ok(batch_error_body(serde_json::json!([
                "no assignment_overrides values present"
            ])));
        }
        entries = indices
            .into_iter()
            .map(|index| indexed_form.remove(&index).unwrap_or_default())
            .collect();
    }

    // Every entry needs both keys.
    if !entries
        .iter()
        .all(|entry| entry.iter().any(|(k, _)| k == "id"))
        || !entries
            .iter()
            .all(|entry| entry.iter().any(|(k, _)| k == "assignment_id"))
    {
        return Ok(batch_error_body(serde_json::json!([
            "must specify an array with entry format { id, assignment_id }"
        ])));
    }

    // Active assignments of this course (unknown assignment ids silently
    // drop to nulls, Canvas `next unless assignment`).
    let requested_assignment_ids: Vec<i64> = entries
        .iter()
        .filter_map(|entry| {
            entry
                .iter()
                .find(|(k, _)| k == "assignment_id")
                .map(|(_, v)| *v)
        })
        .collect();
    let known_assignments: HashSet<i64> =
        sqlx::query_scalar("SELECT id FROM assignments WHERE course_id = $1 AND id = ANY($2)")
            .bind(course_id)
            .bind(&requested_assignment_ids)
            .fetch_all(&state.db)
            .await?
            .into_iter()
            .collect();

    // Visible override ids per requested assignment.
    let mut visibility: HashMap<i64, HashSet<i64>> = HashMap::new();
    for assignment_id in &known_assignments {
        let ids = visible_override_ids(&state.db, course_id, *assignment_id, &auth).await?;
        visibility.insert(*assignment_id, ids);
    }

    let requested_override_ids: Vec<i64> = entries
        .iter()
        .filter_map(|entry| entry.iter().find(|(k, _)| k == "id").map(|(_, v)| *v))
        .collect();
    let overrides = fetch_overrides_by_ids(&state.db, &requested_override_ids).await?;

    // Response preserves request order; unknown/invisible entries are null.
    let mut ordered: Vec<Option<&AssignmentOverride>> = Vec::with_capacity(entries.len());
    for entry in &entries {
        let assignment_id = entry
            .iter()
            .find(|(k, _)| k == "assignment_id")
            .map(|(_, v)| *v);
        let override_id = entry.iter().find(|(k, _)| k == "id").map(|(_, v)| *v);
        let found = assignment_id
            .filter(|aid| known_assignments.contains(aid))
            .and_then(|aid| {
                let visible = visibility.get(&aid)?;
                let override_row = overrides.get(&override_id?)?;
                if override_row.assignment_id == aid && visible.contains(&override_row.id) {
                    Some(override_row)
                } else {
                    None
                }
            });
        ordered.push(found);
    }

    let values: Vec<serde_json::Value> = ordered
        .into_iter()
        .map(|row| match row {
            Some(override_row) => serde_json::to_value(override_row).unwrap_or_default(),
            None => serde_json::Value::Null,
        })
        .collect();

    Ok((StatusCode::OK, Json(serde_json::Value::Array(values))))
}

async fn interpret_batch_entries(
    pool: &PgPool,
    course_id: i64,
    raw_entries: &[serde_json::Value],
    for_update: bool,
) -> Result<
    (
        Vec<Option<String>>,
        Vec<BatchOverrideEntry>,
        Vec<Option<ResolvedBatchTarget>>,
        Vec<Option<AssignmentOverride>>,
    ),
    ApiError,
> {
    let parsed: Vec<BatchOverrideEntry> = raw_entries.iter().map(parse_batch_entry).collect();
    let mut errors: Vec<Option<String>> = vec![None; parsed.len()];
    let mut targets: Vec<Option<ResolvedBatchTarget>> = vec![None; parsed.len()];
    let mut existing: Vec<Option<AssignmentOverride>> = vec![None; parsed.len()];

    // Structure checks first (Canvas `check_property`), so a missing id is
    // reported even when the assignment is also unknown.
    for (index, entry) in parsed.iter().enumerate() {
        if entry.assignment_id.is_none() {
            errors[index] = Some("must specify an assignment id".to_string());
        }
        if for_update {
            if entry.id.is_none() && errors[index].is_none() {
                errors[index] = Some("must specify an override id".to_string());
            }
        } else if entry.id.is_some() && errors[index].is_none() {
            errors[index] = Some("may not specify an override id".to_string());
        }
    }
    // Canvas returns before interpreting anything once a structure error
    // exists (`return nil, all_errors unless all_errors.compact.blank?`).
    if errors.iter().any(Option::is_some) {
        return Ok((errors, parsed, targets, existing));
    }

    // Assignments of this course.
    let assignment_ids: Vec<i64> = parsed.iter().filter_map(|e| e.assignment_id).collect();
    let known_assignments: HashSet<i64> = if assignment_ids.is_empty() {
        HashSet::new()
    } else {
        sqlx::query_scalar("SELECT id FROM assignments WHERE course_id = $1 AND id = ANY($2)")
            .bind(course_id)
            .bind(&assignment_ids)
            .fetch_all(pool)
            .await?
            .into_iter()
            .collect()
    };

    for (index, entry) in parsed.iter().enumerate() {
        if errors[index].is_some() {
            continue;
        }
        let assignment_id = entry.assignment_id.unwrap_or(0);
        if !known_assignments.contains(&assignment_id) {
            errors[index] = Some("assignment not found".to_string());
            continue;
        }

        let mut entry_errors: Vec<String> = Vec::new();

        if for_update {
            // The override must exist, be active and belong to the entry's
            // assignment (teacher callers see every active override).
            let row: Option<AssignmentOverride> = sqlx::query_as(
                r#"
                SELECT id, assignment_id, title, due_at, unlock_at, lock_at,
                       student_ids, course_section_id, group_id, workflow_state
                FROM assignment_overrides
                WHERE id = $1 AND assignment_id = $2 AND workflow_state <> 'deleted'
                "#,
            )
            .bind(entry.id.unwrap_or(0))
            .bind(assignment_id)
            .fetch_optional(pool)
            .await?;
            let Some(row) = row else {
                errors[index] = Some("override not found".to_string());
                continue;
            };
            existing[index] = Some(row);
        }

        // Target resolution. Creates need a target; updates only resolve a
        // target when an adhoc override actually supplies a replacement
        // `student_ids` set (Canvas passes the override's set_type, which
        // skips the target branches — an adhoc update without student_ids
        // keeps its set, and non-adhoc overrides keep theirs).
        let needs_target = if for_update {
            existing[index]
                .as_ref()
                .is_some_and(|row| !row.student_ids.is_empty())
                && entry.student_ids.is_some()
        } else {
            true
        };
        if needs_target {
            match resolve_batch_target(pool, course_id, entry).await? {
                Ok(target) => {
                    if let Some(target) = target {
                        targets[index] = Some(target);
                    } else {
                        entry_errors.push(
                            "one of student_ids, group_id, or course_section_id is required"
                                .to_string(),
                        );
                    }
                }
                Err(message) => entry_errors.push(message),
            }
        }

        // Date parse errors (unparseable values were treated as absent while
        // parsing the entry; re-parse the raw value to surface the error).
        for field in ["due_at", "unlock_at", "lock_at"] {
            if let Some(raw) = raw_entries[index].get(field) {
                if let Err(message) = parse_batch_date(raw, field) {
                    entry_errors.push(message);
                }
            }
        }

        if !entry_errors.is_empty() {
            errors[index] = Some(entry_errors.join(", "));
        }
    }

    Ok((errors, parsed, targets, existing))
}

async fn batch_create_assignment_overrides(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    body: Bytes,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    ensure_course_not_deleted(&state.db, course_id).await?;

    // Canvas `require_all_assignments_edit`: course-level
    // manage_assignments_edit.
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let payload: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadRequest("invalid JSON body".into()))?;
    let raw = body_override_payload(&payload);
    let entries = match deserialize_overrides(&raw) {
        DeserializedOverrides::Blank => {
            return Ok(batch_error_body(serde_json::json!([
                "no assignment override data present"
            ])));
        }
        DeserializedOverrides::NotAnArray => {
            return Ok(batch_error_body(serde_json::json!([
                "must specify an array of overrides"
            ])));
        }
        DeserializedOverrides::Entries(entries) => entries,
    };

    let (errors, parsed, targets, _) =
        interpret_batch_entries(&state.db, course_id, &entries, false).await?;
    if errors.iter().any(Option::is_some) {
        let listed: Vec<serde_json::Value> = errors
            .into_iter()
            .map(|error| match error {
                Some(message) => serde_json::json!([message]),
                None => serde_json::Value::Null,
            })
            .collect();
        return Ok(batch_error_body(serde_json::Value::Array(listed)));
    }

    let mut tx = state.db.begin().await?;
    let mut created: Vec<AssignmentOverride> = Vec::with_capacity(parsed.len());
    for (index, entry) in parsed.iter().enumerate() {
        let target = targets[index].clone().expect("validated above");
        // Canvas `set_title_if_needed` / `title_from_students`: adhoc titles
        // default to the student count, group/section titles to the set name.
        let (student_ids, course_section_id, group_id, title) = match &target {
            ResolvedBatchTarget::Adhoc(ids) => (
                ids.clone(),
                None,
                None,
                entry
                    .title
                    .clone()
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| title_from_student_count(ids.len())),
            ),
            ResolvedBatchTarget::Group(id) => {
                let name: String = sqlx::query_scalar("SELECT name FROM groups WHERE id = $1")
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await?;
                (Vec::new(), None, Some(*id), name)
            }
            ResolvedBatchTarget::Section(id) => {
                let name: String =
                    sqlx::query_scalar("SELECT name FROM course_sections WHERE id = $1")
                        .bind(id)
                        .fetch_one(&mut *tx)
                        .await?;
                (Vec::new(), Some(*id), None, name)
            }
        };

        let row: AssignmentOverride = sqlx::query_as(
            r#"
            INSERT INTO assignment_overrides
                (assignment_id, title, due_at, unlock_at, lock_at,
                 student_ids, course_section_id, group_id)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            RETURNING id, assignment_id, title, due_at, unlock_at, lock_at,
                      student_ids, course_section_id, group_id, workflow_state
            "#,
        )
        .bind(entry.assignment_id.unwrap_or(0))
        .bind(&title)
        .bind(entry.due_at.flatten())
        .bind(entry.unlock_at.flatten())
        .bind(entry.lock_at.flatten())
        .bind(&student_ids)
        .bind(course_section_id)
        .bind(group_id)
        .fetch_one(&mut *tx)
        .await?;
        created.push(row);
    }
    tx.commit().await?;

    let values: Vec<serde_json::Value> = created
        .iter()
        .map(|row| serde_json::to_value(row).unwrap_or_default())
        .collect();
    Ok((StatusCode::OK, Json(serde_json::Value::Array(values))))
}

async fn batch_update_assignment_overrides(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    body: Bytes,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    ensure_course_not_deleted(&state.db, course_id).await?;

    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let payload: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadRequest("invalid JSON body".into()))?;
    let raw = body_override_payload(&payload);
    let entries = match deserialize_overrides(&raw) {
        DeserializedOverrides::Blank => {
            return Ok(batch_error_body(serde_json::json!([
                "no assignment override data present"
            ])));
        }
        DeserializedOverrides::NotAnArray => {
            return Ok(batch_error_body(serde_json::json!([
                "must specify an array of overrides"
            ])));
        }
        DeserializedOverrides::Entries(entries) => entries,
    };

    let (errors, parsed, targets, existing) =
        interpret_batch_entries(&state.db, course_id, &entries, true).await?;
    if errors.iter().any(Option::is_some) {
        let listed: Vec<serde_json::Value> = errors
            .into_iter()
            .map(|error| match error {
                Some(message) => serde_json::json!([message]),
                None => serde_json::Value::Null,
            })
            .collect();
        return Ok(batch_error_body(serde_json::Value::Array(listed)));
    }

    let mut tx = state.db.begin().await?;
    let mut updated: Vec<AssignmentOverride> = Vec::with_capacity(parsed.len());
    for (index, entry) in parsed.iter().enumerate() {
        let current = existing[index].clone().expect("validated above");
        let is_adhoc = !current.student_ids.is_empty();

        // Target sets of group/section overrides cannot change; an adhoc
        // override without student_ids keeps its set. A resolved target on
        // an update entry is the adhoc replacement set (validated above).
        let (student_ids, course_section_id, group_id) = if is_adhoc {
            match &targets[index] {
                Some(ResolvedBatchTarget::Adhoc(ids)) => (ids.clone(), None, None),
                _ => (current.student_ids.clone(), None, None),
            }
        } else {
            (Vec::new(), current.course_section_id, current.group_id)
        };

        let title = if is_adhoc {
            entry
                .title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| current.title.clone())
        } else {
            current.title.clone()
        };

        let row: AssignmentOverride = sqlx::query_as(
            r#"
            UPDATE assignment_overrides
            SET title = $3, due_at = $4, unlock_at = $5, lock_at = $6,
                student_ids = $7, course_section_id = $8, group_id = $9,
                updated_at = now()
            WHERE id = $1 AND assignment_id = $2 AND workflow_state <> 'deleted'
            RETURNING id, assignment_id, title, due_at, unlock_at, lock_at,
                      student_ids, course_section_id, group_id, workflow_state
            "#,
        )
        .bind(current.id)
        .bind(current.assignment_id)
        .bind(&title)
        .bind(entry.due_at.flatten())
        .bind(entry.unlock_at.flatten())
        .bind(entry.lock_at.flatten())
        .bind(&student_ids)
        .bind(course_section_id)
        .bind(group_id)
        .fetch_one(&mut *tx)
        .await?;
        updated.push(row);
    }
    tx.commit().await?;

    let values: Vec<serde_json::Value> = updated
        .iter()
        .map(|row| serde_json::to_value(row).unwrap_or_default())
        .collect();
    Ok((StatusCode::OK, Json(serde_json::Value::Array(values))))
}

async fn assignment_override_alias(
    pool: &PgPool,
    course_id: i64,
    assignment_id: i64,
    group_id: Option<i64>,
    section_id: Option<i64>,
    auth: &AuthUser,
) -> Result<(StatusCode, [(axum::http::HeaderName, String); 1]), ApiError> {
    ensure_course_not_deleted(pool, course_id).await?;

    if !check_enrolled_or_admin(pool, auth.id, course_id, auth).await? {
        return Err(ApiError::Forbidden);
    }

    let row: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM assignments WHERE id = $1 AND course_id = $2")
            .bind(assignment_id)
            .bind(course_id)
            .fetch_optional(pool)
            .await?;
    row.ok_or(ApiError::NotFound)?;

    let visible = visible_override_ids(pool, course_id, assignment_id, auth).await?;
    let override_id: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT id FROM assignment_overrides
        WHERE assignment_id = $1 AND workflow_state <> 'deleted'
          AND (($2::bigint IS NOT NULL AND group_id = $2)
            OR ($3::bigint IS NOT NULL AND course_section_id = $3))
        ORDER BY id ASC
        LIMIT 1
        "#,
    )
    .bind(assignment_id)
    .bind(group_id)
    .bind(section_id)
    .fetch_optional(pool)
    .await?;

    let Some(override_id) = override_id.filter(|id| visible.contains(id)) else {
        return Err(ApiError::NotFound);
    };

    let location =
        format!("/api/v1/courses/{course_id}/assignments/{assignment_id}/overrides/{override_id}");
    Ok((
        StatusCode::FOUND,
        [(axum::http::header::LOCATION, location)],
    ))
}

async fn group_assignment_override_alias(
    State(state): State<AppState>,
    Path((group_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<(StatusCode, [(axum::http::HeaderName, String); 1]), ApiError> {
    let course_id: Option<i64> = sqlx::query_scalar(
        "SELECT course_id FROM groups WHERE id = $1 AND course_id IS NOT NULL AND workflow_state <> 'deleted'",
    )
    .bind(group_id)
    .fetch_optional(&state.db)
    .await?;
    let course_id = course_id.ok_or(ApiError::NotFound)?;

    assignment_override_alias(
        &state.db,
        course_id,
        assignment_id,
        Some(group_id),
        None,
        &auth,
    )
    .await
}

async fn section_assignment_override_alias(
    State(state): State<AppState>,
    Path((section_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<(StatusCode, [(axum::http::HeaderName, String); 1]), ApiError> {
    let course_id: Option<i64> = sqlx::query_scalar(
        "SELECT course_id FROM course_sections WHERE id = $1 AND workflow_state <> 'deleted'",
    )
    .bind(section_id)
    .fetch_optional(&state.db)
    .await?;
    let course_id = course_id.ok_or(ApiError::NotFound)?;

    assignment_override_alias(
        &state.db,
        course_id,
        assignment_id,
        None,
        Some(section_id),
        &auth,
    )
    .await
}

// ---------------------------------------------------------------------------
// Assignment extensions + section-scoped submission create (Canvas
// AssignmentExtensionsController#create and the section twin of
// submissions#create from the routes.rb context loop; the moderated /
// provisional grading routes live above via main's implementations).
// ---------------------------------------------------------------------------

async fn create_assignment_extension(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_course_not_deleted(&state.db, course_id).await?;
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    // Canvas: authorized_action?(@assignment, @current_user, :create) — the
    // course-scoped manage right; crate mapping is check_teacher_or_admin.
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas: reject! "missing required key :assignment_extensions", 400.
    let Some(extensions) = payload
        .get("assignment_extensions")
        .and_then(|v| v.as_array())
    else {
        return Err(ApiError::BadRequest(
            "missing required key :assignment_extensions".into(),
        ));
    };

    // Canvas: every entry needs both user_id and extra_attempts, else 400.
    for ext in extensions {
        if ext.get("user_id").and_then(|v| v.as_i64()).is_none()
            || ext.get("extra_attempts").and_then(|v| v.as_i64()).is_none()
        {
            return Err(ApiError::BadRequest(
                ":assignment_extensions must be in this format: { user_id: 1, extra_attempts: 2 }"
                    .into(),
            ));
        }
    }

    // Apply each extension to the student's submission for this assignment.
    // Canvas requires extra_attempts >= 0 (Submission numericality) — invalid
    // values are a 400 with the per-user error list.
    let mut applied: Vec<serde_json::Value> = Vec::new();
    let mut errors: Vec<serde_json::Value> = Vec::new();
    for ext in extensions {
        let user_id = ext.get("user_id").and_then(|v| v.as_i64()).unwrap();
        let extra_attempts = ext.get("extra_attempts").and_then(|v| v.as_i64()).unwrap();
        if extra_attempts < 0 {
            errors.push(serde_json::json!({
                "user_id": user_id,
                "errors": ["Extra attempts must be greater than or equal to 0"],
            }));
            continue;
        }
        let updated: Option<()> = sqlx::query_scalar(
            r#"
            UPDATE submissions
            SET extra_attempts = $3, updated_at = now()
            WHERE assignment_id = $1 AND user_id = $2
            RETURNING 1
            "#,
        )
        .bind(assignment_id)
        .bind(user_id)
        .bind(extra_attempts)
        .fetch_optional(&state.db)
        .await?;
        if updated.is_some() {
            applied.push(serde_json::json!({
                "user_id": user_id,
                "extra_attempts": extra_attempts,
            }));
        }
    }

    if !errors.is_empty() {
        return Err(ApiError::BadRequest(
            serde_json::to_string(&serde_json::json!({ "errors": errors }))
                .unwrap_or_else(|_| "invalid assignment extensions".into()),
        ));
    }

    // Canvas: render json: { assignment_extensions: } — 200, not 201.
    Ok(Json(serde_json::json!({
        "assignment_extensions": applied,
    })))
}

async fn section_create_submission(
    State(state): State<AppState>,
    Path((section_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<CreateSubmission>,
) -> Result<(StatusCode, Json<Submission>), ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    // The submission belongs to the course; the caller must be enrolled in
    // this specific section (Canvas scopes @context to the section).
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let enrolled: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM enrollments
        WHERE user_id = $1 AND course_id = $2 AND course_section_id = $3
          AND role = 'student' AND workflow_state <> 'deleted'
        LIMIT 1
        "#,
    )
    .bind(auth.id)
    .bind(course_id)
    .bind(section_id)
    .fetch_optional(&state.db)
    .await?;

    if enrolled.is_none() {
        return Err(ApiError::Forbidden);
    }

    // Same upsert as the course-level create_submission.
    let submission: Submission = sqlx::query_as(
        r#"
        INSERT INTO submissions (assignment_id, user_id, body, submission_type, anonymous_id)
        VALUES ($1, $2, $3, 'online_text_entry', gen_random_uuid()::text)
        ON CONFLICT (assignment_id, user_id) DO UPDATE
        SET body = $3, submission_type = 'online_text_entry', submitted_at = now(),
            anonymous_id = COALESCE(submissions.anonymous_id, gen_random_uuid()::text)
        RETURNING id, assignment_id, user_id, body, score::float8, submitted_at, created_at, updated_at
        "#,
    )
    .bind(assignment_id)
    .bind(auth.id)
    .bind(&payload.body)
    .fetch_one(&state.db)
    .await?;

    Ok((StatusCode::CREATED, Json(submission)))
}

// ---------------------------------------------------------------------------
// Assignments API tail (Canvas AssignmentsApiController#user_index /
// student_group_members / duplicate / bulk_update / retry_alignment_clone /
// accessibility_scan / accessibility_queue_scan; issue #55)
// ---------------------------------------------------------------------------

async fn user_index_assignments(
    State(state): State<AppState>,
    Path((user_id, course_id)): Path<(String, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<Assignment>>, ApiError> {
    let course: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM courses WHERE id = $1 AND workflow_state <> 'deleted'")
            .bind(course_id)
            .fetch_optional(&state.db)
            .await?;
    if course.is_none() {
        return Err(ApiError::NotFound);
    }

    // Resolve the target user ("self" or an id).
    let target_id = if user_id == "self" {
        auth.id
    } else {
        user_id.parse::<i64>().map_err(|_| ApiError::NotFound)?
    };
    let target: Option<(String,)> = sqlx::query_as("SELECT role FROM users WHERE id = $1")
        .bind(target_id)
        .fetch_optional(&state.db)
        .await?;
    let Some((target_role,)) = target else {
        return Err(ApiError::NotFound);
    };

    // Caller visibility: self, teacher of the course (viewing a student), or
    // global admin.
    let caller_is_teacher = check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await?;
    if target_id != auth.id && !is_admin(&auth) {
        if !caller_is_teacher {
            return Err(ApiError::Forbidden);
        }
        let student_row: Option<(i32,)> = sqlx::query_as(
            r#"
            SELECT 1 FROM enrollments
            WHERE course_id = $1 AND user_id = $2
              AND role = 'student' AND workflow_state <> 'deleted'
            LIMIT 1
            "#,
        )
        .bind(course_id)
        .bind(target_id)
        .fetch_optional(&state.db)
        .await?;
        if student_row.is_none() {
            return Err(ApiError::Forbidden);
        }
    }

    // The target user must be able to read the course (Canvas checks the
    // target's rights, not the caller's).
    let target_can_read = target_role == "admin"
        || sqlx::query_as::<_, (i32,)>(
            r#"
            SELECT 1 FROM enrollments
            WHERE course_id = $1 AND user_id = $2 AND workflow_state <> 'deleted'
            LIMIT 1
            "#,
        )
        .bind(course_id)
        .bind(target_id)
        .fetch_optional(&state.db)
        .await?
        .is_some();
    if !target_can_read {
        return Err(ApiError::Forbidden);
    }

    let rows: Vec<Assignment> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, description, points_possible::float8, due_at, created_at, updated_at
        FROM assignments
        WHERE course_id = $1
        ORDER BY created_at ASC
        "#,
    )
    .bind(course_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(rows))
}

async fn student_group_members(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;

    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas `@context.students.find(params[:user_id])`: the user must be an
    // active student of the course, else 404.
    let student: Option<(String,)> = sqlx::query_as(
        r#"
        SELECT u.name FROM enrollments e
        JOIN users u ON u.id = e.user_id
        WHERE e.course_id = $1 AND e.user_id = $2
          AND e.role = 'student' AND e.workflow_state <> 'deleted'
        LIMIT 1
        "#,
    )
    .bind(course_id)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((name,)) = student else {
        return Err(ApiError::NotFound);
    };

    // Canvas serializes BasicUser.id with `user.id.to_s`.
    Ok(Json(vec![serde_json::json!({
        "id": user_id.to_string(),
        "name": name,
    })]))
}

/// Canvas `get_copy_title(entity, "Copy", title)` against the course's
/// conflicting titles: "Essay" -> "Essay Copy", "Essay Copy" -> "Essay Copy 2".
fn duplicate_copy_title(title: &str, course_conflicts: &[String]) -> String {
    let normalize = |value: &str| value.replace(' ', "-").to_lowercase();
    let normalized = normalize(title);
    // Ruby /copy-[0-9]*$/ — the digit run may be empty.
    let is_multiple = normalized
        .rsplit_once("copy-")
        .is_some_and(|(_, digits)| digits.chars().all(|c| c.is_ascii_digit()));
    let ends_with_copy = normalized.ends_with("copy");

    let (potential, mut number) = if ends_with_copy || is_multiple {
        let trailing = normalized
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit())
            .collect::<Vec<_>>();
        let number = if trailing.is_empty() {
            2
        } else {
            trailing
                .iter()
                .rev()
                .collect::<String>()
                .parse::<u32>()
                .unwrap_or(2)
                + 1
        };
        (title.to_string(), number)
    } else {
        (format!("{title} Copy"), 2)
    };

    let title_base = if is_multiple {
        // Strip the trailing digits for the base ("Essay Copy 2" -> "Essay Copy ").
        let trimmed = title.trim_end_matches(|c: char| c.is_ascii_digit());
        format!("{trimmed} ")
    } else {
        format!("{potential} ")
    };

    let conflicts: HashSet<String> = course_conflicts.iter().map(|c| normalize(c)).collect();
    if !conflicts.contains(&normalize(&potential)) {
        return potential;
    }
    loop {
        let attempt = format!("{title_base}{number}");
        number += 1;
        if !conflicts.contains(&normalize(&attempt)) {
            return attempt;
        }
    }
}

async fn duplicate_assignment(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    RawQuery(raw_query): RawQuery,
    auth: AuthUser,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let course: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM courses WHERE id = $1 AND workflow_state <> 'deleted'")
            .bind(course_id)
            .fetch_optional(&state.db)
            .await?;
    if course.is_none() {
        return Err(ApiError::NotFound);
    }

    // Canvas looks the source up with find_by and answers 400 when missing.
    let source: Option<Assignment> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, description, points_possible::float8, due_at, created_at, updated_at
        FROM assignments WHERE id = $1 AND course_id = $2
        "#,
    )
    .bind(assignment_id)
    .bind(course_id)
    .fetch_optional(&state.db)
    .await?;
    let Some(source) = source else {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "assignment does not exist" })),
        ));
    };

    // Canvas authorized_action(source, :create).
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Optional cross-course duplicate target.
    let mut target_course_id = course_id;
    let mut target_assignment_id = Some(source.id);
    if let Some(query) = raw_query.as_deref() {
        for pair in query.split('&') {
            let Some((raw_key, raw_value)) = pair.split_once('=') else {
                continue;
            };
            let key = decode_query_component(raw_key);
            let value = decode_query_component(raw_value);
            if key == "target_course_id" {
                if let Ok(parsed) = value.parse::<i64>() {
                    target_course_id = parsed;
                }
            } else if key == "target_assignment_id" {
                target_assignment_id = value.parse::<i64>().ok();
            }
        }
    }
    if target_course_id != course_id {
        let target_course: Option<(i32,)> =
            sqlx::query_as("SELECT 1 FROM courses WHERE id = $1 AND workflow_state <> 'deleted'")
                .bind(target_course_id)
                .fetch_optional(&state.db)
                .await?;
        if target_course.is_none() {
            return Err(ApiError::NotFound);
        }
        // Canvas authorized_action(target_course, :manage_assignments_add).
        if !check_teacher_or_admin(&state.db, auth.id, target_course_id, &auth).await? {
            return Err(ApiError::Forbidden);
        }
    }

    // The target assignment positions the copy and (on retry) names it.
    let target_assignment: Option<Assignment> = match target_assignment_id {
        Some(id) if id != source.id => {
            sqlx::query_as(
                r#"
                SELECT id, course_id, title, description, points_possible::float8, due_at, created_at, updated_at
                FROM assignments WHERE id = $1 AND course_id = $2
                "#,
            )
            .bind(id)
            .bind(target_course_id)
            .fetch_optional(&state.db)
            .await?
        }
        _ => Some(source.clone()),
    };
    let Some(target_assignment) = target_assignment else {
        return Err(ApiError::NotFound);
    };

    // Title: on a failure retry Canvas reuses the failed copy's title.
    let copy_title = if target_assignment.id != source.id {
        target_assignment.title.clone()
    } else {
        let conflicts: Vec<String> =
            sqlx::query_scalar("SELECT title FROM assignments WHERE course_id = $1")
                .bind(course_id)
                .fetch_all(&state.db)
                .await?;
        duplicate_copy_title(&source.title, &conflicts)
    };

    // Canvas keeps the source's assignment group on a plain duplicate and
    // switches to the target assignment's group on a cross-course retry;
    // `clone` also copies the anonymous grading and peer review flags while
    // zeroing the peer review count (allocation feature off) and clearing
    // unique identifiers (star's anonymous_id).
    let (source_group, anonymous_grading, peer_reviews): (Option<i64>, bool, bool) = sqlx::query_as(
        "SELECT assignment_group_id, anonymous_grading, peer_reviews FROM assignments WHERE id = $1",
    )
    .bind(source.id)
    .fetch_one(&state.db)
    .await?;
    let group_id = if target_course_id != course_id {
        sqlx::query_scalar::<_, Option<i64>>(
            "SELECT assignment_group_id FROM assignments WHERE id = $1",
        )
        .bind(target_assignment.id)
        .fetch_one(&state.db)
        .await?
    } else {
        source_group
    };

    let mut tx = state.db.begin().await?;

    let copy: Assignment = sqlx::query_as(
        r#"
        INSERT INTO assignments
            (course_id, title, description, points_possible, due_at,
             assignment_group_id, anonymous_grading, peer_reviews,
             peer_review_count, peer_reviews_assign_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 0, NULL)
        RETURNING id, course_id, title, description, points_possible::float8, due_at, created_at, updated_at
        "#,
    )
    .bind(target_course_id)
    .bind(&copy_title)
    .bind(&source.description)
    .bind(source.points_possible)
    .bind(source.due_at)
    .bind(group_id)
    .bind(anonymous_grading)
    .bind(peer_reviews)
    .fetch_one(&mut *tx)
    .await?;

    // new_positions: every assignment of the copy's group keyed by id.
    // Star has no stored positions, so they are derived from id order
    // (Canvas moves the copy below the target assignment; the response
    // keeps the documented shape).
    let mut new_positions: HashMap<String, i64> = HashMap::new();
    if let Some(group_id) = group_id {
        let positions: Vec<(i64, i64)> = sqlx::query_as(
            r#"
            SELECT id, ROW_NUMBER() OVER (ORDER BY id)::bigint FROM assignments
            WHERE assignment_group_id = $1
            "#,
        )
        .bind(group_id)
        .fetch_all(&mut *tx)
        .await?;
        for (id, position) in positions {
            new_positions.insert(id.to_string(), position);
        }
    }
    tx.commit().await?;

    let mut value = serde_json::to_value(&copy).unwrap_or_default();
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "new_positions".to_string(),
            serde_json::to_value(&new_positions).unwrap_or_default(),
        );
    }
    Ok((StatusCode::OK, Json(value)))
}

async fn bulk_update_assignments(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    body: Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    let course: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM courses WHERE id = $1 AND workflow_state <> 'deleted'")
            .bind(course_id)
            .fetch_optional(&state.db)
            .await?;
    if course.is_none() {
        return Err(ApiError::NotFound);
    }

    // Canvas manage_assignments_edit on the course.
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let payload: serde_json::Value =
        serde_json::from_slice(&body).map_err(|_| ApiError::BadRequest("expected array".into()))?;
    let entries = payload
        .as_array()
        .ok_or_else(|| ApiError::BadRequest("expected array".into()))?;
    if entries.is_empty() || !entries.iter().all(|entry| entry.get("id").is_some()) {
        return Err(ApiError::BadRequest("missing assignment id".into()));
    }

    let requested: Vec<i64> = entries
        .iter()
        .map(|entry| entry.get("id").map(ruby_to_i).unwrap_or(0))
        .collect();

    let found: Vec<(i64,)> =
        sqlx::query_as("SELECT id FROM assignments WHERE course_id = $1 AND id = ANY($2)")
            .bind(course_id)
            .bind(&requested)
            .fetch_all(&state.db)
            .await?;
    // Canvas raises RecordNotFound when any requested id (or a duplicate
    // entry) does not resolve to an active assignment of the course.
    if found.len() != requested.len() {
        return Err(ApiError::NotFound);
    }

    let mut tx = state.db.begin().await?;
    let mut updated_count = 0i64;
    for entry in entries {
        let id = entry.get("id").map(ruby_to_i).unwrap_or(0);
        let Some(dates) = entry.get("all_dates").and_then(serde_json::Value::as_array) else {
            continue;
        };
        let mut changed = false;
        for date in dates {
            if date.get("base").and_then(serde_json::Value::as_bool) == Some(true) {
                // Base date: update the assignment's due_at (Star assignments
                // carry no unlock_at/lock_at columns).
                let due_at = match date.get("due_at") {
                    Some(serde_json::Value::Null) => None,
                    Some(value) => value.as_str().and_then(parse_canvas_datetime),
                    None => continue,
                };
                changed = true;
                sqlx::query("UPDATE assignments SET due_at = $2, updated_at = now() WHERE id = $1")
                    .bind(id)
                    .bind(due_at)
                    .execute(&mut *tx)
                    .await?;
            } else {
                // Override date: update the named override's date triple;
                // keys absent from the entry clear the override value
                // (Canvas sets a value only when the key is present).
                let Some(override_id) = date.get("id").map(ruby_to_i) else {
                    continue;
                };
                let override_row: Option<(i64,)> = sqlx::query_as(
                    "SELECT id FROM assignment_overrides \
                     WHERE id = $1 AND assignment_id = $2 AND workflow_state <> 'deleted'",
                )
                .bind(override_id)
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
                if override_row.is_none() {
                    // Canvas fails the queued progress without applying any
                    // change; the open transaction is dropped (rolled back).
                    let message =
                        format!("invalid assignment override id {override_id} for assignment {id}");
                    return Ok(Json(serde_json::json!({
                        "id": 0,
                        "context_id": course_id,
                        "context_type": "Course",
                        "user_id": auth.id,
                        "tag": "assignment_bulk_update",
                        "completion": 0,
                        "workflow_state": "failed",
                        "created_at": Utc::now(),
                        "updated_at": Utc::now(),
                        "url": "/api/v1/progress/0",
                        "results": { "message": message },
                    })));
                }
                let read_date = |field: &str| -> Option<DateTime<Utc>> {
                    match date.get(field) {
                        Some(serde_json::Value::Null) => None,
                        Some(value) => value.as_str().and_then(parse_canvas_datetime),
                        None => None,
                    }
                };
                changed = true;
                sqlx::query(
                    r#"
                    UPDATE assignment_overrides
                    SET due_at = $2, unlock_at = $3, lock_at = $4, updated_at = now()
                    WHERE id = $1
                    "#,
                )
                .bind(override_id)
                .bind(read_date("due_at"))
                .bind(read_date("unlock_at"))
                .bind(read_date("lock_at"))
                .execute(&mut *tx)
                .await?;
            }
        }
        if changed {
            updated_count += 1;
        }
    }
    tx.commit().await?;

    Ok(Json(serde_json::json!({
        "id": 0,
        "context_id": course_id,
        "context_type": "Course",
        "user_id": auth.id,
        "tag": "assignment_bulk_update",
        "completion": 100,
        "workflow_state": "completed",
        "created_at": Utc::now(),
        "updated_at": Utc::now(),
        "url": "/api/v1/progress/0",
        "results": { "updated_count": updated_count },
    })))
}

async fn retry_alignment_clone(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    RawQuery(raw_query): RawQuery,
    _auth: AuthUser,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let course: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM courses WHERE id = $1 AND workflow_state <> 'deleted'")
            .bind(course_id)
            .fetch_optional(&state.db)
            .await?;
    if course.is_none() {
        return Err(ApiError::NotFound);
    }

    // Resolve the target assignment (Canvas: the assignment itself unless a
    // target_assignment_id is given).
    let mut target_id = assignment_id;
    if let Some(query) = raw_query.as_deref() {
        for pair in query.split('&') {
            let Some((raw_key, raw_value)) = pair.split_once('=') else {
                continue;
            };
            if decode_query_component(raw_key) == "target_assignment_id" {
                if let Ok(parsed) = decode_query_component(raw_value).parse::<i64>() {
                    target_id = parsed;
                }
            }
        }
    }
    let target: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM assignments WHERE id = $1 AND course_id = $2")
            .bind(target_id)
            .bind(course_id)
            .fetch_optional(&state.db)
            .await?;
    if target.is_none() {
        return Err(ApiError::NotFound);
    }

    // No duplication workflow states exist in the Star schema, so the
    // state guard can never pass.
    Ok((
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": "invalid status" })),
    ))
}

async fn assignment_accessibility_scan(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    let course: Option<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT id, account_id FROM courses WHERE id = $1 AND workflow_state <> 'deleted'",
    )
    .bind(course_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((_course, account_id)) = course else {
        return Err(ApiError::NotFound);
    };

    // Granular manage-course-content rights decompose the teacher's
    // manage_content in Canvas; teachers/admins hold them in star-lms.
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Course#a11y_checker_enabled?: the GA1 account flag, or the a11y_checker
    // account flag plus the course's EAP flag.
    let checker_enabled = match account_id {
        Some(account) => {
            let flags: Vec<(String, String)> = sqlx::query_as(
                r#"
                SELECT feature, state FROM feature_flags
                WHERE context_type = 'Account' AND context_id = $1
                  AND feature IN ('a11y_checker', 'a11y_checker_ga1')
                "#,
            )
            .bind(account)
            .fetch_all(&state.db)
            .await?;
            let account_flag = |name: &str| {
                flags
                    .iter()
                    .any(|(feature, state)| feature == name && state == "enabled")
            };
            let ga1 = account_flag("a11y_checker_ga1");
            let base = account_flag("a11y_checker");
            let eap = if base {
                sqlx::query_as::<_, (String, String)>(
                    r#"
                    SELECT feature, state FROM feature_flags
                    WHERE context_type = 'Course' AND context_id = $1
                      AND feature = 'a11y_checker_eap'
                    "#,
                )
                .bind(course_id)
                .fetch_optional(&state.db)
                .await?
                .is_some_and(|(_, state)| state == "enabled")
            } else {
                false
            };
            ga1 || (base && eap)
        }
        None => false,
    };
    if !checker_enabled {
        return Err(ApiError::Forbidden);
    }

    let assignment: Option<(i64, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id, title, updated_at FROM assignments WHERE id = $1 AND course_id = $2",
    )
    .bind(assignment_id)
    .bind(course_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((id, title, updated_at)) = assignment else {
        return Err(ApiError::NotFound);
    };

    Ok(Json(serde_json::json!({
        "id": id,
        "resource_id": id,
        "resource_type": "Assignment",
        "resource_name": title,
        "resource_workflow_state": "published",
        "resource_updated_at": updated_at.to_rfc3339(),
        "resource_url": format!("/courses/{course_id}/assignments/{id}"),
        "resource_scan_path": serde_json::Value::Null,
        "workflow_state": "completed",
        "error_message": "",
        "issue_count": 0,
        "issues": [],
    })))
}

async fn assignment_accessibility_scan_sync(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    assignment_accessibility_scan(State(state), Path((course_id, assignment_id)), auth).await
}

async fn assignment_accessibility_queue_scan(
    State(state): State<AppState>,
    Path((course_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    assignment_accessibility_scan(State(state), Path((course_id, assignment_id)), auth).await
}

// ---------------------------------------------------------------------------
// Canvas `submissions_api` — the section twins and the course level bulk
// grade update.
//
// Canvas mounts `SubmissionsApiController` twice: under a course and under a
// section (`sections_api` reuses it with the section as the context). The
// section twins and the course level bulk grade update were missing.
//
// Canvas `Submission.process_bulk_update` reads `grade_data` as
// `{ assignment_id => { user_id => { posted_grade, ... } } }`; when the
// assignment id is part of the path the map is `{ user_id => { ... } }` for
// that one assignment.
// ---------------------------------------------------------------------------

/// The preference key of the rubric read state
/// (Canvas `User#unread_rubric_assessments?`).
const UNREAD_RUBRIC_KEY: &str = "unread_rubric_comments";

/// The preference key of the document annotation read state
/// (Canvas `User#unread_submission_annotations?`).
const UNREAD_ANNOTATIONS_KEY: &str = "unread_submission_annotations";

/// The read state families of the submission routes.
#[derive(Debug, Clone, Copy)]
enum ReadStateKind {
    Rubric,
    Annotations,
}

impl ReadStateKind {
    /// The user preference Canvas keeps the flag in.
    fn preference_key(self) -> &'static str {
        match self {
            ReadStateKind::Rubric => UNREAD_RUBRIC_KEY,
            ReadStateKind::Annotations => UNREAD_ANNOTATIONS_KEY,
        }
    }
}

/// The Canvas global id of a submission (`submission-42`).
fn submission_global_id(submission_id: i64) -> String {
    format!("submission-{submission_id}")
}

async fn find_submission(pool: &PgPool, assignment_id: i64, user_id: i64) -> Result<i64, ApiError> {
    let row: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM submissions WHERE assignment_id = $1 AND user_id = $2")
            .bind(assignment_id)
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
    row.map(|(id,)| id).ok_or(ApiError::NotFound)
}

async fn submission_unread_preference(
    pool: &PgPool,
    user_id: i64,
    key: &str,
    submission_id: i64,
) -> Result<bool, ApiError> {
    let row: Option<(serde_json::Value,)> = sqlx::query_as(
        "SELECT COALESCE(preferences -> $2::text, 'null'::jsonb) \
         FROM user_preferences WHERE user_id = $1",
    )
    .bind(user_id)
    .bind(key)
    .fetch_optional(pool)
    .await?;

    let Some((value,)) = row else {
        return Ok(false);
    };
    Ok(value
        .get(submission_global_id(submission_id))
        .and_then(|flag| flag.as_bool())
        .unwrap_or(false))
}

async fn clear_submission_unread_preference(
    pool: &PgPool,
    user_id: i64,
    key: &str,
    submission_id: i64,
) -> Result<(), ApiError> {
    sqlx::query(
        r#"
        INSERT INTO user_preferences (user_id, preferences)
        VALUES ($1, '{}'::jsonb)
        ON CONFLICT (user_id) DO UPDATE
        SET preferences = jsonb_set(
                user_preferences.preferences,
                ARRAY[$2::text],
                (COALESCE(user_preferences.preferences -> $2::text, '{}'::jsonb) - $3::text),
                true),
            updated_at = now()
        "#,
    )
    .bind(user_id)
    .bind(key)
    .bind(submission_global_id(submission_id))
    .execute(pool)
    .await?;
    Ok(())
}

/// The Progress shaped body of a bulk update. The port applies the grades
/// before it answers, so the progress is already completed.
fn bulk_update_progress(
    context_id: i64,
    context_type: &str,
    user_id: i64,
    tag: &str,
) -> serde_json::Value {
    serde_json::json!({
        "id": 0,
        "context_id": context_id,
        "context_type": context_type,
        "user_id": user_id,
        "tag": tag,
        "completion": 100,
        "workflow_state": "completed",
        "created_at": Utc::now(),
        "updated_at": Utc::now(),
        "url": String::from("/api/v1/progress/0"),
    })
}

/// The `grade_data` of a bulk update.
fn parse_grade_data(body: &Bytes) -> Result<serde_json::Map<String, serde_json::Value>, ApiError> {
    // Canvas answers a missing or empty `grade_data` with a 400 and a single
    // `error` key of its own
    // (`app/controllers/submissions_api_controller.rb:1388-1391`).
    let missing =
        || ApiError::canvas_error(StatusCode::BAD_REQUEST, "'grade_data' parameter required");
    let payload: serde_json::Value = serde_json::from_slice(body).map_err(|_| missing())?;
    let grade_data = payload
        .get("grade_data")
        .and_then(|value| value.as_object())
        .ok_or_else(missing)?;
    if grade_data.is_empty() {
        return Err(missing());
    }
    Ok(grade_data.clone())
}

async fn apply_bulk_grade_data(
    state: &AppState,
    auth: &AuthUser,
    course_id: i64,
    section_id: Option<i64>,
    assignment_id: Option<i64>,
    grade_data: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), ApiError> {
    // Normalise the payload into (assignment, users) pairs.
    let mut pairs: Vec<(i64, &serde_json::Map<String, serde_json::Value>)> = Vec::new();
    match assignment_id {
        Some(id) => pairs.push((id, grade_data)),
        None => {
            for (raw_assignment_id, user_grades) in grade_data {
                let Ok(id) = raw_assignment_id.parse::<i64>() else {
                    continue;
                };
                if let Some(users) = user_grades.as_object() {
                    pairs.push((id, users));
                }
            }
        }
    }

    // Canvas resolves the assignments FIRST and refuses the whole request
    // before it grades anything
    // (`app/controllers/submissions_api_controller.rb:1399-1417`): an
    // assignment that is not published answers the unauthorized action, and
    // an assignment that does not exist answers the 400 — in that order, and
    // neither of them writes a grade.
    let mut unknown_assignments: Vec<i64> = Vec::new();
    let mut unpublished = false;
    let mut resolved: Vec<(i64, &serde_json::Map<String, serde_json::Value>)> = Vec::new();

    for (target_assignment, user_grades) in pairs {
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT workflow_state FROM assignments WHERE id = $1 AND course_id = $2",
        )
        .bind(target_assignment)
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;

        let Some((workflow_state,)) = row else {
            if !unknown_assignments.contains(&target_assignment) {
                unknown_assignments.push(target_assignment);
            }
            continue;
        };
        // Canvas only grades published assignments
        // (`app/models/submission.rb:3400-3408`): an assignment that is not
        // published makes the whole progress fail.
        if workflow_state != "published" {
            unpublished = true;
            continue;
        }
        resolved.push((target_assignment, user_grades));
    }

    // Canvas refuses the whole request before it grades anything: the
    // unauthorized action for an assignment that is not published, and the
    // 400 for an assignment that does not exist
    // (`app/controllers/submissions_api_controller.rb:1401-1417`). The
    // rights are checked before the ids are reported, so the error does not
    // leak which assignments exist.
    if unpublished {
        return Err(ApiError::Forbidden);
    }
    if !unknown_assignments.is_empty() {
        let ids = unknown_assignments
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(ApiError::BadRequest(format!(
            "Some assignments could not be found: ( {ids} )"
        )));
    }

    for (target_assignment, user_grades) in resolved {
        // Canvas' `save_grade_to_submission` publishes the grade only when the
        // assignment does not post by hand
        // (`app/models/abstract_assignment.rb:2549-2550`).
        let posts_manually =
            assignment_posts_manually(&state.db, target_assignment, course_id).await?;

        for (raw_user_id, grade) in user_grades {
            let Ok(user_id) = raw_user_id.parse::<i64>() else {
                continue;
            };
            // The student has to be in the course, and in the section when
            // the request is section scoped.
            let in_course: Option<(i32,)> = sqlx::query_as(
                "SELECT 1 FROM enrollments \
                 WHERE course_id = $1 AND user_id = $2 \
                   AND workflow_state <> 'deleted' LIMIT 1",
            )
            .bind(course_id)
            .bind(user_id)
            .fetch_optional(&state.db)
            .await?;
            if in_course.is_none() {
                continue;
            }

            // Canvas grades the STUDENTS the grader may see
            // (`app/models/submission.rb:3413-3415`:
            // `context.students_visible_to(grader, include: :inactive)`), so
            // a teacher or an observer of the course is not graded.
            let is_student: Option<(i32,)> = sqlx::query_as(
                "SELECT 1 FROM enrollments \
                 WHERE course_id = $1 AND user_id = $2 AND role = 'student' \
                   AND workflow_state <> 'deleted' LIMIT 1",
            )
            .bind(course_id)
            .bind(user_id)
            .fetch_optional(&state.db)
            .await?;
            if is_student.is_none() {
                continue;
            }
            if let Some(section_id) = section_id {
                let in_section: Option<(i32,)> = sqlx::query_as(
                    "SELECT 1 FROM enrollments \
                     WHERE course_section_id = $1 AND user_id = $2 \
                       AND role = 'student' AND workflow_state <> 'deleted' LIMIT 1",
                )
                .bind(section_id)
                .bind(user_id)
                .fetch_optional(&state.db)
                .await?;
                if in_section.is_none() {
                    continue;
                }
            }

            // Canvas reads `posted_grade` and `excuse` out of the entry
            // (`app/models/submission.rb:3432-3440`), and writes the grade
            // through `grade_student` — the same write the single submission
            // update does, so the score, the GRADE TEXT, the excuse, the
            // grader, the graded timestamp, the posted timestamp and the
            // workflow state are the ones Canvas writes.
            //
            // Canvas grades when the entry carries EITHER key
            // (`app/models/submission.rb:3428-3429`:
            // `user_data.key?(:posted_grade) || user_data.key?(:excuse)`), and
            // `compute_grade_and_score` turns a blank grade into a nil grade
            // and a nil score (`app/models/abstract_assignment.rb:1775-1786`).
            let submission_grade = if let Some(value) = grade.get("posted_grade") {
                match parse_grade_value(value)? {
                    Some(score) => SubmissionGrade::Score(score),
                    None => SubmissionGrade::Clear,
                }
            } else if let Some(excuse) = grade.get("excuse").and_then(|value| value.as_bool()) {
                if excuse {
                    SubmissionGrade::Excuse
                } else {
                    SubmissionGrade::Clear
                }
            } else {
                SubmissionGrade::Nothing
            };

            if submission_grade != SubmissionGrade::Nothing {
                write_grade(
                    &state.db,
                    target_assignment,
                    user_id,
                    auth.id,
                    submission_grade,
                    posts_manually,
                )
                .await?;
            }

            // The comment of a bulk update, with Canvas' hidden flag
            // (`app/models/submission.rb:3460-3470`):
            // `hidden: assignment.post_manually? && !submission.comments_posted?`.
            let Some(text_comment) = grade
                .get("text_comment")
                .and_then(|value| value.as_str())
                .filter(|text| !text.is_empty())
            else {
                continue;
            };
            let comments_posted: bool = sqlx::query_scalar(
                r#"
                SELECT EXISTS (
                    SELECT 1 FROM submissions
                    WHERE assignment_id = $1 AND user_id = $2
                      AND (posted_at IS NOT NULL OR posted_comments_at IS NOT NULL)
                )
                "#,
            )
            .bind(target_assignment)
            .bind(user_id)
            .fetch_one(&state.db)
            .await?;
            sqlx::query(
                r#"
                INSERT INTO submission_comments
                    (submission_id, author_id, comment, hidden)
                SELECT id, $3, $4, $5
                FROM submissions
                WHERE assignment_id = $1 AND user_id = $2
                "#,
            )
            .bind(target_assignment)
            .bind(user_id)
            .bind(auth.id)
            .bind(text_comment)
            .bind(posts_manually && !comments_posted)
            .execute(&state.db)
            .await?;
        }
    }

    Ok(())
}

async fn course_bulk_update_grades(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    body: Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    // Canvas reads `params[:grade_data]` before it checks the permission
    // (`app/controllers/submissions_api_controller.rb:1388-1391`).
    let grade_data = parse_grade_data(&body)?;
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    apply_bulk_grade_data(&state, &auth, course_id, None, None, &grade_data).await?;
    Ok(Json(bulk_update_progress(
        course_id,
        "Course",
        auth.id,
        "submissions_update",
    )))
}

async fn section_bulk_update_grades(
    State(state): State<AppState>,
    Path(section_id): Path<i64>,
    auth: AuthUser,
    body: Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    // Canvas reads `params[:grade_data]` before it checks the permission
    // (`app/controllers/submissions_api_controller.rb:1388-1391`).
    let grade_data = parse_grade_data(&body)?;
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    apply_bulk_grade_data(
        &state,
        &auth,
        course_id,
        Some(section_id),
        None,
        &grade_data,
    )
    .await?;
    Ok(Json(bulk_update_progress(
        section_id,
        "CourseSection",
        auth.id,
        "section_submissions_update",
    )))
}

async fn section_bulk_update_assignment_grades(
    State(state): State<AppState>,
    Path((section_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
    body: Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    // Canvas reads `params[:grade_data]` before it checks the permission
    // (`app/controllers/submissions_api_controller.rb:1388-1391`).
    let grade_data = parse_grade_data(&body)?;
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    apply_bulk_grade_data(
        &state,
        &auth,
        course_id,
        Some(section_id),
        Some(assignment_id),
        &grade_data,
    )
    .await?;
    Ok(Json(bulk_update_progress(
        section_id,
        "CourseSection",
        auth.id,
        "section_submissions_update",
    )))
}

async fn section_mark_submission_read(
    State(state): State<AppState>,
    Path((section_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    ensure_section_user(&state.db, section_id, user_id).await?;
    mark_submission_read_state(
        State(state),
        Path((course_id, assignment_id, user_id)),
        auth,
        true,
    )
    .await
}

async fn section_mark_submission_unread(
    State(state): State<AppState>,
    Path((section_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    ensure_section_user(&state.db, section_id, user_id).await?;
    mark_submission_read_state(
        State(state),
        Path((course_id, assignment_id, user_id)),
        auth,
        false,
    )
    .await
}

async fn mark_submission_item_read_for(
    state: &AppState,
    auth: &AuthUser,
    course_id: i64,
    assignment_id: i64,
    user_id: i64,
    item: &str,
) -> Result<StatusCode, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    let submission_id = find_submission(&state.db, assignment_id, user_id).await?;

    // Canvas authorizes the submission before it looks at the item
    // (`canvas-src/app/controllers/submissions_api_controller.rb:1493-1502`).
    //
    // The `mark_item_read` policy has TWO conditions
    // (`canvas-src/app/models/submission.rb:584-590`):
    //
    //     given do |user|
    //       user &&
    //         user.id == user_id &&
    //         assignment.published?
    //     end
    //     can :read and can :make_group_comment and can :submit and
    //         can :mark_item_read and can :read_comments
    //
    // `:mark_item_read` appears ONLY in that block — the later blocks grant
    // `:read`, `:comment`, `:read_grade`, `:download` and `:grade` to
    // teachers, observers and managers, but there is no teacher or admin
    // exception here — and the `assignment.published?` condition is PART of
    // it. So the owner of an UNPUBLISHED assignment is refused exactly as any
    // other caller is, and the port answers in the same order: the
    // authorization runs first, and only a caller who owns the submission of a
    // published assignment reaches the item check.
    if auth.id != user_id || !assignment_is_published(&state.db, assignment_id).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas' `ContentParticipation::CONTENT_ITEMS`
    // (`canvas-src/app/models/content_participation.rb:25`) is exactly
    // `grade`, `comment` and `rubric`, and the model validates the item
    // against it (`:34`).
    //
    // An item outside that set is not a 400 in Canvas: `participate` builds
    // the participation and `save!`s it, and the validation raises
    // `ActiveRecord::RecordInvalid` — which Rails answers 422
    // (`canvas-src/app/controllers/application_controller.rb:2196-2198` maps
    // the exception to its rescue response, and `RecordInvalid` is
    // `:unprocessable_entity`). The body is the generic handler's
    // `Api::Errors::Reporter.to_hash` shape (`:2293-2294`):
    // `{"errors":[{"field":...,"message":...,"error_code":...}]}` — the same
    // shape the recorded 422 answers carry
    // (`migration/rust/app-cases/http/lti-registrations-post-accounts-lti-registrations-install-from-template.body`).
    if !matches!(item, "grade" | "comment" | "rubric") {
        return Err(canvas_content_item_invalid());
    }

    sqlx::query(
        r#"
        INSERT INTO submission_reads (submission_id, user_id, read_state, read_at, source)
        VALUES ($1, $2, 'read', now(), $3)
        ON CONFLICT (submission_id, user_id) DO UPDATE
            SET read_state = 'read',
                read_at = now(),
                source = $3,
                updated_at = now()
        "#,
    )
    .bind(submission_id)
    .bind(user_id)
    .bind(format!("read/{item}"))
    .execute(&state.db)
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// Canvas' `assignment.published?` — the assignment's workflow state is
/// "published".
///
/// The assignment's workflow state is "published" or "unpublished"
/// (`canvas-src/app/models/abstract_assignment.rb:305` writes
/// "unpublished", and `:2212-2214` reads both `unpublished?` and
/// `published?`), and the port's column carries the same three states
/// (`migration/crates/star-db/migrations/0110_assignment_workflow_state.sql`).
async fn assignment_is_published(pool: &PgPool, assignment_id: i64) -> Result<bool, ApiError> {
    let row: Option<(String,)> =
        sqlx::query_as("SELECT workflow_state FROM assignments WHERE id = $1")
            .bind(assignment_id)
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(state,)| state == "published").unwrap_or(false))
}

/// Canvas' answer for a `content_item` outside `ContentParticipation::CONTENT_ITEMS`.
///
/// The generic handler renders a `RecordInvalid` through
/// `Api::Errors::Reporter.to_hash` (`canvas-src/app/controllers/application_controller.rb:2293-2294`),
/// which is `{"errors":[{"field":...,"message":...,"error_code":...}]}` — the
/// shape the recorded 422 answers carry. The body is a typed struct, because a
/// `serde_json::Value` sorts its keys.
fn canvas_content_item_invalid() -> ApiError {
    ApiError::canvas_json(
        StatusCode::UNPROCESSABLE_ENTITY,
        CanvasValidationErrors {
            errors: vec![CanvasValidationError {
                field: "content_item",
                message: "is not included in the list",
                error_code: "inclusion",
            }],
        },
    )
}

/// One entry of Canvas' `Api::Errors::Reporter.to_hash` shape.
#[derive(Debug, Serialize)]
struct CanvasValidationError {
    field: &'static str,
    message: &'static str,
    error_code: &'static str,
}

/// Canvas' `Api::Errors::Reporter.to_hash` shape.
#[derive(Debug, Serialize)]
struct CanvasValidationErrors {
    errors: Vec<CanvasValidationError>,
}

async fn course_mark_submission_item_read(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id, item)): Path<(i64, i64, i64, String)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    mark_submission_item_read_for(&state, &auth, course_id, assignment_id, user_id, &item).await
}

async fn section_mark_submission_item_read(
    State(state): State<AppState>,
    Path((section_id, assignment_id, user_id, item)): Path<(i64, i64, i64, String)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    ensure_section_user(&state.db, section_id, user_id).await?;
    mark_submission_item_read_for(&state, &auth, course_id, assignment_id, user_id, &item).await
}

async fn section_bulk_mark_read(
    State(state): State<AppState>,
    Path(section_id): Path<i64>,
    auth: AuthUser,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    let submission_ids = parse_submission_id_list(&body)?;

    if !submission_ids.is_empty() {
        sqlx::query(
            r#"
            INSERT INTO submission_reads (submission_id, user_id, read_state)
            SELECT s.id, $2, 'read'
            FROM submissions s
            JOIN assignments a ON a.id = s.assignment_id
            WHERE s.id = ANY($1) AND s.user_id = $2 AND a.course_id = $3
              AND EXISTS (SELECT 1 FROM enrollments e
                          WHERE e.course_section_id = $4 AND e.user_id = s.user_id
                            AND e.workflow_state <> 'deleted')
            ON CONFLICT (submission_id, user_id) DO UPDATE
            SET read_state = 'read', updated_at = now()
            "#,
        )
        .bind(&submission_ids)
        .bind(auth.id)
        .bind(course_id)
        .bind(section_id)
        .execute(&state.db)
        .await?;
    }

    Ok(StatusCode::NO_CONTENT)
}

async fn section_submissions_clear_unread(
    State(state): State<AppState>,
    Path((section_id, user_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    // The section spelling resolves its context before the right, exactly
    // like the course twin: Canvas's `get_course_from_section` runs as a
    // before_action (`application_controller.rb:3103-3108`), so an unknown
    // section is a 404 even for a caller who could never act. Then the
    // action checks `authorized_action(Account.site_admin, @current_user,
    // :manage_students)` (`submissions_api_controller.rb:1520`) — the shared
    // evaluator in the site admin account context, a 403 — and only then
    // `User.find(user_id)` (`submissions_api_controller.rb:1523`), a 404.
    let course_id = load_section_course(&state.db, section_id).await?;
    require_site_admin_manage_students(&state.db, auth.id).await?;

    let user: Option<(i64,)> = sqlx::query_as(r#"SELECT id FROM users WHERE id = $1"#)
        .bind(user_id)
        .fetch_optional(&state.db)
        .await?;
    if user.is_none() {
        return Err(ApiError::NotFound);
    }

    sqlx::query(
        r#"
        INSERT INTO submission_reads (submission_id, user_id, read_state, read_at, source)
        SELECT s.id, $2, 'read', now(), 'clear_unread'
        FROM submissions s
        JOIN assignments a ON a.id = s.assignment_id
        WHERE s.user_id = $2 AND a.course_id = $1
        ON CONFLICT (submission_id, user_id) DO UPDATE
        SET read_state = 'read', read_at = now(), source = 'clear_unread', updated_at = now()
        "#,
    )
    .bind(course_id)
    .bind(user_id)
    .execute(&state.db)
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

async fn submission_read_state(
    state: &AppState,
    auth: &AuthUser,
    course_id: i64,
    assignment_id: i64,
    user_id: i64,
    kind: ReadStateKind,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    let submission_id = find_submission(&state.db, assignment_id, user_id).await?;

    // Canvas: authorized_action(@submission, @current_user, :read)
    if auth.id != user_id && !check_teacher_or_admin(&state.db, auth.id, course_id, auth).await? {
        return Err(ApiError::Forbidden);
    }

    let unread =
        submission_unread_preference(&state.db, user_id, kind.preference_key(), submission_id)
            .await?;
    Ok(Json(serde_json::json!({ "read": !unread })))
}

async fn mark_submission_read_family(
    state: &AppState,
    auth: &AuthUser,
    course_id: i64,
    assignment_id: i64,
    user_id: i64,
    kind: ReadStateKind,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_assignment_in_course(&state.db, course_id, assignment_id).await?;
    let submission_id = find_submission(&state.db, assignment_id, user_id).await?;

    // Canvas: `return render_unauthorized_action unless @user == @current_user`
    if auth.id != user_id {
        return Err(ApiError::Forbidden);
    }

    clear_submission_unread_preference(&state.db, user_id, kind.preference_key(), submission_id)
        .await?;
    Ok(Json(serde_json::json!({ "read": true })))
}

async fn course_rubric_assessments_read_state(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    submission_read_state(
        &state,
        &auth,
        course_id,
        assignment_id,
        user_id,
        ReadStateKind::Rubric,
    )
    .await
}

async fn course_mark_rubric_assessments_read(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    mark_submission_read_family(
        &state,
        &auth,
        course_id,
        assignment_id,
        user_id,
        ReadStateKind::Rubric,
    )
    .await
}

async fn course_document_annotations_read_state(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    submission_read_state(
        &state,
        &auth,
        course_id,
        assignment_id,
        user_id,
        ReadStateKind::Annotations,
    )
    .await
}

async fn course_mark_document_annotations_read(
    State(state): State<AppState>,
    Path((course_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    mark_submission_read_family(
        &state,
        &auth,
        course_id,
        assignment_id,
        user_id,
        ReadStateKind::Annotations,
    )
    .await
}

async fn section_rubric_assessments_read_state(
    State(state): State<AppState>,
    Path((section_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    ensure_section_user(&state.db, section_id, user_id).await?;
    submission_read_state(
        &state,
        &auth,
        course_id,
        assignment_id,
        user_id,
        ReadStateKind::Rubric,
    )
    .await
}

async fn section_mark_rubric_assessments_read(
    State(state): State<AppState>,
    Path((section_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    ensure_section_user(&state.db, section_id, user_id).await?;
    mark_submission_read_family(
        &state,
        &auth,
        course_id,
        assignment_id,
        user_id,
        ReadStateKind::Rubric,
    )
    .await
}

async fn section_document_annotations_read_state(
    State(state): State<AppState>,
    Path((section_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    ensure_section_user(&state.db, section_id, user_id).await?;
    submission_read_state(
        &state,
        &auth,
        course_id,
        assignment_id,
        user_id,
        ReadStateKind::Annotations,
    )
    .await
}

async fn section_mark_document_annotations_read(
    State(state): State<AppState>,
    Path((section_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    ensure_section_user(&state.db, section_id, user_id).await?;
    mark_submission_read_family(
        &state,
        &auth,
        course_id,
        assignment_id,
        user_id,
        ReadStateKind::Annotations,
    )
    .await
}

async fn section_for_students(
    State(state): State<AppState>,
    Path(section_id): Path<i64>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;

    // Only the students of the section are visible in this context.
    let students: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT user_id FROM enrollments \
         WHERE course_section_id = $1 AND workflow_state <> 'deleted'",
    )
    .bind(section_id)
    .fetch_all(&state.db)
    .await?;

    let body =
        student_submissions_body(&state, course_id, raw_query.as_deref(), &headers, &auth).await?;

    // Canvas' context for this route is the SECTION
    // (`app/controllers/submissions_api_controller.rb:384` reads `@section ||
    // @context`), so only the section's students answer — in BOTH shapes.
    // The grouped shape used to answer with an EMPTY ARRAY here, because the
    // filter could not see a group's user id; it is now filtered the way
    // Canvas filters it.
    let body = match body {
        StudentSubmissionsBody::Flat(list) => StudentSubmissionsBody::Flat(
            list.into_iter()
                .filter(|item| students.contains(&item.user_id))
                .collect(),
        ),
        StudentSubmissionsBody::Grouped(list) => StudentSubmissionsBody::Grouped(
            list.into_iter()
                .filter(|item| students.contains(&item.user_id))
                .collect(),
        ),
    };

    Ok(body.into_response())
}

async fn section_create_submission_file(
    State(state): State<AppState>,
    Path((section_id, assignment_id, user_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<SubmissionFileRequest>,
) -> Result<(StatusCode, Json<SubmissionAttachment>), ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    ensure_section_user(&state.db, section_id, user_id).await?;
    create_submission_file(
        State(state),
        Path((course_id, assignment_id, user_id.to_string())),
        auth,
        ApiJson(payload),
    )
    .await
}

async fn section_submission_summary(
    State(state): State<AppState>,
    Path((section_id, assignment_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    let course_id = load_section_course(&state.db, section_id).await?;
    submission_summary(State(state), Path((course_id, assignment_id)), auth).await
}

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(module_assignment_overrides::module_assignment_overrides_routes())
        // Course-level assignment routes
        .route(
            "/courses/{courseId}/assignments",
            get(list_course_assignments).post(create_assignment),
        )
        // Assignment-level routes
        .route("/assignments/{id}", get(get_assignment))
        .route("/assignments/{id}", put(update_assignment))
        .route("/assignments/{id}", delete(delete_assignment))
        .route("/assignments/{id}/submissions", post(create_submission))
        .route("/assignments/{id}/submissions", get(list_submissions))
        // Canvas submissions API (SubmissionsApiController)
        .route(
            "/courses/{courseId}/students/submissions",
            get(list_student_submissions),
        )
        .route(
            "/courses/{courseId}/submissions/bulk_mark_read",
            put(bulk_mark_read),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/submissions/{userId}",
            get(get_student_submission).put(course_grade_submission),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/files",
            post(create_submission_file),
        )
        // Canvas submissions API extras (Phase 5)
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/submission_summary",
            get(submission_summary),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/read",
            put(mark_submission_read).delete(mark_submission_unread),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/submissions/update_grades",
            post(bulk_update_grades),
        )
        // Submission read states + anonymous submissions (Phase 4)
        .route(
            "/courses/{courseId}/submissions/{id}/clear_unread",
            put(clear_unread),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/gradeable_students",
            get(gradeable_students),
        )
        // Canvas routes.rb:1494 — the course-level multiple-gradeable-students
        // listing lives at /assignments/gradeable_students (no assignment id).
        .route(
            "/courses/{courseId}/assignments/gradeable_students",
            get(multiple_gradeable_students),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/anonymous_submissions/{anonymousId}",
            get(show_anonymous_submission).put(update_anonymous_submission),
        )
        // Anonymous submissions: section twins (spec p5 slice E, #30)
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/anonymous_submissions/{anonymousId}",
            get(section_show_anonymous_submission).put(section_update_anonymous_submission),
        )
        // Moderated / provisional grading (Canvas ModerationSetController,
        // ProvisionalGradesController, AnonymousProvisionalGradesController,
        // spec p5 slice F, #31)
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/moderated_students",
            get(moderation_set_index).post(moderation_set_create),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/provisional_grades/status",
            get(provisional_grades_status),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/provisional_grades/bulk_select",
            put(provisional_grades_bulk_select),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/provisional_grades/publish",
            post(provisional_grades_publish),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/provisional_grades/{provisionalGradeId}/select",
            put(provisional_grades_select),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/anonymous_provisional_grades/status",
            get(anonymous_provisional_grades_status),
        )
        // Canvas peer reviews API (PeerReviewsApiController)
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/peer_reviews",
            get(list_peer_reviews),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/submissions/{submissionId}/peer_reviews",
            get(list_peer_reviews)
                .post(create_peer_review)
                .delete(destroy_peer_review),
        )
        // Canvas peer_reviews_api section twins (`get_course_from_section`).
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/peer_reviews",
            get(list_section_peer_reviews),
        )
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/submissions/{submissionId}/peer_reviews",
            get(list_section_peer_reviews),
        )
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/submissions/{submissionId}/peer_reviews",
            post(create_section_peer_review),
        )
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/submissions/{submissionId}/peer_reviews",
            delete(destroy_section_peer_review),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/allocate",
            post(allocate_peer_review),
        )
        // Canvas v1 nested aliases (same handlers, course-scoped paths)
        .route(
            "/courses/{courseId}/assignments/{id}",
            get(course_get_assignment)
                .put(course_update_assignment)
                .delete(course_delete_assignment),
        )
        .route(
            "/courses/{courseId}/assignments/{id}/submissions",
            get(course_list_submissions).post(course_create_submission),
        )
        // Canvas serves `submissions/self` through the same route as
        // `submissions/:user_id` (`lib/api.rb` maps the literal `self` to
        // the caller), so the `{user_id}` route below answers both. The
        // separate `self` route answered with the old handler, which
        // answered 403 where Canvas answers 404 and 404 where Canvas
        // synthesizes the unsubmitted record.

        // Assignment overrides — Canvas nested paths
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/overrides",
            get(list_assignment_overrides).post(create_assignment_override),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/overrides/{id}",
            get(course_get_assignment_override)
                .put(course_update_assignment_override)
                .delete(course_delete_assignment_override),
        )
        // Assignment overrides — flat routes
        .route(
            "/assignment_overrides/{id}",
            get(get_assignment_override)
                .put(update_assignment_override)
                .delete(delete_assignment_override),
        )
        // Assignment overrides — batch routes (Canvas
        // AssignmentOverridesController#batch_*, issue #55)
        .route(
            "/courses/{courseId}/assignments/overrides",
            get(batch_retrieve_assignment_overrides)
                .post(batch_create_assignment_overrides)
                .put(batch_update_assignment_overrides),
        )
        // Assignment overrides — group/section aliases (#55)
        .route(
            "/groups/{groupId}/assignments/{assignmentId}/override",
            get(group_assignment_override_alias),
        )
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/override",
            get(section_assignment_override_alias),
        )
        // Assignments API tail (Canvas AssignmentsApiController, issue #55)
        .route(
            "/users/{userId}/courses/{courseId}/assignments",
            get(user_index_assignments),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/users/{userId}/group_members",
            get(student_group_members),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/duplicate",
            post(duplicate_assignment),
        )
        .route(
            "/courses/{courseId}/assignments/bulk_update",
            put(bulk_update_assignments),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/retry_alignment_clone",
            post(retry_alignment_clone),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/accessibility/scan",
            post(assignment_accessibility_scan_sync),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/accessibility/queue_scan",
            post(assignment_accessibility_queue_scan),
        )
        // Assignment extensions (Canvas AssignmentExtensionsController).
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/extensions",
            post(create_assignment_extension),
        )
        // Canvas submissions_api — the section twins and the course level bulk
        // grade update (the parity report counted them as missing).
        .route(
            "/courses/{courseId}/submissions/update_grades",
            post(course_bulk_update_grades),
        )
        .route(
            "/sections/{sectionId}/submissions/update_grades",
            post(section_bulk_update_grades),
        )
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/submissions/update_grades",
            post(section_bulk_update_assignment_grades),
        )
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/submissions/{userId}/read",
            put(section_mark_submission_read).delete(section_mark_submission_unread),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/read/{item}",
            put(course_mark_submission_item_read),
        )
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/submissions/{userId}/read/{item}",
            put(section_mark_submission_item_read),
        )
        .route(
            "/sections/{sectionId}/submissions/bulk_mark_read",
            put(section_bulk_mark_read),
        )
        .route(
            "/sections/{sectionId}/submissions/{userId}/clear_unread",
            put(section_submissions_clear_unread),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/rubric_assessments/read",
            get(course_rubric_assessments_read_state).put(course_mark_rubric_assessments_read),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/rubric_comments/read",
            get(course_rubric_assessments_read_state).put(course_mark_rubric_assessments_read),
        )
        .route(
            "/courses/{courseId}/assignments/{assignmentId}/submissions/{userId}/document_annotations/read",
            get(course_document_annotations_read_state)
                .put(course_mark_document_annotations_read),
        )
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/submissions/{userId}/rubric_assessments/read",
            get(section_rubric_assessments_read_state)
                .put(section_mark_rubric_assessments_read),
        )
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/submissions/{userId}/rubric_comments/read",
            get(section_rubric_assessments_read_state)
                .put(section_mark_rubric_assessments_read),
        )
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/submissions/{userId}/document_annotations/read",
            get(section_document_annotations_read_state)
                .put(section_mark_document_annotations_read),
        )
        .route(
            "/sections/{sectionId}/students/submissions",
            get(section_for_students),
        )
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/submissions/{userId}/files",
            post(section_create_submission_file),
        )
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/submission_summary",
            get(section_submission_summary),
        )
        // Section submissions twins — Canvas sections_api_controller#submissions/#submission
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/submissions",
            get(section_list_submissions).post(section_create_submission),
        )
        .route(
            "/sections/{sectionId}/assignments/{assignmentId}/submissions/{userId}",
            get(section_get_submission).put(section_update_submission),
        )
    // Read state routes — /courses/{courseId}/submissions/{id}/read/{item}
    // Course read state routes (for rubric/assignment/quiz)
    // Section read state routes
}

// ---------------------------------------------------------------------------
// UI shell loaders (star-ui, issue #71)
//
// Pub loaders extracted so the server-rendered shell renders exactly what the
// REST API serves without duplicating SQL in the UI crate. Each loader is
// data-only: authorization stays with the caller (the shell gates every
// course-scoped page through star_courses::load_course_for_viewer /
// check_teacher_or_admin first).
// ---------------------------------------------------------------------------

/// One assignment row for the shell's assignments index / gradebook, carrying
/// its group placement and the viewer's submission state.
///
/// `submission_types` has no column in star-db (see star-graphql
/// CreateAssignmentInput), so the shell renders submission-type from the
/// viewer's submission row only (`submissions.submission_type`).
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct UiAssignment {
    pub id: i64,
    pub course_id: i64,
    pub title: String,
    pub description: Option<String>,
    pub points_possible: f64,
    pub due_at: Option<DateTime<Utc>>,
    pub workflow_state: String,
    /// `assignment_groups.id` — NULL when the assignment has no group.
    pub assignment_group_id: Option<i64>,
    /// `assignment_groups.name` — NULL when the assignment has no group.
    pub assignment_group_name: Option<String>,
    /// `assignment_groups.position` — 0 for groupless assignments so they
    /// sort first inside the synthetic "Ungrouped" bucket.
    pub assignment_group_position: Option<i32>,
    /// The viewer's submission workflow_state ("submitted"/"graded"), or NULL
    /// when no submissions row exists for (assignment, viewer).
    pub submission_state: Option<String>,
    /// The viewer's submission_type, when a submission exists.
    pub submission_type: Option<String>,
    /// The viewer's score, when graded.
    pub submission_score: Option<f64>,
}

/// Load every non-deleted assignment of a course with its group placement and
/// the given viewer's submission state — ONE grouped query (assignments LEFT
/// JOIN assignment_groups LEFT JOIN the viewer's submissions) so the index and
/// gradebook pages never run N+1 per-assignment lookups.
///
/// Ordering matches the API list (`created_at`), tie-broken by id; the shell
/// groups rows client-of-the-handler side by `assignment_group_position`.
pub async fn load_course_assignments_with_groups(
    db: &PgPool,
    course_id: i64,
    viewer_id: i64,
) -> Result<Vec<UiAssignment>, ApiError> {
    let rows: Vec<UiAssignment> = sqlx::query_as(
        r#"
        SELECT a.id, a.course_id, a.title, a.description, a.points_possible::float8,
               a.due_at, a.workflow_state,
               a.assignment_group_id, g.name AS assignment_group_name,
               g.position AS assignment_group_position,
               s.workflow_state AS submission_state,
               s.submission_type AS submission_type,
               s.score::float8 AS submission_score
        FROM assignments a
        LEFT JOIN assignment_groups g ON g.id = a.assignment_group_id
        LEFT JOIN submissions s ON s.assignment_id = a.id AND s.user_id = $2
        WHERE a.course_id = $1 AND a.workflow_state <> 'deleted'
        ORDER BY a.created_at ASC, a.id ASC
        "#,
    )
    .bind(course_id)
    .bind(viewer_id)
    .fetch_all(db)
    .await?;
    Ok(rows)
}

/// One student row of the gradebook grid: the enrollment and one cell per
/// assignment (score or `-`), plus the course total.
#[derive(Debug, Clone, Serialize)]
pub struct UiGradebookRow {
    pub user_id: i64,
    pub user_name: String,
    /// One cell per assignment, in the same order as the assignments list
    /// passed to [`load_gradebook_rows`].
    pub cells: Vec<UiGradebookCell>,
    /// sum(graded scores) / sum(points possible of graded) * 100, or None
    /// when nothing is graded yet (same shape as compute_grade_percent).
    pub current_grade: Option<f64>,
}

/// One gradebook cell: the submission state pill data + score.
#[derive(Debug, Clone, Serialize)]
pub struct UiGradebookCell {
    pub assignment_id: i64,
    /// "submitted" | "graded" | None (no submissions row).
    pub submission_state: Option<String>,
    pub score: Option<f64>,
    pub points_possible: f64,
}

/// One enrolled student of the course (any role; Canvas gradebook lists
/// students, but the grid stays useful for tiny courses with mixed roles).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct UiGradebookStudent {
    pub user_id: i64,
    pub user_name: String,
}

/// Load the gradebook grid rows: enrollments of the course joined with every
/// submission those users have for the course's assignments — two queries
/// total (enrollments + submissions), never one per cell.
///
/// Assignments come from the caller (already filtered/ordered by
/// [`load_course_assignments_with_groups`]); the cells are aligned to that
/// order so `rows[i].cells[j]` is student i's submission for assignment j.
pub async fn load_gradebook_rows(
    db: &PgPool,
    course_id: i64,
    assignments: &[UiAssignment],
) -> Result<Vec<UiGradebookRow>, ApiError> {
    let students: Vec<UiGradebookStudent> = sqlx::query_as(
        r#"
        SELECT u.id AS user_id, u.name AS user_name
        FROM enrollments e
        JOIN users u ON u.id = e.user_id
        WHERE e.course_id = $1 AND e.workflow_state <> 'deleted'
        ORDER BY u.name ASC, u.id ASC
        "#,
    )
    .bind(course_id)
    .fetch_all(db)
    .await?;

    // (assignment_id, user_id) -> (state, score) for the whole course.
    let sub_rows: Vec<(i64, i64, Option<String>, Option<f64>)> = sqlx::query_as(
        r#"
        SELECT s.assignment_id, s.user_id, s.workflow_state, s.score::float8
        FROM submissions s
        JOIN assignments a ON a.id = s.assignment_id
        WHERE a.course_id = $1 AND a.workflow_state <> 'deleted'
        "#,
    )
    .bind(course_id)
    .fetch_all(db)
    .await?;

    use std::collections::HashMap;
    let mut by_key: HashMap<(i64, i64), (Option<String>, Option<f64>)> =
        HashMap::with_capacity(sub_rows.len());
    for (assignment_id, user_id, state, score) in sub_rows {
        by_key.insert((assignment_id, user_id), (state, score));
    }

    let mut rows = Vec::with_capacity(students.len());
    for student in students {
        let mut cells = Vec::with_capacity(assignments.len());
        let mut sum_score = 0.0;
        let mut sum_possible = 0.0;
        for assignment in assignments {
            let (state, score) = by_key
                .get(&(assignment.id, student.user_id))
                .cloned()
                .unwrap_or((None, None));
            if let Some(score) = score {
                sum_score += score;
                sum_possible += assignment.points_possible;
            }
            cells.push(UiGradebookCell {
                assignment_id: assignment.id,
                submission_state: state,
                score,
                points_possible: assignment.points_possible,
            });
        }
        let current_grade = if sum_possible > 0.0 {
            Some((sum_score / sum_possible) * 100.0)
        } else {
            None
        };
        rows.push(UiGradebookRow {
            user_id: student.user_id,
            user_name: student.user_name,
            cells,
            current_grade,
        });
    }
    Ok(rows)
}

/// The shell's create-assignment form fields (issue #71) — the argument
/// group of [`create_assignment_record`]. Borrowed views of the form: the
/// loader only reads them, the caller keeps owning the parsed form.
#[derive(Debug, Clone, Copy)]
pub struct NewAssignmentRecord<'a> {
    pub course_id: i64,
    pub title: &'a str,
    pub description: Option<&'a str>,
    pub points_possible: Option<f64>,
    pub due_at: Option<DateTime<Utc>>,
    pub assignment_group_id: Option<i64>,
    pub workflow_state: &'a str,
}

/// Create an assignment from the shell's form fields.
///
/// Same INSERT shape as the REST `create_assignment` handler (title
/// validation, points COALESCE 0), plus the form's assignment_group_id /
/// workflow_state selections. Returns the created row's id.
pub async fn create_assignment_record(
    db: &PgPool,
    record: &NewAssignmentRecord<'_>,
) -> Result<i64, ApiError> {
    if record.title.trim().is_empty() {
        return Err(ApiError::Validation("title is required".into()));
    }
    if let Some(pp) = record.points_possible {
        if pp < 0.0 {
            return Err(ApiError::Validation("points_possible must be >= 0".into()));
        }
    }

    let (id,): (i64,) = sqlx::query_as(
        r#"
        INSERT INTO assignments
            (course_id, title, description, points_possible, due_at,
             assignment_group_id, workflow_state)
        VALUES ($1, $2, $3, COALESCE($4, 0), $5, $6, $7)
        RETURNING id
        "#,
    )
    .bind(record.course_id)
    .bind(record.title.trim())
    .bind(record.description)
    .bind(record.points_possible)
    .bind(record.due_at)
    .bind(record.assignment_group_id)
    .bind(record.workflow_state)
    .fetch_one(db)
    .await?;
    Ok(id)
}

/// The shell's edit-assignment form fields (issue #71) — the argument group
/// of [`update_assignment_record`]. `None` means "not in the form", and the
/// loader keeps the stored value for it (partial-merge semantics).
#[derive(Debug, Clone, Copy)]
pub struct AssignmentRecordUpdate<'a> {
    pub title: Option<&'a str>,
    pub description: Option<&'a str>,
    pub points_possible: Option<f64>,
    pub due_at: Option<DateTime<Utc>>,
    pub assignment_group_id: Option<i64>,
    pub workflow_state: Option<&'a str>,
}

/// The stored column set of [`update_assignment_record`]'s SELECT (the
/// tuple it used to destructure inline).
#[derive(Debug, sqlx::FromRow)]
struct ExistingAssignmentRecord {
    title: String,
    description: Option<String>,
    points_possible: f64,
    due_at: Option<DateTime<Utc>>,
    assignment_group_id: Option<i64>,
    workflow_state: String,
}

/// Update an assignment from the shell's edit form (same partial-merge
/// semantics as the REST PUT: omitted fields keep their values).
pub async fn update_assignment_record(
    db: &PgPool,
    assignment_id: i64,
    update: &AssignmentRecordUpdate<'_>,
) -> Result<(), ApiError> {
    let existing: ExistingAssignmentRecord = sqlx::query_as(
        r#"
        SELECT title, description, points_possible::float8, due_at,
               assignment_group_id, workflow_state
        FROM assignments WHERE id = $1
        "#,
    )
    .bind(assignment_id)
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::NotFound)?;

    let title = update.title.map(str::trim).filter(|t| !t.is_empty());
    let title = title.map(String::from).unwrap_or(existing.title);
    let description = update
        .description
        .map(String::from)
        .or(existing.description);
    let points_possible = update.points_possible.unwrap_or(existing.points_possible);
    let due_at = update.due_at.or(existing.due_at);
    let assignment_group_id = update.assignment_group_id.or(existing.assignment_group_id);
    let workflow_state = update
        .workflow_state
        .map(String::from)
        .unwrap_or(existing.workflow_state);

    sqlx::query(
        r#"
        UPDATE assignments
        SET title = $2, description = $3, points_possible = $4, due_at = $5,
            assignment_group_id = $6, workflow_state = $7, updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(assignment_id)
    .bind(&title)
    .bind(&description)
    .bind(points_possible)
    .bind(due_at)
    .bind(assignment_group_id)
    .bind(&workflow_state)
    .execute(db)
    .await?;
    Ok(())
}

/// Upsert the viewer's own text-entry submission — the same
/// ON CONFLICT (assignment_id, user_id) shape as the REST `create_submission`
/// handler, so a re-submit updates the existing row instead of colliding.
pub async fn upsert_own_text_submission(
    db: &PgPool,
    assignment_id: i64,
    user_id: i64,
    body: &str,
) -> Result<i64, ApiError> {
    let (id,): (i64,) = sqlx::query_as(
        r#"
        INSERT INTO submissions (assignment_id, user_id, body, submission_type, anonymous_id)
        VALUES ($1, $2, $3, 'online_text_entry', gen_random_uuid()::text)
        ON CONFLICT (assignment_id, user_id) DO UPDATE
        SET body = $3, submission_type = 'online_text_entry', submitted_at = now(),
            updated_at = now(),
            anonymous_id = COALESCE(submissions.anonymous_id, gen_random_uuid()::text)
        RETURNING id
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .bind(body)
    .fetch_one(db)
    .await?;
    Ok(id)
}

/// One row of the teacher's read-only submissions table on assignment show.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct UiAssignmentSubmission {
    pub id: i64,
    pub user_id: i64,
    pub user_name: String,
    pub body: Option<String>,
    pub score: Option<f64>,
    pub submission_type: Option<String>,
    pub workflow_state: String,
    pub submitted_at: DateTime<Utc>,
    pub graded_at: Option<DateTime<Utc>>,
}

/// Load all submissions of one assignment with the submitting user's name —
/// the teacher-facing read-only table on the assignment show page. The
/// interactive grading UI is issue #108.
pub async fn load_assignment_submissions(
    db: &PgPool,
    assignment_id: i64,
) -> Result<Vec<UiAssignmentSubmission>, ApiError> {
    let rows: Vec<UiAssignmentSubmission> = sqlx::query_as(
        r#"
        SELECT s.id, s.user_id, u.name AS user_name, s.body, s.score::float8,
               s.submission_type, s.workflow_state, s.submitted_at, s.graded_at
        FROM submissions s
        JOIN users u ON u.id = s.user_id
        WHERE s.assignment_id = $1
        ORDER BY u.name ASC, s.user_id ASC
        "#,
    )
    .bind(assignment_id)
    .fetch_all(db)
    .await?;
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_grade_percent_empty() {
        let scores: Vec<f64> = vec![];
        let points: Vec<f64> = vec![];
        assert!(compute_grade_percent(&scores, &points).is_none());
    }

    #[test]
    fn test_compute_grade_percent_no_graded() {
        // Ungraded assignments have sentinel -1
        let scores = vec![-1.0, -1.0];
        let points = vec![10.0, 20.0];
        assert!(compute_grade_percent(&scores, &points).is_none());
    }

    #[test]
    fn test_compute_grade_percent_partial_graded() {
        let scores = vec![8.0, -1.0, 18.0]; // 8/10 and 18/20 graded
        let points = vec![10.0, 15.0, 20.0];
        let result = compute_grade_percent(&scores, &points);
        assert!(result.is_some());
        let pct = result.unwrap();
        // (8+18)/(10+20) * 100 = 26/30 * 100 ≈ 86.67
        assert!((pct - 86.666666).abs() < 0.01);
    }

    #[test]
    fn test_compute_grade_percent_all_graded() {
        let scores = vec![9.0, 18.0, 45.0];
        let points = vec![10.0, 20.0, 50.0];
        let result = compute_grade_percent(&scores, &points);
        assert!(result.is_some());
        let pct = result.unwrap();
        // (9+18+45)/(10+20+50) * 100 = 72/80 * 100 = 90.0
        assert!((pct - 90.0).abs() < 0.001);
    }

    #[test]
    fn test_compute_grade_percent_perfect_score() {
        let scores = vec![10.0, 20.0];
        let points = vec![10.0, 20.0];
        let result = compute_grade_percent(&scores, &points);
        assert!(result.is_some());
        assert!((result.unwrap() - 100.0).abs() < 0.001);
    }

    #[test]
    fn test_grade_arrays_from_submissions() {
        let assignments = vec![
            Assignment {
                id: 1,
                course_id: 1,
                title: "A1".into(),
                description: None,
                points_possible: 10.0,
                due_at: None,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            },
            Assignment {
                id: 2,
                course_id: 1,
                title: "A2".into(),
                description: None,
                points_possible: 20.0,
                due_at: None,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            },
        ];

        let submissions = vec![
            Submission {
                id: 1,
                assignment_id: 1,
                user_id: 1,
                body: Some("answer".into()),
                score: Some(8.0),
                submitted_at: Utc::now(),
                created_at: Utc::now(),
                updated_at: Utc::now(),
            },
            // No submission for assignment 2
        ];

        let (scores, points) = grade_arrays_from_submissions(&assignments, &submissions);
        assert_eq!(points, vec![10.0, 20.0]);
        assert_eq!(scores, vec![8.0, -1.0]); // -1 sentinel for ungraded
    }

    #[test]
    fn test_grade_arrays_no_submissions() {
        let assignments = vec![Assignment {
            id: 1,
            course_id: 1,
            title: "A1".into(),
            description: None,
            points_possible: 10.0,
            due_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }];

        let submissions: Vec<Submission> = vec![];
        let (scores, points) = grade_arrays_from_submissions(&assignments, &submissions);
        assert_eq!(points, vec![10.0]);
        assert_eq!(scores, vec![-1.0]);
    }

    #[test]
    fn test_resolve_override_target_prefers_students() {
        // Canvas priority: student_ids > group_id > course_section_id, and
        // duplicate student ids are collapsed.
        let target = resolve_override_target(Some(vec![7, 3, 7]), Some(11), Some(22)).unwrap();
        assert_eq!(target, OverrideTarget::Adhoc(vec![3, 7]));
    }

    #[test]
    fn test_resolve_override_target_requires_target() {
        assert!(resolve_override_target(None, None, None).is_err());
        assert!(resolve_override_target(Some(vec![]), None, None).is_err());

        assert_eq!(
            resolve_override_target(None, None, Some(5)).unwrap(),
            OverrideTarget::Section(5)
        );
        assert_eq!(
            resolve_override_target(None, Some(9), Some(5)).unwrap(),
            OverrideTarget::Group(9)
        );
    }
}

#[cfg(test)]
mod db_tests {
    //! DB integration tests — skipped if DATABASE_URL is not set.
    //!
    //! Run with: DATABASE_URL=postgres://... cargo test -p star-assignments db_tests

    use super::*;
    use sqlx::PgPool;
    use std::env;

    fn get_db_url() -> Option<String> {
        env::var("DATABASE_URL").ok()
    }

    #[tokio::test]
    async fn test_create_and_list_assignment() {
        let db_url = match get_db_url() {
            Some(url) => url,
            None => {
                println!("SKIP: DATABASE_URL not set");
                return;
            }
        };
        let pool = PgPool::connect(&db_url).await.unwrap();

        // Run pending migrations so the tables exist.
        star_db::run_migrations(&pool).await.unwrap();

        // Create a user and course so we can create a real assignment.
        let teacher_id: i64 = sqlx::query_scalar(
            r#"
            INSERT INTO users (name, email, password_hash, role)
            VALUES ('Teacher', 'teacher@db-test.local', 'x', 'teacher')
            ON CONFLICT (email) DO UPDATE SET name = EXCLUDED.name
            RETURNING id
            "#,
        )
        .fetch_one(&pool)
        .await
        .unwrap();

        let course_id: i64 = sqlx::query_scalar(
            r#"
            INSERT INTO courses (name, course_code)
            VALUES ('DB Test Course', 'DB101')
            ON CONFLICT DO NOTHING
            RETURNING id
            "#,
        )
        .fetch_optional(&pool)
        .await
        .unwrap()
        .unwrap();

        // Enroll the teacher
        sqlx::query(
            r#"
            INSERT INTO enrollments (user_id, course_id, role)
            VALUES ($1, $2, 'teacher')
            ON CONFLICT DO NOTHING
            "#,
        )
        .bind(teacher_id)
        .bind(course_id)
        .execute(&pool)
        .await
        .unwrap();

        // Create an assignment (simulate what the handler does).
        let assignment: Assignment = sqlx::query_as(
            r#"
            INSERT INTO assignments (course_id, title, description, points_possible)
            VALUES ($1, 'DB Test Assignment', 'Test description', 25.0)
            RETURNING id, course_id, title, description, points_possible::float8, due_at, created_at, updated_at
            "#,
        )
        .bind(course_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!(assignment.title, "DB Test Assignment");
        assert_eq!(assignment.points_possible, 25.0);

        // List assignments for the course.
        let list: Vec<Assignment> = sqlx::query_as(
            r#"
            SELECT id, course_id, title, description, points_possible::float8, due_at, created_at, updated_at
            FROM assignments WHERE course_id = $1
            "#,
        )
        .bind(course_id)
        .fetch_all(&pool)
        .await
        .unwrap();

        assert!(list.iter().any(|a| a.id == assignment.id));

        // Clean up.
        let _ = sqlx::query("DELETE FROM assignments WHERE id = $1")
            .bind(assignment.id)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM enrollments WHERE user_id = $1 AND course_id = $2")
            .bind(teacher_id)
            .bind(course_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM courses WHERE id = $1")
            .bind(course_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM users WHERE id = $1")
            .bind(teacher_id)
            .execute(&pool)
            .await;
    }

    #[tokio::test]
    async fn test_upsert_submission() {
        let db_url = match get_db_url() {
            Some(url) => url,
            None => {
                println!("SKIP: DATABASE_URL not set");
                return;
            }
        };
        let pool = PgPool::connect(&db_url).await.unwrap();
        star_db::run_migrations(&pool).await.unwrap();

        // Create fixture: user, course, assignment, enrollment.
        let user_id: i64 = sqlx::query_scalar(
            r#"
            INSERT INTO users (name, email, password_hash, role)
            VALUES ('Student', 'student@db-test.local', 'x', 'student')
            ON CONFLICT (email) DO UPDATE SET name = EXCLUDED.name
            RETURNING id
            "#,
        )
        .fetch_one(&pool)
        .await
        .unwrap();

        let course_id: i64 = sqlx::query_scalar(
            r#"
            INSERT INTO courses (name, course_code) VALUES ('Course', 'C1')
            ON CONFLICT DO NOTHING RETURNING id
            "#,
        )
        .fetch_optional(&pool)
        .await
        .unwrap()
        .unwrap();

        sqlx::query(
            r#"INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student') ON CONFLICT DO NOTHING"#,
        )
        .bind(user_id)
        .bind(course_id)
        .execute(&pool)
        .await
        .unwrap();

        let assignment_id: i64 = sqlx::query_scalar(
            r#"
            INSERT INTO assignments (course_id, title, points_possible) VALUES ($1, 'A1', 10.0)
            RETURNING id
            "#,
        )
        .bind(course_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        // First submission.
        let sub1: (i64,) = sqlx::query_as(
            r#"
            INSERT INTO submissions (assignment_id, user_id, body)
            VALUES ($1, $2, 'My first answer')
            ON CONFLICT (assignment_id, user_id) DO UPDATE SET body = EXCLUDED.body, submitted_at = now()
            RETURNING id
            "#,
        )
        .bind(assignment_id)
        .bind(user_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        // Second submission (upsert — same user, same assignment).
        let sub2: (i64,) = sqlx::query_as(
            r#"
            INSERT INTO submissions (assignment_id, user_id, body)
            VALUES ($1, $2, 'My updated answer')
            ON CONFLICT (assignment_id, user_id) DO UPDATE SET body = EXCLUDED.body, submitted_at = now()
            RETURNING id
            "#,
        )
        .bind(assignment_id)
        .bind(user_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        // IDs should be the same (upsert, not insert).
        assert_eq!(sub1.0, sub2.0);

        // Clean up.
        let _ = sqlx::query("DELETE FROM submissions WHERE id = $1")
            .bind(sub1.0)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM assignments WHERE id = $1")
            .bind(assignment_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM enrollments WHERE user_id = $1 AND course_id = $2")
            .bind(user_id)
            .bind(course_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM courses WHERE id = $1")
            .bind(course_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM users WHERE id = $1")
            .bind(user_id)
            .execute(&pool)
            .await;
    }
}
