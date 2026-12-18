//! star-users — user CRUD + profile handlers.
//!
//! Exposes `pub fn router() -> axum::Router<AppState>`.

use argon2::password_hash::{rand_core::OsRng, SaltString};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{delete, get, post, put},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

mod custom_data;
mod observer_alerts_api;
mod user_gaps;
use star_auth::{hash_password, AuthUser};
use star_common::{ApiError, ApiJson, AppState};
use std::collections::BTreeMap;

pub mod users_api;

// --------------------------------------------------------------------------
// Domain types
// --------------------------------------------------------------------------

/// User record matching Canvas API v1 shape.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct UserResponse {
    pub id: i64,
    pub name: String,
    pub sortable_name: String,
    pub email: String,
    pub role: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// Request to update a user.
#[derive(Debug, Deserialize, Default)]
pub struct UpdateUserRequest {
    pub name: Option<String>,
    pub email: Option<String>,
    pub password: Option<String>,
}

/// The `users` row as the Canvas user JSON needs it.
///
/// The columns are the ones migration 0264 added on top of the port's own
/// `users` columns: the name parts Canvas derives from the sortable name
/// (`app/models/user.rb:1014`, `:1018`), the locale columns
/// (`app/models/user.rb:3900`, `lib/api/v1/user.rb:135`), the time zone
/// (`lib/api/v1/user.rb:176`) and the permissions map
/// (`lib/api/v1/user.rb:159`).
#[derive(Debug, Clone, sqlx::FromRow)]
struct CanvasUserRow {
    id: i64,
    name: String,
    email: String,
    role: String,
    created_at: DateTime<Utc>,
    sortable_name: String,
    short_name: String,
    first_name: Option<String>,
    last_name: Option<String>,
    locale: Option<String>,
    effective_locale: Option<String>,
    time_zone: Option<String>,
    permissions: Option<serde_json::Value>,
}

/// Canvas `users#api_show` payload.
///
/// Canvas renders the user with `user_json` (`lib/api/v1/user.rb:53`) and the
/// include list of `api_show_includes`
/// (`app/controllers/users_controller.rb:3227`): first_name, last_name,
/// locale, avatar_url, permissions, email and effective_locale. The port keeps
/// the `email`/`role` keys it always answered with.
#[derive(Debug, Clone, Serialize)]
pub struct CanvasUserShow {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub role: String,
    pub created_at: DateTime<Utc>,
    pub sortable_name: String,
    pub short_name: String,
    pub first_name: String,
    pub last_name: String,
    pub locale: Option<String>,
    pub effective_locale: String,
    pub permissions: serde_json::Value,
}

/// Canvas `users#update` payload.
///
/// The update action renders the user with the include list
/// `locale avatar_url email time_zone`
/// (`app/controllers/users_controller.rb:2340`), so it carries the time zone
/// and not the name parts or the permissions map.
#[derive(Debug, Clone, Serialize)]
pub struct CanvasUserUpdate {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub role: String,
    pub created_at: DateTime<Utc>,
    pub sortable_name: String,
    pub short_name: String,
    pub locale: Option<String>,
    pub time_zone: Option<String>,
}

/// The permissions map Canvas computes for a user (`lib/api/v1/user.rb:159`).
///
/// The port has no avatar service, so `can_update_avatar` is false, and a user
/// may always change their own name.
fn default_user_permissions() -> serde_json::Value {
    serde_json::json!({
        "can_update_name": true,
        "can_update_avatar": false,
        "limit_parent_app_web_access": false,
    })
}

/// Canvas `User.name_parts` (`app/models/user.rb:1027`) for the two shapes the
/// port stores: "Surname, Given" splits on the comma, "Given Surname" puts
/// the last word in the surname.
fn user_name_parts(sortable_name: &str) -> (String, String) {
    let name = sortable_name.trim();
    match name.split_once(',') {
        Some((surname, given)) => (given.trim().to_string(), surname.trim().to_string()),
        None => {
            let mut parts: Vec<&str> = name.split_whitespace().collect();
            if parts.len() > 1 {
                let surname = parts.pop().unwrap_or_default().to_string();
                (parts.join(" "), surname)
            } else {
                (name.to_string(), String::new())
            }
        }
    }
}

/// Pagination query parameters.
#[derive(Debug, Deserialize)]
pub struct Pagination {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

/// Paginated list response.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PaginatedUsers {
    pub data: Vec<UserResponse>,
    pub page: i64,
    pub per_page: i64,
    pub total: i64,
}

/// Profile record matching the Canvas API v1 `Profile` model.
///
/// Identity fields come from `users`; the editable fields live in
/// `user_profiles`. `short_name` falls back to `name` and `primary_email`
/// falls back to `users.email`, mirroring Canvas.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct ProfileResponse {
    pub id: i64,
    pub name: String,
    pub short_name: String,
    pub sortable_name: String,
    pub title: Option<String>,
    pub bio: Option<String>,
    pub primary_email: String,
    pub avatar_url: Option<String>,
    pub time_zone: String,
    pub locale: String,
}

/// Request to update the caller's profile. Every field is optional; omitted
/// fields keep their current value, matching Canvas' partial update behavior.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateProfileRequest {
    pub title: Option<String>,
    pub bio: Option<String>,
    pub primary_email: Option<String>,
    pub avatar_url: Option<String>,
    pub time_zone: Option<String>,
    pub locale: Option<String>,
}

/// Canvas `BOOLEAN_PREFS` from UsersController#settings. Unset preferences
/// read as false (`!!user.preferences[pref]`), which is why a user without a
/// row gets the `Default` all-false value.
#[derive(Debug, Clone, Default, serde::Serialize, sqlx::FromRow)]
pub struct UserSettings {
    pub manual_mark_as_read: bool,
    pub collapse_global_nav: bool,
    pub collapse_course_nav: bool,
    pub hide_dashcard_color_overlays: bool,
    pub release_notes_badge_disabled: bool,
    pub comment_library_suggestions_enabled: bool,
    pub elementary_dashboard_disabled: bool,
    pub default_to_block_editor: bool,
    pub widget_dashboard_user_preference: bool,
    pub widget_dashboard_dark_mode: bool,
}

/// Partial update body for PUT /users/{userId}/settings. Canvas coerces the
/// values with `value_to_boolean`, so booleans, numbers and the usual string
/// forms are accepted; omitted or null fields stay unchanged.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateUserSettingsRequest {
    #[serde(default, deserialize_with = "deserialize_optional_bool")]
    pub manual_mark_as_read: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_bool")]
    pub collapse_global_nav: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_bool")]
    pub collapse_course_nav: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_bool")]
    pub hide_dashcard_color_overlays: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_bool")]
    pub release_notes_badge_disabled: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_bool")]
    pub comment_library_suggestions_enabled: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_bool")]
    pub elementary_dashboard_disabled: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_bool")]
    pub default_to_block_editor: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_bool")]
    pub widget_dashboard_user_preference: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_bool")]
    pub widget_dashboard_dark_mode: Option<bool>,
}

/// Query params for GET /users/{userId}/settings. Canvas clients send
/// `include[]=mobile_settings`; a plain `include=` is accepted too.
#[derive(Debug, Default, Deserialize)]
pub struct SettingsQuery {
    #[serde(rename = "include[]")]
    pub include_bracket: Option<String>,
    pub include: Option<String>,
}

impl SettingsQuery {
    fn wants_mobile_settings(&self) -> bool {
        self.wants("mobile_settings")
    }

    /// True when the given value appears in `include[]` / `include`.
    fn wants(&self, value: &str) -> bool {
        [self.include_bracket.as_deref(), self.include.as_deref()]
            .into_iter()
            .flatten()
            .flat_map(|include| include.split(','))
            .any(|entry| entry.trim() == value)
    }
}

/// Assignment object embedded in a Canvas todo item.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct TodoAssignment {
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

/// One entry of GET /users/self/todo (Canvas lib/api/v1/todo_item.rb).
#[derive(Debug, Clone, serde::Serialize)]
pub struct TodoItem {
    #[serde(rename = "type")]
    pub item_type: String,
    pub context_type: String,
    pub course_id: i64,
    pub context_name: String,
    pub context_short_name: String,
    pub assignment: TodoAssignment,
    pub html_url: String,
    pub ignore: String,
    pub ignore_permanently: String,
    /// Grading todos only; Canvas count of submissions still awaiting a score.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_grading_count: Option<i64>,
}

/// Raw todo row joining the assignment to its course (and grading count).
#[derive(Debug, Clone, sqlx::FromRow)]
struct TodoRow {
    id: i64,
    course_id: i64,
    title: String,
    description: Option<String>,
    points_possible: f64,
    due_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    course_name: String,
    course_code: String,
    needs_grading_count: Option<i64>,
}

impl TodoRow {
    fn into_item(self, item_type: &str) -> TodoItem {
        let html_url = if item_type == "grading" {
            format!(
                "/courses/{}/gradebook/speed_grader?assignment_id={}",
                self.course_id, self.id
            )
        } else {
            format!("/courses/{}/assignments/{}#submit", self.course_id, self.id)
        };
        TodoItem {
            item_type: item_type.to_string(),
            context_type: "Course".to_string(),
            course_id: self.course_id,
            context_name: self.course_name,
            context_short_name: self.course_code,
            ignore: format!(
                "/api/v1/users/self/todo/assignment_{}/{item_type}?permanent=0",
                self.id
            ),
            ignore_permanently: format!(
                "/api/v1/users/self/todo/assignment_{}/{item_type}?permanent=1",
                self.id
            ),
            needs_grading_count: self.needs_grading_count,
            assignment: TodoAssignment {
                id: self.id,
                course_id: self.course_id,
                title: self.title,
                description: self.description,
                points_possible: self.points_possible,
                due_at: self.due_at,
                created_at: self.created_at,
                updated_at: self.updated_at,
            },
            html_url,
        }
    }
}

/// Canvas Attachment shape for user-context files (metadata only — no upload
/// binary handling).
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct UserFileResponse {
    pub id: i64,
    pub user_id: i64,
    pub folder: String,
    pub folder_id: Option<i64>,
    pub filename: String,
    pub display_name: String,
    pub content_type: String,
    pub size: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Request body for POST /users/{userId}/files. Canvas names the upload
/// `name`; `filename` is accepted as an alias used elsewhere in this API.
#[derive(Debug, Deserialize, Default)]
pub struct CreateUserFileRequest {
    pub name: Option<String>,
    pub filename: Option<String>,
    pub display_name: Option<String>,
    pub content_type: Option<String>,
    pub size: Option<i64>,
    pub folder: Option<String>,
    pub folder_id: Option<i64>,
}

/// Canvas `UserColor` row (lib/api/v1/user_color.rb).
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct UserColorResponse {
    pub id: i64,
    pub user_id: i64,
    pub context: String,
    pub color: String,
}

/// Body for PUT /users/{userId}/colors/{context}.
#[derive(Debug, Deserialize, Default)]
pub struct SetCustomColorRequest {
    pub hexcode: Option<String>,
}

/// Body for PUT /users/{userId}/dashboard_positions. Canvas form params send
/// string values, JSON clients send numbers, so values stay untyped here.
///
/// The map is optional because Canvas reads `params[:dashboard_positions]` and
/// calls `.each` on it (`app/controllers/users_controller.rb:2152`): an absent
/// parameter is `nil` and the call raises, which Canvas answers as a 500.
#[derive(Debug, Deserialize, Default)]
pub struct UpdateDashboardPositionsRequest {
    pub dashboard_positions: Option<BTreeMap<String, serde_json::Value>>,
}

/// Body for POST /accounts/{accountId}/users (Canvas users#create).
#[derive(Debug, Default, Deserialize)]
pub struct CreateAccountUserRequest {
    #[serde(default)]
    pub user: AccountUserFields,
    #[serde(default)]
    pub pseudonym: AccountPseudonym,
    pub password: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AccountUserFields {
    pub name: Option<String>,
    pub sortable_name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AccountPseudonym {
    pub unique_id: Option<String>,
}

/// One entry of `Api::Errors::Reporter.to_json` (`lib/api/errors.rb:60-73`).
///
/// Canvas groups the errors of a record by attribute and renders each one as
/// `{attribute, message, type}`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ReporterError {
    pub attribute: Option<String>,
    pub message: String,
    #[serde(rename = "type")]
    pub kind: String,
}

/// The `errors` object Canvas renders when `users#create_user` fails
/// (`app/controllers/users_controller.rb:3481-3491`).
///
/// The five keys are always there; the two that are never filled in are empty
/// objects and the recaptcha one is `null`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CreateUserErrors {
    pub user: BTreeMap<String, Vec<ReporterError>>,
    pub pseudonym: BTreeMap<String, Vec<ReporterError>>,
    pub observee: BTreeMap<String, Vec<ReporterError>>,
    pub pairing_code: BTreeMap<String, Vec<ReporterError>>,
    pub recaptcha: Option<serde_json::Value>,
}

/// The body of a failed `POST /accounts/{accountId}/users`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CreateUserErrorBody {
    pub errors: CreateUserErrors,
}

/// Canvas' `Pseudonym::MAX_UNIQUE_ID_LENGTH` (`app/models/pseudonym.rb:51`).
const MAX_UNIQUE_ID_LENGTH: usize = 100;

/// Canvas' `Pseudonym` validations on `unique_id`
/// (`app/models/pseudonym.rb:83-85`):
///
/// ```ruby
/// validates :unique_id,
///           format: { with: /\A[[:print:]]+\z/ },
///           length: { within: 1..MAX_UNIQUE_ID_LENGTH }
/// ```
///
/// Rails validates a `nil` value against both, so a missing `unique_id`
/// carries the format error *and* the length error — which is what the
/// recorded answer shows
/// (`migration/rust/app-cases/http/users-post-accounts-users.body`).
fn validate_unique_id(unique_id: Option<&str>) -> Vec<ReporterError> {
    let mut errors = Vec::new();
    match unique_id {
        Some(value) => {
            // `/\A[[:print:]]+\z/` — non-empty and every byte printable.
            let printable = !value.is_empty() && value.chars().all(|c| !c.is_control());
            if !printable {
                errors.push(ReporterError {
                    attribute: Some("unique_id".into()),
                    message: "is invalid".into(),
                    kind: "invalid".into(),
                });
            }
            let length = value.chars().count();
            if length == 0 {
                errors.push(ReporterError {
                    attribute: Some("unique_id".into()),
                    message: "is too short (minimum is 1 character)".into(),
                    kind: "too_short".into(),
                });
            } else if length > MAX_UNIQUE_ID_LENGTH {
                errors.push(ReporterError {
                    attribute: Some("unique_id".into()),
                    message: format!("is too long (maximum is {MAX_UNIQUE_ID_LENGTH} characters)"),
                    kind: "too_long".into(),
                });
            }
        }
        None => {
            errors.push(ReporterError {
                attribute: Some("unique_id".into()),
                message: "is invalid".into(),
                kind: "invalid".into(),
            });
            errors.push(ReporterError {
                attribute: Some("unique_id".into()),
                message: "is too short (minimum is 1 character)".into(),
                kind: "too_short".into(),
            });
        }
    }
    errors
}

/// The failure Canvas answers a bad `POST /accounts/{accountId}/users` with.
///
/// An invalid pseudonym also invalidates the user's `pseudonyms`
/// association, which is why the `user` half of the body carries an entry of
/// its own (`app/models/pseudonym.rb:83-85`, and the association error Canvas
/// adds when the built pseudonym does not validate).
fn create_user_failure(
    user_errors: BTreeMap<String, Vec<ReporterError>>,
    pseudonym_errors: BTreeMap<String, Vec<ReporterError>>,
) -> ApiError {
    let body = serde_json::to_string(&CreateUserErrorBody {
        errors: CreateUserErrors {
            user: user_errors,
            pseudonym: pseudonym_errors,
            observee: BTreeMap::new(),
            pairing_code: BTreeMap::new(),
            recaptcha: None,
        },
    })
    .unwrap_or_else(|_| "{}".to_string());
    ApiError::Canvas {
        status: StatusCode::BAD_REQUEST,
        body,
    }
}

/// Canvas `todo_item_count` response (UsersController#todo_item_count):
/// `{"needs_grading_count": N, "assignments_needing_submitting": M}`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TodoItemCount {
    pub needs_grading_count: i64,
    pub assignments_needing_submitting: i64,
}

// Raw missing-submission rows decode straight into the Canvas assignment
// shape (`TodoAssignment`), since missing_submissions returns plain
// assignment JSON.

/// One entry of GET /users/{userId}/graded_submissions: a Canvas submission
/// with its assignment fields (per UsersController#user_graded_submissions,
/// which renders `submission_json(s, s.assignment, ...)`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct GradedSubmission {
    pub id: i64,
    pub assignment_id: i64,
    pub user_id: i64,
    pub attempt: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grade: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    pub submitted_at: Option<DateTime<Utc>>,
    pub graded_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grader_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submission_type: Option<String>,
    pub workflow_state: String,
    pub url: String,
    pub preview_url: String,
    /// Canvas embeds `assignment` when `include[]=assignment` is sent; the
    /// fields below mirror the assignment object.
    pub assignment: TodoAssignment,
}

/// Raw graded-submission row joining the submission to its assignment.
#[derive(Debug, Clone, sqlx::FromRow)]
struct GradedSubmissionRow {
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
    assignment_course_id: i64,
    assignment_title: String,
    assignment_description: Option<String>,
    assignment_points_possible: f64,
    assignment_due_at: Option<DateTime<Utc>>,
    assignment_created_at: DateTime<Utc>,
    assignment_updated_at: DateTime<Utc>,
}

impl GradedSubmissionRow {
    fn into_submission(self, course_id: i64) -> GradedSubmission {
        let url = format!(
            "/courses/{course_id}/assignments/{}/submissions/{}",
            self.assignment_id, self.user_id
        );
        GradedSubmission {
            id: self.id,
            assignment_id: self.assignment_id,
            user_id: self.user_id,
            attempt: self.attempt,
            body: self.body,
            grade: self.grade,
            score: self.score,
            submitted_at: self.submitted_at,
            graded_at: self.graded_at,
            grader_id: self.grader_id,
            submission_type: self.submission_type,
            workflow_state: self.workflow_state,
            preview_url: format!("{url}?preview=1"),
            url,
            assignment: TodoAssignment {
                id: self.assignment_id,
                course_id: self.assignment_course_id,
                title: self.assignment_title,
                description: self.assignment_description,
                points_possible: self.assignment_points_possible,
                due_at: self.assignment_due_at,
                created_at: self.assignment_created_at,
                updated_at: self.assignment_updated_at,
            },
        }
    }
}

/// One entry of GET /users/self/activity_stream — a Canvas StreamItem.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct StreamItem {
    pub id: i64,
    /// Canvas asset_string: e.g. "assignment_12".
    pub asset_string: String,
    /// Canvas item_type: Submission | DiscussionTopic | Conversation | ...
    #[sqlx(rename = "item_type")]
    #[serde(rename = "type")]
    pub stream_item_type: String,
    /// Context the item belongs to, e.g. "course_42".
    pub context_code: Option<String>,
    pub title: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// One entry of GET /users/self/activity_stream/summary:
/// `{"type": T, "unread_count": N, "count": M}`.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct StreamItemSummary {
    #[sqlx(rename = "item_type")]
    #[serde(rename = "type")]
    pub stream_item_type: String,
    pub unread_count: i64,
    pub count: i64,
}

// --------------------------------------------------------------------------
// Permission helpers
// --------------------------------------------------------------------------

/// Look up a user's role from the DB.
async fn get_user_role(pool: &PgPool, user_id: i64) -> Result<Option<String>, ApiError> {
    let row: Option<(String,)> = sqlx::query_as("SELECT role FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::from)?;
    Ok(row.map(|(r,)| r))
}

fn is_admin(role: &str) -> bool {
    role == "admin"
}

fn is_self(auth_id: i64, user_id: i64) -> bool {
    auth_id == user_id
}

fn pagination_values(page: Option<i64>, per_page: Option<i64>) -> (i64, i64, i64) {
    let page = page.unwrap_or(1).max(1);
    let per_page = per_page.unwrap_or(50).clamp(1, 100);
    // These values come directly from query parameters. Saturation keeps a
    // request such as `?page=9223372036854775807` from overflowing and
    // panicking the handler before PostgreSQL can return an empty page.
    let offset = page.saturating_sub(1).saturating_mul(per_page);
    (page, per_page, offset)
}

/// Canvas' limits for the profile text fields (`maximum_string_length` and
/// `maximum_text_length`).
const MAX_PROFILE_TITLE_LEN: usize = 255;
const MAX_PROFILE_BIO_LEN: usize = 65_535;

fn validate_profile_update(payload: &UpdateProfileRequest) -> Result<(), ApiError> {
    if payload
        .title
        .as_ref()
        .is_some_and(|title| title.chars().count() > MAX_PROFILE_TITLE_LEN)
    {
        return Err(ApiError::BadRequest(format!(
            "title is too long (maximum is {MAX_PROFILE_TITLE_LEN} characters)"
        )));
    }
    if payload
        .bio
        .as_ref()
        .is_some_and(|bio| bio.chars().count() > MAX_PROFILE_BIO_LEN)
    {
        return Err(ApiError::BadRequest(format!(
            "bio is too long (maximum is {MAX_PROFILE_BIO_LEN} characters)"
        )));
    }
    Ok(())
}

/// Load the Canvas-shaped profile for a user. Works whether or not a
/// `user_profiles` row exists yet: missing rows yield Canvas defaults.
async fn load_profile(pool: &PgPool, user_id: i64) -> Result<ProfileResponse, ApiError> {
    let profile: Option<ProfileResponse> = sqlx::query_as(
        r#"
        SELECT u.id,
               u.name,
               u.name AS short_name,
               COALESCE(u.sortable_name, u.name) AS sortable_name,
               p.title,
               p.bio,
               COALESCE(NULLIF(p.primary_email, ''), u.email) AS primary_email,
               p.avatar_url,
               COALESCE(p.time_zone, 'UTC') AS time_zone,
               COALESCE(p.locale, 'en') AS locale
        FROM users u
        LEFT JOIN user_profiles p ON p.user_id = u.id
        WHERE u.id = $1
        "#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;

    profile.ok_or(ApiError::NotFound)
}

/// Create or partially update the profile row, then return the merged result.
/// `None` means "leave unchanged"; empty strings intentionally clear a field.
async fn upsert_profile(
    pool: &PgPool,
    user_id: i64,
    payload: &UpdateProfileRequest,
) -> Result<ProfileResponse, ApiError> {
    let profile: Option<ProfileResponse> = sqlx::query_as(
        r#"
        WITH upsert AS (
            INSERT INTO user_profiles
                (user_id, title, bio, primary_email, avatar_url, time_zone, locale)
            VALUES ($1, $2, $3, $4, $5, COALESCE($6, 'UTC'), COALESCE($7, 'en'))
            ON CONFLICT (user_id) DO UPDATE
            SET title         = COALESCE($2, user_profiles.title),
                bio           = COALESCE($3, user_profiles.bio),
                primary_email = COALESCE($4, user_profiles.primary_email),
                avatar_url    = COALESCE($5, user_profiles.avatar_url),
                time_zone     = COALESCE($6, user_profiles.time_zone),
                locale        = COALESCE($7, user_profiles.locale),
                updated_at    = now()
            RETURNING user_id, title, bio, primary_email, avatar_url, time_zone, locale
        )
        SELECT u.id,
               u.name,
               u.name AS short_name,
               COALESCE(u.sortable_name, u.name) AS sortable_name,
               upsert.title,
               upsert.bio,
               COALESCE(NULLIF(upsert.primary_email, ''), u.email) AS primary_email,
               upsert.avatar_url,
               upsert.time_zone,
               upsert.locale
        FROM users u
        JOIN upsert ON upsert.user_id = u.id
        "#,
    )
    .bind(user_id)
    .bind(&payload.title)
    .bind(&payload.bio)
    .bind(&payload.primary_email)
    .bind(&payload.avatar_url)
    .bind(&payload.time_zone)
    .bind(&payload.locale)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;

    profile.ok_or(ApiError::NotFound)
}

// --------------------------------------------------------------------------
// Settings / todo / user files helpers
// --------------------------------------------------------------------------

/// Canvas `api_find(User, params[:id])`: the literal "self" resolves to the
/// caller and anything else must be a numeric id (non-numeric ids are 404).
fn resolve_path_user(raw: &str, auth_id: i64) -> Result<i64, ApiError> {
    if raw == "self" {
        return Ok(auth_id);
    }
    raw.parse::<i64>().map_err(|_| ApiError::NotFound)
}

/// Ensure the addressed user exists. Canvas resolves the user before the
/// permission check, so a missing id is a 404 even for non-admins.
async fn ensure_user_exists(pool: &PgPool, user_id: i64) -> Result<(), ApiError> {
    let row: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::from)?;
    if row.is_none() {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

/// Resolve `{userId}` (including "self") and enforce Canvas' read rule for a
/// user: `authorized_action(user, @current_user, :read)`.
///
/// `:read` on a user is granted to the user themself
/// (`app/models/user.rb:1470-1497`) and to everybody who holds
/// `manage_user_logins` on one of the user's accounts
/// (`app/models/user.rb:1528-1529`). `check_accounts_right?` looks at the
/// accounts the *target* belongs to (`app/models/user.rb:1417-1432`), which is
/// what `users_api::can_read_user` walks.
///
/// A denied read is a 403 here, the way `render_unauthorized_action` answers it
/// (`app/controllers/application_controller.rb:2321`). `api_show` is the one
/// exception — it raises `RecordNotFound` instead
/// (`app/controllers/users_controller.rb:1507-1509`), so `get_user` answers a
/// 404 of its own.
async fn authorize_user_read(
    state: &AppState,
    auth: &AuthUser,
    raw_user_id: &str,
) -> Result<i64, ApiError> {
    let user_id = resolve_path_user(raw_user_id, auth.id)?;
    ensure_user_exists(&state.db, user_id).await?;
    if !crate::users_api::can_read_user(&state.db, auth, user_id).await? {
        return Err(ApiError::Forbidden);
    }
    Ok(user_id)
}

/// Whether the actor may read the target user's grades.
///
/// Canvas `users_controller#user_graded_submissions`
/// (`app/controllers/users_controller.rb:2993-3000`) asks the resolved user
/// for `:read_grades`. The *User* policy grants that right to
///
/// * the user themself (`app/models/user.rb:1472-1473`),
/// * a teacher/ta/designer of a course the user is enrolled in, through
///   `:read_reports` on that course (`app/models/user.rb:1524-1526`) --
///   `check_courses_right?` walks the actor's enrollments
///   (`app/models/user.rb:1390-1403`); and
/// * an account admin holding `view_all_grades` on one of the user's
///   accounts (`app/models/user.rb:1534-1535`). `view_all_grades` is
///   `true_for: %w[TaEnrollment TeacherEnrollment AccountAdmin]`
///   (`config/initializers/permissions_registry.rb:1962`).
///
/// star-lms has no per-right account permission table, so the account-admin
/// row stands in for `view_all_grades` -- the same stand-in `:read` uses.
async fn can_read_grades(
    pool: &PgPool,
    auth: &AuthUser,
    target_user_id: i64,
) -> Result<bool, ApiError> {
    if target_user_id == auth.id || crate::users_api::is_site_admin(auth) {
        return Ok(true);
    }
    let course_teacher: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1
        FROM enrollments actor
        JOIN enrollments target ON target.course_id = actor.course_id
        WHERE actor.user_id = $1
          AND actor.role IN ('teacher', 'ta', 'designer')
          AND target.user_id = $2
        LIMIT 1
        "#,
    )
    .bind(auth.id)
    .bind(target_user_id)
    .fetch_optional(pool)
    .await?;
    if course_teacher.is_some() {
        return Ok(true);
    }
    for account_id in crate::users_api::user_account_ids(pool, target_user_id).await? {
        if crate::users_api::grants_manage_user_logins(pool, auth, account_id).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Canvas `authorized_action(user, @current_user, [:manage, :manage_user_details])`.
///
/// `:manage` on a user is granted to the user themself
/// (`app/models/user.rb:1470-1497`). `:manage_user_details` needs
/// `manage_user_logins` on one of the user's accounts *and* a subset of that
/// account's permissions (`app/models/user.rb:1546-1550`).
async fn authorize_user_manage(
    state: &AppState,
    auth: &AuthUser,
    raw_user_id: &str,
) -> Result<i64, ApiError> {
    let user_id = resolve_path_user(raw_user_id, auth.id)?;
    ensure_user_exists(&state.db, user_id).await?;
    if !can_manage_user(&state.db, auth, user_id).await? {
        return Err(ApiError::Forbidden);
    }
    Ok(user_id)
}

/// Whether the actor may manage the target user's attributes.
///
/// Canvas grants `:manage` to the user themself
/// (`app/models/user.rb:1470-1497`) and `:manage_user_details` to an account
/// admin of one of the target's accounts (`app/models/user.rb:1546-1550`).
async fn can_manage_user(
    pool: &PgPool,
    auth: &AuthUser,
    target_user_id: i64,
) -> Result<bool, ApiError> {
    if target_user_id == auth.id || crate::users_api::is_site_admin(auth) {
        return Ok(true);
    }
    for account_id in crate::users_api::user_account_ids(pool, target_user_id).await? {
        if crate::users_api::grants_manage_user_logins(pool, auth, account_id).await?
            && crate::users_api::has_subset_of_account_permissions(
                pool,
                auth,
                target_user_id,
                account_id,
            )
            .await?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Resolve `{userId}` and enforce the rule Canvas applies to the endpoint that
/// owns the call.
///
/// Only `POST /users/{userId}/files` uses it: Canvas creates the attachment
/// against the target user and asks for `:create`
/// (`app/controllers/users_controller.rb:1307-1314`), which the *Attachment*
/// policy hands out on `manage_files_add`
/// (`app/models/attachment.rb:1515-1518`). That right sits in the
/// "yourself" block of the *User* policy (`app/models/user.rb:1481`) and
/// `manage_user_logins` does not carry it (`app/models/user.rb:1528-1529`), so
/// an account admin may not add a file to somebody else's account.
async fn authorize_user_self_only(
    state: &AppState,
    auth: &AuthUser,
    raw_user_id: &str,
) -> Result<i64, ApiError> {
    let user_id = resolve_path_user(raw_user_id, auth.id)?;
    ensure_user_exists(&state.db, user_id).await?;
    if !is_self(auth.id, user_id) && !is_admin(&auth.role) {
        return Err(ApiError::Forbidden);
    }
    Ok(user_id)
}

/// Canvas `value_to_boolean` (lib/base/canvas/plugin.rb): booleans pass
/// through, numbers are truthy when non-zero, and the documented string forms
/// map to true/false. Missing/null values mean "leave unchanged".
fn deserialize_optional_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| canvas_boolean(&value)))
}

fn canvas_boolean(value: &serde_json::Value) -> Option<bool> {
    match value {
        serde_json::Value::Bool(value) => Some(*value),
        serde_json::Value::Number(number) => Some(number.as_f64().is_some_and(|n| n != 0.0)),
        serde_json::Value::String(text) => {
            // Canvas falls back to `value.to_i != 0`, so unrecognized strings
            // are false.
            let text = text.trim().to_ascii_lowercase();
            Some(matches!(
                text.as_str(),
                "yes" | "y" | "true" | "t" | "on" | "1"
            ))
        }
        _ => None,
    }
}

/// Load a user's settings; a missing row is Canvas' all-false default.
async fn load_user_settings(pool: &PgPool, user_id: i64) -> Result<UserSettings, ApiError> {
    let settings: Option<UserSettings> = sqlx::query_as(
        r#"
        SELECT manual_mark_as_read,
               collapse_global_nav,
               collapse_course_nav,
               hide_dashcard_color_overlays,
               release_notes_badge_disabled,
               comment_library_suggestions_enabled,
               elementary_dashboard_disabled,
               default_to_block_editor,
               widget_dashboard_user_preference,
               widget_dashboard_dark_mode
        FROM user_settings
        WHERE user_id = $1
        "#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(settings.unwrap_or_default())
}

/// Create or partially update the settings row and return the full result.
/// Unspecified preferences default to false on insert (Canvas behavior) and
/// keep their current value on update.
async fn upsert_user_settings(
    pool: &PgPool,
    user_id: i64,
    payload: &UpdateUserSettingsRequest,
) -> Result<UserSettings, ApiError> {
    sqlx::query_as(
        r#"
        INSERT INTO user_settings (
            user_id,
            manual_mark_as_read,
            collapse_global_nav,
            collapse_course_nav,
            hide_dashcard_color_overlays,
            release_notes_badge_disabled,
            comment_library_suggestions_enabled,
            elementary_dashboard_disabled,
            default_to_block_editor,
            widget_dashboard_user_preference,
            widget_dashboard_dark_mode
        )
        VALUES (
            $1,
            COALESCE($2, FALSE),
            COALESCE($3, FALSE),
            COALESCE($4, FALSE),
            COALESCE($5, FALSE),
            COALESCE($6, FALSE),
            COALESCE($7, FALSE),
            COALESCE($8, FALSE),
            COALESCE($9, FALSE),
            COALESCE($10, FALSE),
            COALESCE($11, FALSE)
        )
        ON CONFLICT (user_id) DO UPDATE SET
            manual_mark_as_read = COALESCE($2, user_settings.manual_mark_as_read),
            collapse_global_nav = COALESCE($3, user_settings.collapse_global_nav),
            collapse_course_nav = COALESCE($4, user_settings.collapse_course_nav),
            hide_dashcard_color_overlays = COALESCE($5, user_settings.hide_dashcard_color_overlays),
            release_notes_badge_disabled = COALESCE($6, user_settings.release_notes_badge_disabled),
            comment_library_suggestions_enabled = COALESCE($7, user_settings.comment_library_suggestions_enabled),
            elementary_dashboard_disabled = COALESCE($8, user_settings.elementary_dashboard_disabled),
            default_to_block_editor = COALESCE($9, user_settings.default_to_block_editor),
            widget_dashboard_user_preference = COALESCE($10, user_settings.widget_dashboard_user_preference),
            widget_dashboard_dark_mode = COALESCE($11, user_settings.widget_dashboard_dark_mode),
            updated_at = now()
        RETURNING manual_mark_as_read,
                  collapse_global_nav,
                  collapse_course_nav,
                  hide_dashcard_color_overlays,
                  release_notes_badge_disabled,
                  comment_library_suggestions_enabled,
                  elementary_dashboard_disabled,
                  default_to_block_editor,
                  widget_dashboard_user_preference,
                  widget_dashboard_dark_mode
        "#,
    )
    .bind(user_id)
    .bind(payload.manual_mark_as_read)
    .bind(payload.collapse_global_nav)
    .bind(payload.collapse_course_nav)
    .bind(payload.hide_dashcard_color_overlays)
    .bind(payload.release_notes_badge_disabled)
    .bind(payload.comment_library_suggestions_enabled)
    .bind(payload.elementary_dashboard_disabled)
    .bind(payload.default_to_block_editor)
    .bind(payload.widget_dashboard_user_preference)
    .bind(payload.widget_dashboard_dark_mode)
    .fetch_one(pool)
    .await
    .map_err(ApiError::from)
}

// --------------------------------------------------------------------------
// Custom colors / dashboard positions / account users helpers
// --------------------------------------------------------------------------

/// Canvas `CustomColorHelper::HEX_REGEX` (`/^#?(\h{3}|\h{6})$/`) plus
/// `normalize_hexcode` (leading `#` added when missing).
fn normalize_hexcode(raw: &str) -> Option<String> {
    let digits = raw.strip_prefix('#').unwrap_or(raw);
    let valid = matches!(digits.len(), 3 | 6) && digits.chars().all(|c| c.is_ascii_hexdigit());
    valid.then(|| format!("#{digits}"))
}

/// Canvas `Context.find_by_asset_string`: `<type>_<id>` where the type names a
/// known context table and the id exists. Unknown/missing contexts are 404.
async fn asset_exists(pool: &PgPool, asset_string: &str) -> Result<bool, ApiError> {
    let Some((kind, id)) = asset_string.split_once('_') else {
        return Ok(false);
    };
    let Ok(id) = id.parse::<i64>() else {
        return Ok(false);
    };
    let table = match kind {
        "course" => "courses",
        "group" => "groups",
        "user" => "users",
        _ => return Ok(false),
    };
    let row: Option<(i32,)> = sqlx::query_as(&format!("SELECT 1 FROM {table} WHERE id = $1"))
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::from)?;
    Ok(row.is_some())
}

/// Load a user's saved colors as Canvas' `{asset_string: hexcode}` hash.
async fn load_custom_colors(
    pool: &PgPool,
    user_id: i64,
) -> Result<BTreeMap<String, String>, ApiError> {
    let rows: Vec<UserColorResponse> = sqlx::query_as(
        "SELECT id, user_id, context, color FROM user_colors WHERE user_id = $1 ORDER BY context",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(rows
        .into_iter()
        .map(|row| (row.context, row.color))
        .collect())
}

/// Load a user's dashboard positions as Canvas' `{asset_string: position}` map.
async fn load_dashboard_positions(
    pool: &PgPool,
    user_id: i64,
) -> Result<BTreeMap<String, i64>, ApiError> {
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT course_id, position::bigint AS position \
         FROM dashboard_positions WHERE user_id = $1 ORDER BY position",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(rows
        .into_iter()
        .map(|(course_id, position)| (format!("course_{course_id}"), position))
        .collect())
}

/// Canvas `Integer(val)` for the position values; strings and numbers are
/// accepted, anything else is the "Invalid position provided" 400.
fn parse_dashboard_position(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(number) => number.as_i64(),
        serde_json::Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

// --------------------------------------------------------------------------
// Router
// --------------------------------------------------------------------------

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(custom_data::custom_data_routes())
        .merge(observer_alerts_api::observer_alerts_routes())
        .merge(user_gaps::user_gaps_routes())
        .merge(users_api::router())
        .route("/users", get(list_users))
        .route("/users/self", get(get_self))
        .route(
            "/users/self/profile",
            get(get_self_profile).put(update_self_profile),
        )
        .route(
            "/users/{id}",
            get(get_user).put(update_user).delete(delete_user),
        )
        .route("/users/{id}/profile", get(get_user_profile))
        // Canvas users_controller#settings: `self` resolves to the caller.
        .route(
            "/users/{userId}/settings",
            get(get_user_settings).put(update_user_settings),
        )
        // Canvas users_controller#create_file (attachment preflight; metadata
        // only, no upload binary handling).
        .route("/users/{userId}/files", post(create_user_file))
        // Canvas accounts users#create.
        .route("/accounts/{id}/users", post(create_account_user))
        // Canvas users_controller#get_custom_colors / #get_custom_color /
        // #set_custom_color.
        .route("/users/{userId}/colors", get(get_custom_colors))
        .route(
            "/users/{userId}/colors/{context}",
            get(get_custom_color).put(set_custom_color),
        )
        // Canvas users_controller#get_dashboard_positions /
        // #set_dashboard_positions.
        .route(
            "/users/{userId}/dashboard_positions",
            get(get_dashboard_positions).put(set_dashboard_positions),
        )
        // Canvas users_controller#terminate_sessions.
        .route("/users/{userId}/sessions", delete(terminate_sessions))
        // Canvas users_controller#todo_item_count: counts of todo items
        // (assignments needing grading + assignments needing submitting).
        // GET /users/self/todo itself is served by star-dashboard; a second
        // registration here would collide in star-http's merged router.
        .route("/users/self/todo_item_count", get(todo_item_count))
        // Canvas users_controller#missing_submissions: assignments the user
        // (as an active student) has not submitted.
        .route(
            "/users/{userId}/missing_submissions",
            get(missing_submissions),
        )
        // Canvas users_controller#user_graded_submissions: the user's
        // submissions that have a score, newest graded first.
        .route("/users/{id}/graded_submissions", get(graded_submissions))
        // Canvas users_controller#activity_stream / #activity_stream_summary /
        // #ignore_stream_item / #ignore_all_stream_items.
        .route(
            "/users/self/activity_stream",
            get(activity_stream).delete(ignore_all_stream_items),
        )
        .route(
            "/users/self/activity_stream/summary",
            get(activity_stream_summary),
        )
        .route(
            "/users/self/activity_stream/{id}",
            delete(ignore_stream_item),
        )
        // Canvas users_controller#ignore_item: hide a todo item.
        .route(
            "/users/self/todo/{asset_string}/{purpose}",
            delete(ignore_todo_item),
        )
        // Canvas users_controller#activity_stream — deprecated
        // `/users/activity_stream` alias of the self route (config/routes.rb
        // line 1784); same action, so the same handler.
        .route("/users/activity_stream", get(activity_stream))
        // Canvas users_controller#create_self_registered_user (open
        // registration path; `require_self_registration` gate inside).
        .route(
            "/accounts/{account_id}/self_registration",
            post(create_self_registered_user),
        )
        // Canvas users_controller#expire_mobile_sessions — global (no id)
        // and per-user variants share one action.
        .route("/users/mobile_sessions", delete(expire_mobile_sessions_all))
        .route(
            "/users/{id}/mobile_sessions",
            delete(expire_mobile_sessions),
        )
        // Canvas users_controller#pandata_events_token.
        .route(
            "/users/self/pandata_events_token",
            post(pandata_events_token),
        )
        // Canvas users_controller#show_k5_dashboard.
        .route("/show_k5_dashboard", get(show_k5_dashboard))
        // Canvas users_controller#clear_cache.
        .route("/users/{id}/clear_cache", post(clear_cache))
        // Canvas user_observees controller — 7 routes:
        // observers (who watches this user), observees (who this user watches),
        // create/show/update/delete observee links.
        .route("/users/{userId}/observers", get(list_observers))
        .route(
            "/users/{userId}/observees",
            get(list_observees).post(create_observee),
        )
        .route(
            "/users/{userId}/observees/{observeeId}",
            get(get_observee)
                .put(update_observee)
                .delete(delete_observee),
        )
        .route("/users/{userId}/observers/{observerId}", get(get_observer))
        // Canvas users_controller#set_text_editor_preference /
        // #set_files_ui_version_preference (user preferences, migration 0123).
        .route(
            "/users/{id}/text_editor_preference",
            put(set_text_editor_preference),
        )
        .route(
            "/users/{id}/files_ui_version_preference",
            put(set_files_ui_version_preference),
        )
        // Canvas users_controller#get_new_user_tutorial_statuses /
        // #set_new_user_tutorial_status (current-user only).
        .route(
            "/users/{id}/new_user_tutorial_statuses",
            get(get_new_user_tutorial_statuses),
        )
        .route(
            "/users/{id}/new_user_tutorial_statuses/{page_name}",
            put(set_new_user_tutorial_status),
        )
        // Canvas users_controller#merge_into — simple and cross-account forms.
        .route(
            "/users/{id}/merge_into/{destination_user_id}",
            put(merge_into),
        )
        .route(
            "/users/{id}/merge_into/accounts/{destination_account_id}/users/{destination_user_id}",
            put(merge_into_cross_account),
        )
        // Canvas users_controller#split.
        .route("/users/{id}/split", post(split_user))
}

// --------------------------------------------------------------------------
// Handlers
// --------------------------------------------------------------------------

/// GET /users — list all users (admin only), paginated.
async fn list_users(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(pag): Query<Pagination>,
) -> Result<Json<PaginatedUsers>, ApiError> {
    let role = get_user_role(&state.db, auth.id).await?;
    let role = role.unwrap_or_else(|| "student".to_string());
    if !is_admin(&role) {
        return Err(ApiError::Forbidden);
    }

    let (page, per_page, offset) = pagination_values(pag.page, pag.per_page);

    let (total,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users")
        .fetch_one(&state.db)
        .await
        .map_err(ApiError::from)?;

    let users: Vec<UserResponse> = sqlx::query_as(
        r#"
        SELECT id, name, COALESCE(sortable_name, name) AS sortable_name, email, role, created_at
        FROM users
        ORDER BY created_at DESC
        LIMIT $1 OFFSET $2
        "#,
    )
    .bind(per_page)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok(Json(PaginatedUsers {
        data: users,
        page,
        per_page,
        total,
    }))
}

/// GET /users/self — get the current authenticated user (alias for /auth/me behavior).
///
/// Canvas answers `users/self` with the same action as `users/:id`
/// (`users#api_show`), so the payload is the Canvas user JSON.
async fn get_self(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<CanvasUserShow>, ApiError> {
    let row = load_canvas_user(&state.db, auth.id)
        .await?
        .ok_or(ApiError::NotFound)?;

    Ok(Json(canvas_user_show(&row)))
}

/// GET /users/self/profile — the caller's Canvas-shaped profile.
async fn get_self_profile(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ProfileResponse>, ApiError> {
    load_profile(&state.db, auth.id).await.map(Json)
}

/// GET /users/{id}/profile — another user's profile (self or admin only).
async fn get_user_profile(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(user_id): Path<i64>,
) -> Result<Json<ProfileResponse>, ApiError> {
    let role = get_user_role(&state.db, auth.id).await?;
    let role = role.unwrap_or_else(|| "student".to_string());
    if !is_self(auth.id, user_id) && !is_admin(&role) {
        return Err(ApiError::Forbidden);
    }

    load_profile(&state.db, user_id).await.map(Json)
}

/// PUT /users/self/profile — create or partially update the caller's profile.
async fn update_self_profile(
    State(state): State<AppState>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<UpdateProfileRequest>,
) -> Result<Json<ProfileResponse>, ApiError> {
    validate_profile_update(&payload)?;
    upsert_profile(&state.db, auth.id, &payload).await.map(Json)
}

/// Read the `users` row the way the Canvas user JSON needs it.
///
/// The profile join supplies the time zone the port keeps on `user_profiles`
/// (Canvas keeps it on the `users` row, `lib/api/v1/user.rb:176`).
async fn load_canvas_user(pool: &PgPool, user_id: i64) -> Result<Option<CanvasUserRow>, ApiError> {
    let row: Option<CanvasUserRow> = sqlx::query_as(
        r#"
        SELECT u.id, u.name, u.email, u.role, u.created_at,
               COALESCE(u.sortable_name, u.name) AS sortable_name,
               COALESCE(u.short_name, u.name) AS short_name,
               u.first_name, u.last_name, u.locale, u.effective_locale,
               COALESCE(u.time_zone, p.time_zone) AS time_zone,
               u.permissions
        FROM users u
        LEFT JOIN user_profiles p ON p.user_id = u.id
        WHERE u.id = $1
        "#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(row)
}

/// The Canvas `users#api_show` payload of a user row.
fn canvas_user_show(row: &CanvasUserRow) -> CanvasUserShow {
    let (first_name, last_name) = match (row.first_name.clone(), row.last_name.clone()) {
        (Some(first), Some(last)) => (first, last),
        _ => user_name_parts(&row.sortable_name),
    };

    CanvasUserShow {
        id: row.id,
        name: row.name.clone(),
        email: row.email.clone(),
        role: row.role.clone(),
        created_at: row.created_at,
        sortable_name: row.sortable_name.clone(),
        short_name: row.short_name.clone(),
        first_name,
        last_name,
        locale: row.locale.clone(),
        effective_locale: row
            .effective_locale
            .clone()
            .unwrap_or_else(|| "en".to_string()),
        permissions: row
            .permissions
            .clone()
            .unwrap_or_else(default_user_permissions),
    }
}

/// The Canvas `users#update` payload of a user row.
fn canvas_user_update(row: &CanvasUserRow) -> CanvasUserUpdate {
    CanvasUserUpdate {
        id: row.id,
        name: row.name.clone(),
        email: row.email.clone(),
        role: row.role.clone(),
        created_at: row.created_at,
        sortable_name: row.sortable_name.clone(),
        short_name: row.short_name.clone(),
        locale: row.locale.clone(),
        time_zone: row.time_zone.clone(),
    }
}

/// GET /users/{id} — get a single user.
///
/// Canvas `api_show` (`app/controllers/users_controller.rb:1485-1510`) asks for
/// `:api_show_user` and raises `RecordNotFound` when the caller does not hold
/// it, so a caller without the right sees a 404 — not a 403.
async fn get_user(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(user_id): Path<i64>,
) -> Result<Json<CanvasUserShow>, ApiError> {
    let row = load_canvas_user(&state.db, user_id)
        .await?
        .ok_or(ApiError::NotFound)?;

    if !crate::users_api::can_read_user(&state.db, &auth, user_id).await? {
        return Err(ApiError::NotFound);
    }

    Ok(Json(canvas_user_show(&row)))
}

/// PUT /users/{id} — update a user.
/// Re-hashes password with argon2 if password field is present.
/// Checks email uniqueness before update.
async fn update_user(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(user_id): Path<i64>,
    ApiJson(payload): ApiJson<UpdateUserRequest>,
) -> Result<Json<CanvasUserUpdate>, ApiError> {
    // Canvas `update` (`app/controllers/users_controller.rb:2264`) has no
    // blanket gate: it collects the attributes the caller may manage and
    // answers 403 when that set is empty, or when the request carries an
    // attribute outside it (`app/controllers/users_controller.rb:2323-2325`).
    // The attributes an account admin may manage come from
    // `manage_user_details` (`app/models/user.rb:1546-1550`).
    if !can_manage_user(&state.db, &auth, user_id).await? {
        return Err(ApiError::Forbidden);
    }

    // Verify the user exists.
    let existing: Option<UserResponse> = sqlx::query_as(
        r#"
        SELECT id, name, COALESCE(sortable_name, name) AS sortable_name, email, role, created_at
        FROM users WHERE id = $1
        "#,
    )
    .bind(user_id)
    .fetch_optional(&state.db)
    .await
    .map_err(ApiError::from)?;

    let existing = existing.ok_or(ApiError::NotFound)?;

    // If email is being changed, check uniqueness.
    let email = payload.email.clone().unwrap_or(existing.email.clone());
    if payload.email.is_some() && email != existing.email {
        let taken: Option<(i32,)> =
            sqlx::query_as("SELECT 1 FROM users WHERE email = $1 AND id != $2")
                .bind(&email)
                .bind(user_id)
                .fetch_optional(&state.db)
                .await
                .map_err(ApiError::from)?;

        if taken.is_some() {
            return Err(ApiError::Conflict("email already in use".into()));
        }
    }

    let name = payload.name.clone().unwrap_or(existing.name);

    // Build the update query — handle password_hash separately.
    if let Some(ref pw) = payload.password {
        let hash = hash_password(pw).map_err(ApiError::BadRequest)?;
        sqlx::query(
            r#"
            UPDATE users
            SET name = $2, email = $3, password_hash = $4, updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(user_id)
        .bind(&name)
        .bind(&email)
        .bind(&hash)
        .execute(&state.db)
        .await
        .map_err(ApiError::from)?;
    } else {
        sqlx::query(
            r#"
            UPDATE users
            SET name = $2, email = $3, updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(user_id)
        .bind(&name)
        .bind(&email)
        .execute(&state.db)
        .await
        .map_err(ApiError::from)?;
    }

    // Canvas answers the update with the user JSON of the update include list
    // (`locale avatar_url email time_zone`,
    // app/controllers/users_controller.rb:2340).
    let row = load_canvas_user(&state.db, user_id)
        .await?
        .ok_or(ApiError::NotFound)?;

    Ok(Json(canvas_user_update(&row)))
}

/// DELETE /users/{id} — Canvas `users#destroy`
/// (`app/controllers/users_controller.rb:3032-3041`).
///
/// ```ruby
/// def destroy
///   @user = api_find(User, params[:id])
///   if @user && authorized_action(@domain_root_account, @current_user, :manage_site_settings)
///     if @user.destroy
///       render json: { deleted: true, status: "ok" }
///     else
///       render json: { deleted: false, status: :bad_request }
///     end
///   end
/// end
/// ```
///
/// Two things follow, and the port had both of them wrong:
///
/// * the user is found **globally** (`api_find`), so a missing user is
///   Canvas' 404 -- and the account of the user does not scope the lookup;
/// * the right is checked on the **domain root account**
///   (`@domain_root_account`), not on the caller's role and not on the
///   user's account.
///
/// When the right is absent the action renders nothing and Rails answers the
/// unauthorized envelope: a 403 with
/// `{"status":"unauthorized","errors":[{"message":"user not authorized to
/// perform that action"}]}` and the `no-store` / `pragma: no-cache` headers
/// (`ApiError::Forbidden`).
///
/// Canvas soft-deletes the user (`app/models/user.rb:1250-1253`: the
/// `workflow_state` goes to "deleted"). The port's `users` table has no
/// `workflow_state` column, so the row is deleted instead -- a known
/// divergence, and the reason the logins are removed first.
///
/// `manage_site_settings` is `account_only: :site_admin`
/// (`config/initializers/permissions_registry.rb:478-483`), so the port
/// stands it in by "the caller is an admin of the root account".
async fn delete_user(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(user_id): Path<i64>,
) -> Result<Json<DeleteUserResult>, ApiError> {
    // `api_find(User, params[:id])` -- the user is looked up globally.
    if load_canvas_user(&state.db, user_id).await?.is_none() {
        return Err(ApiError::NotFound);
    }

    if !has_manage_site_settings(&state.db, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas' `User#destroy` (`app/models/user.rb:1248-1260`) starts with
    // `remove_from_root_account(:all)`, which destroys the user's logins
    // (line 1314). The port has to do the same before the row goes: the
    // `pseudonyms` foreign key has no cascade, so a user with a login would
    // otherwise make the delete fail.
    sqlx::query("DELETE FROM pseudonyms WHERE user_id = $1")
        .bind(user_id)
        .execute(&state.db)
        .await
        .map_err(ApiError::from)?;

    let result = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&state.db)
        .await
        .map_err(ApiError::from)?;

    if result.rows_affected() == 0 {
        // Canvas renders `{"deleted": false, "status": :bad_request}` when
        // the destroy does not happen (`users_controller.rb:3038`).
        return Ok(Json(DeleteUserResult {
            deleted: false,
            status: "bad_request",
        }));
    }

    Ok(Json(DeleteUserResult {
        deleted: true,
        status: "ok",
    }))
}

/// The body Canvas' `users#destroy` renders
/// (`app/controllers/users_controller.rb:3036-3038`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct DeleteUserResult {
    pub deleted: bool,
    pub status: &'static str,
}

/// Whether the caller holds `manage_site_settings` on the domain root
/// account.
///
/// Canvas checks the right on `@domain_root_account`
/// (`app/controllers/users_controller.rb:3034`), which is `Account.default`
/// -- the instance's default account, the same one for every caller
/// (`app/middleware/load_account.rb:46`, `:55-57`;
/// `app/models/account.rb:2079`). `manage_site_settings` is
/// `account_only: :site_admin`
/// (`config/initializers/permissions_registry.rb:478-483`), so the port
/// stands it in by "the caller is an admin of the domain root account".
///
/// The domain root account is the port's root account: the lowest-id account
/// without a parent, the same one `star-accounts` uses
/// (`crates/star-accounts/src/lib.rs:716-728`).
async fn has_manage_site_settings(pool: &PgPool, auth: &AuthUser) -> Result<bool, ApiError> {
    if crate::users_api::is_site_admin(auth) {
        return Ok(true);
    }
    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1
        FROM account_users au
        WHERE au.user_id = $1
          AND au.role = 'admin'
          AND au.account_id = (
            SELECT id FROM accounts
            WHERE parent_account_id IS NULL AND workflow_state <> 'deleted'
            ORDER BY id ASC
            LIMIT 1
          )
        LIMIT 1
        "#,
    )
    .bind(auth.id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(row.is_some())
}

/// GET /users/{userId}/settings (and /users/self/settings) — the Canvas
/// boolean preference hash. Readable by the user themselves or an admin.
/// Canvas' user settings body.
///
/// The field order is Canvas': `BOOLEAN_PREFS`
/// (`app/controllers/users_controller.rb:1775-1786`) in the order it lists
/// them, then the mobile settings it adds when they are asked for
/// (`app/controllers/users_controller.rb:1839-1844`). A struct keeps that
/// order; a `serde_json::Value` map does not, because it sorts its keys.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CanvasUserSettings {
    pub manual_mark_as_read: bool,
    pub collapse_global_nav: bool,
    pub collapse_course_nav: bool,
    pub hide_dashcard_color_overlays: bool,
    pub release_notes_badge_disabled: bool,
    pub comment_library_suggestions_enabled: bool,
    pub elementary_dashboard_disabled: bool,
    pub default_to_block_editor: bool,
    pub widget_dashboard_user_preference: bool,
    pub widget_dashboard_dark_mode: bool,
    /// Canvas fills these from DynamicSettings (nil in a stock install) and
    /// from the account's usage-metrics setting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pendo_mobile_teacher_api_key: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pendo_mobile_parent_api_key: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pendo_mobile_student_api_key: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_metrics: Option<bool>,
}

impl From<&UserSettings> for CanvasUserSettings {
    fn from(settings: &UserSettings) -> Self {
        Self {
            manual_mark_as_read: settings.manual_mark_as_read,
            collapse_global_nav: settings.collapse_global_nav,
            collapse_course_nav: settings.collapse_course_nav,
            hide_dashcard_color_overlays: settings.hide_dashcard_color_overlays,
            release_notes_badge_disabled: settings.release_notes_badge_disabled,
            comment_library_suggestions_enabled: settings.comment_library_suggestions_enabled,
            elementary_dashboard_disabled: settings.elementary_dashboard_disabled,
            default_to_block_editor: settings.default_to_block_editor,
            widget_dashboard_user_preference: settings.widget_dashboard_user_preference,
            widget_dashboard_dark_mode: settings.widget_dashboard_dark_mode,
            pendo_mobile_teacher_api_key: None,
            pendo_mobile_parent_api_key: None,
            pendo_mobile_student_api_key: None,
            usage_metrics: None,
        }
    }
}

async fn get_user_settings(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(raw_user_id): Path<String>,
    Query(params): Query<SettingsQuery>,
) -> Result<Json<CanvasUserSettings>, ApiError> {
    let user_id = authorize_user_read(&state, &auth, &raw_user_id).await?;
    let settings = load_user_settings(&state.db, user_id).await?;

    let mut body = CanvasUserSettings::from(&settings);
    if params.wants_mobile_settings() {
        body.pendo_mobile_teacher_api_key = Some(serde_json::Value::Null);
        body.pendo_mobile_parent_api_key = Some(serde_json::Value::Null);
        body.pendo_mobile_student_api_key = Some(serde_json::Value::Null);
        body.usage_metrics = Some(false);
    }

    Ok(Json(body))
}

/// PUT /users/{userId}/settings (and /users/self/settings) — partial update of
/// the Canvas boolean preferences. Writable by the user themselves or an
/// admin; the response is the full settings hash.
async fn update_user_settings(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(raw_user_id): Path<String>,
    ApiJson(payload): ApiJson<UpdateUserSettingsRequest>,
) -> Result<Json<UserSettings>, ApiError> {
    let user_id = authorize_user_manage(&state, &auth, &raw_user_id).await?;
    upsert_user_settings(&state.db, user_id, &payload)
        .await
        .map(Json)
}

/// Canvas' enrollment type of a row: `enrollments.type` when the row carries
/// it, the legacy `role` otherwise.
///
/// The same shape `star-courses` uses to render an enrollment's role
/// (`crates/star-courses/src/lib.rs:677-683`). The port's own enrollment
/// writes leave `type` NULL, so a `type`-only condition would silently drop
/// those rows.
fn canvas_enrollment_type(alias: &str) -> String {
    format!(
        "COALESCE({alias}.type, CASE {alias}.role \
           WHEN 'teacher' THEN 'TeacherEnrollment' \
           WHEN 'ta' THEN 'TaEnrollment' \
           WHEN 'designer' THEN 'DesignerEnrollment' \
           WHEN 'observer' THEN 'ObserverEnrollment' \
           ELSE 'StudentEnrollment' END)"
    )
}

/// Canvas `Submission.needs_grading_conditions`
/// (`app/models/submission.rb:399-409`).
///
/// The port's `submissions.grade_matches_current_submission` column exists
/// (`migration/crates/star-db/migrations/0231_canvas_authored_column_parity.sql:467`)
/// but nothing writes it, so that arm of the condition is inert and the rule
/// reduces to "ungraded, not excused, and not deleted" -- which is what
/// Canvas' recorded answer carries.
const NEEDS_GRADING_CONDITIONS: &str = "s.submission_type IS NOT NULL \
    AND (s.excused = false OR s.excused IS NULL) \
    AND (s.workflow_state = 'pending_review' \
      OR (s.workflow_state IN ('submitted', 'graded') \
        AND (s.score IS NULL OR s.grade_matches_current_submission = 'f')))";

/// GET /users/self/todo — Canvas todo list: assignments the caller can grade
/// (teacher enrollments with ungraded submissions) followed by assignments
/// they still need to submit (student enrollments, due between four weeks ago
/// and one week from now, with no submission from the caller).
#[allow(dead_code)]
async fn self_todo(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<TodoItem>>, ApiError> {
    // Canvas `todo_items` (`app/controllers/users_controller.rb:961-993`) lists
    // the assignments that need grading, and each item carries the count from
    // `Assignments::NeedsGradingCountQuery` (`lib/api/v1/todo_item.rb:55`).
    //
    // That count is the number of DISTINCT STUDENTS whose submission needs
    // grading (`count_by_assignment`,
    // `app/models/assignments/needs_grading_count_query.rb:415-421`), over the
    // scope of `submissions_scope` (same file, `:477-488`):
    //
    // * the submission's author must be enrolled in the course **as a
    //   student** -- `e.type IN ('StudentEnrollment', 'StudentViewEnrollment')`
    //   and active (`Enrollment.active_student_conditions`,
    //   `app/models/enrollment.rb:177-179`); and
    // * the submission must meet `Submission.needs_grading_conditions`
    //   (`app/models/submission.rb:399-409`).
    //
    // The ignore is **not** applied to that count: Canvas applies it to the
    // list of items (`Assignment.not_ignored_by`,
    // `app/models/abstract_assignment.rb:3486-3491`, reached through
    // `objects_needing`, `app/models/user_learning_object_scopes.rb:186-187`),
    // and to the count of the whole list
    // (`User#submissions_needing_grading_count`,
    // `app/models/user_learning_object_scopes.rb:435-440`) -- never to the
    // per-assignment count.
    let grader_type = canvas_enrollment_type("te");
    let student_type = canvas_enrollment_type("se");
    let grading: Vec<TodoRow> = sqlx::query_as(&format!(
        r#"
        SELECT a.id,
               a.course_id,
               a.title,
               a.description,
               a.points_possible,
               a.due_at,
               a.created_at,
               a.updated_at,
               c.name AS course_name,
               c.course_code,
               COUNT(DISTINCT s.user_id) AS needs_grading_count
        FROM assignments a
        JOIN courses c ON c.id = a.course_id
        JOIN enrollments te
          ON te.course_id = a.course_id
         AND te.user_id = $1
         AND {grader_type} IN ('TeacherEnrollment', 'TaEnrollment')
         AND te.workflow_state = 'active'
        JOIN submissions s
          ON s.assignment_id = a.id
         AND s.workflow_state <> 'deleted'
         AND {NEEDS_GRADING_CONDITIONS}
        JOIN enrollments se
          ON se.user_id = s.user_id
         AND se.course_id = a.course_id
         AND {student_type} IN ('StudentEnrollment', 'StudentViewEnrollment')
         AND se.workflow_state = 'active'
        WHERE NOT EXISTS (
            SELECT 1 FROM todo_ignores ig
             WHERE ig.user_id = $1
               AND ig.asset_type = 'assignment'
               AND ig.asset_id = a.id
               AND ig.purpose = 'grading')
        GROUP BY a.id, c.name, c.course_code
        ORDER BY a.due_at ASC NULLS LAST, a.id
        "#,
    ))
    .bind(auth.id)
    .fetch_all(&state.db)
    .await
    .map_err(ApiError::from)?;

    let submitting: Vec<TodoRow> = sqlx::query_as(
        r#"
        SELECT a.id,
               a.course_id,
               a.title,
               a.description,
               a.points_possible,
               a.due_at,
               a.created_at,
               a.updated_at,
               c.name AS course_name,
               c.course_code,
               NULL::BIGINT AS needs_grading_count
        FROM assignments a
        JOIN courses c ON c.id = a.course_id
        JOIN enrollments e
          ON e.course_id = a.course_id
         AND e.user_id = $1
         AND e.role = 'student'
        WHERE a.due_at IS NOT NULL
          AND a.due_at >= now() - interval '4 weeks'
          AND a.due_at <= now() + interval '1 week'
          AND NOT EXISTS (
              SELECT 1 FROM submissions s
              WHERE s.assignment_id = a.id AND s.user_id = $1
          )
        ORDER BY a.due_at ASC, a.id
        "#,
    )
    .bind(auth.id)
    .fetch_all(&state.db)
    .await
    .map_err(ApiError::from)?;

    let items = grading
        .into_iter()
        .map(|row| row.into_item("grading"))
        .chain(
            submitting
                .into_iter()
                .map(|row| row.into_item("submitting")),
        )
        .collect();

    Ok(Json(items))
}

/// POST /users/{userId}/files — record user-context file metadata (Canvas
/// attachment preflight, metadata only: no binary upload). The user themself
/// or an admin may add files; Canvas responds 200 with the attachment JSON.
async fn create_user_file(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(raw_user_id): Path<String>,
    ApiJson(payload): ApiJson<CreateUserFileRequest>,
) -> Result<Json<UserFileResponse>, ApiError> {
    let user_id = authorize_user_self_only(&state, &auth, &raw_user_id).await?;

    // Canvas names the upload `name`; `filename` is the alias used by the rest
    // of this API.
    let filename = payload
        .filename
        .or(payload.name)
        .map(|name| name.trim().to_string())
        .unwrap_or_default();
    if filename.is_empty() {
        return Err(ApiError::Validation("filename is required".into()));
    }

    let display_name = payload
        .display_name
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| filename.clone());
    let content_type = payload
        .content_type
        .unwrap_or_else(|| "application/octet-stream".into());
    let size = payload.size.unwrap_or(0).max(0);

    let (folder, folder_id) = if let Some(folder_id) = payload.folder_id {
        let found: Option<(String, String, i64)> = sqlx::query_as(
            "SELECT full_name, context_type, context_id FROM folders \
             WHERE id = $1 AND workflow_state <> 'deleted'",
        )
        .bind(folder_id)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)?;
        let (full_name, context_type, context_id) = found.ok_or(ApiError::NotFound)?;
        if context_type != "User" || context_id != user_id {
            return Err(ApiError::Validation(
                "folder does not belong to this user".into(),
            ));
        }
        (full_name, Some(folder_id))
    } else {
        (payload.folder.unwrap_or_else(|| "unfiled".into()), None)
    };

    let file: UserFileResponse = sqlx::query_as(
        r#"
        INSERT INTO user_files
            (user_id, filename, display_name, content_type, size, folder, folder_id)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id,
                  user_id,
                  folder,
                  folder_id,
                  filename,
                  display_name,
                  content_type,
                  size,
                  created_at,
                  updated_at
        "#,
    )
    .bind(user_id)
    .bind(&filename)
    .bind(&display_name)
    .bind(&content_type)
    .bind(size)
    .bind(&folder)
    .bind(folder_id)
    .fetch_one(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok(Json(file))
}

/// POST /accounts/{accountId}/users — Canvas users#create. Account admins (or
/// site admins) create a user with a pseudonym (login email) and optional
/// password. Duplicate logins and missing required fields are 400s.
async fn create_account_user(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(account_id): Path<i64>,
    ApiJson(payload): ApiJson<CreateAccountUserRequest>,
) -> Result<Json<UserResponse>, ApiError> {
    let account: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)?;
    account.ok_or(ApiError::NotFound)?;

    let role = get_user_role(&state.db, auth.id)
        .await?
        .unwrap_or_else(|| "student".to_string());
    if !is_admin(&role) {
        let account_admin: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM account_users \
             WHERE account_id = $1 AND user_id = $2 AND role = 'admin'",
        )
        .bind(account_id)
        .bind(auth.id)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)?;
        if account_admin.is_none() {
            return Err(ApiError::Forbidden);
        }
    }

    let name = payload
        .user
        .name
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    let email = payload
        .pseudonym
        .unique_id
        .as_deref()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty());

    // Canvas validates the pseudonym before it validates the user
    // (`app/controllers/users_controller.rb:3414`), and a pseudonym that does
    // not validate also invalidates the user's `pseudonyms` association.
    let unique_id_errors = validate_unique_id(email.as_deref());
    if !unique_id_errors.is_empty() {
        let mut user_errors: BTreeMap<String, Vec<ReporterError>> = BTreeMap::new();
        user_errors.insert(
            "pseudonyms".into(),
            vec![ReporterError {
                attribute: Some("pseudonyms".into()),
                message: "is invalid".into(),
                kind: "invalid".into(),
            }],
        );
        let mut pseudonym_errors: BTreeMap<String, Vec<ReporterError>> = BTreeMap::new();
        pseudonym_errors.insert("unique_id".into(), unique_id_errors);
        return Err(create_user_failure(user_errors, pseudonym_errors));
    }

    let Some(email) = email else {
        // `validate_unique_id` has already reported the missing value, so this
        // arm is unreachable; keep the function total for the type checker.
        return Err(ApiError::canvas_message(
            StatusCode::BAD_REQUEST,
            "pseudonym[unique_id] is required",
        ));
    };

    let taken: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM users WHERE email = $1")
        .bind(&email)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)?;
    if taken.is_some() {
        // Canvas' `verify_unique_id` (`app/models/pseudonym.rb:440-444`).
        let mut user_errors: BTreeMap<String, Vec<ReporterError>> = BTreeMap::new();
        user_errors.insert(
            "pseudonyms".into(),
            vec![ReporterError {
                attribute: Some("pseudonyms".into()),
                message: "is invalid".into(),
                kind: "invalid".into(),
            }],
        );
        let mut pseudonym_errors: BTreeMap<String, Vec<ReporterError>> = BTreeMap::new();
        pseudonym_errors.insert(
            "unique_id".into(),
            vec![ReporterError {
                attribute: Some("unique_id".into()),
                message: "ID already in use for this account and authentication provider".into(),
                kind: "taken".into(),
            }],
        );
        return Err(create_user_failure(user_errors, pseudonym_errors));
    }

    // Canvas falls back to the login id when the request carries no name
    // (`app/controllers/users_controller.rb:3333`).
    let name = name.unwrap_or_else(|| email.clone());
    let sortable_name = match payload.user.sortable_name {
        Some(sortable_name) => sortable_name,
        None => match name.rsplit_once(' ') {
            Some((first, last)) => format!("{last}, {first}"),
            None => name.clone(),
        },
    };
    let password = payload
        .password
        .unwrap_or_else(|| SaltString::generate(&mut OsRng).as_str().to_string());
    let hash = hash_password(&password).map_err(ApiError::BadRequest)?;
    // Canvas derives the two name parts from the sortable name
    // (app/models/user.rb:1014 and :1018) and falls back to the name for the
    // short name (app/models/user.rb:1213).
    let (first_name, last_name) = user_name_parts(&sortable_name);

    let user: UserResponse = sqlx::query_as(
        r#"
        INSERT INTO users (name, sortable_name, short_name, first_name, last_name,
                           email, password_hash, role)
        VALUES ($1, $2, $1, $3, $4, $5, $6, 'student')
        RETURNING id, name, sortable_name, email, role, created_at
        "#,
    )
    .bind(&name)
    .bind(&sortable_name)
    .bind(&first_name)
    .bind(&last_name)
    .bind(&email)
    .bind(&hash)
    .fetch_one(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok(Json(user))
}

/// A synthetic id for the `error_report_id` Canvas puts on its generic 500.
///
/// Canvas' id is the row it wrote to `error_reports`
/// (`app/controllers/application_controller.rb:2284-2286`). The port does not
/// keep that table, and the recorded answers wildcard the value anyway, so the
/// port answers with a number of its own.
fn error_report_id() -> String {
    Utc::now().timestamp().to_string()
}

/// GET /users/{userId}/colors — Canvas `{custom_colors: {asset_string: hex}}`.
async fn get_custom_colors(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(raw_user_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let user_id = authorize_user_read(&state, &auth, &raw_user_id).await?;
    let colors = load_custom_colors(&state.db, user_id).await?;
    Ok(Json(serde_json::json!({ "custom_colors": colors })))
}

/// GET /users/{userId}/colors/{context} — Canvas `{hexcode}`; an unset asset
/// string is 404 ("Asset does not have an associated color.").
async fn get_custom_color(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((raw_user_id, context)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let user_id = authorize_user_read(&state, &auth, &raw_user_id).await?;
    let color: Option<(String,)> =
        sqlx::query_as("SELECT color FROM user_colors WHERE user_id = $1 AND context = $2")
            .bind(user_id)
            .bind(&context)
            .fetch_optional(&state.db)
            .await
            .map_err(ApiError::from)?;
    let (hexcode,) = color.ok_or(ApiError::NotFound)?;
    Ok(Json(serde_json::json!({ "hexcode": hexcode })))
}

/// PUT /users/{userId}/colors/{context} — validates the asset string (404 when
/// the context does not exist) and the hexcode (400), then upserts the color.
async fn set_custom_color(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((raw_user_id, context)): Path<(String, String)>,
    ApiJson(payload): ApiJson<SetCustomColorRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let user_id = authorize_user_manage(&state, &auth, &raw_user_id).await?;
    if !asset_exists(&state.db, &context).await? {
        return Err(ApiError::NotFound);
    }
    let hexcode = payload
        .hexcode
        .as_deref()
        .and_then(normalize_hexcode)
        .ok_or_else(|| ApiError::BadRequest("Invalid Hexcode Provided".into()))?;

    sqlx::query(
        r#"
        INSERT INTO user_colors (user_id, context, color)
        VALUES ($1, $2, $3)
        ON CONFLICT (user_id, context) DO UPDATE
        SET color = EXCLUDED.color, updated_at = now()
        "#,
    )
    .bind(user_id)
    .bind(&context)
    .bind(&hexcode)
    .execute(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok(Json(serde_json::json!({ "hexcode": hexcode })))
}

/// GET /users/{userId}/dashboard_positions — Canvas
/// `{dashboard_positions: {asset_string: position}}`.
async fn get_dashboard_positions(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(raw_user_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let user_id = authorize_user_read(&state, &auth, &raw_user_id).await?;
    let positions = load_dashboard_positions(&state.db, user_id).await?;
    Ok(Json(
        serde_json::json!({ "dashboard_positions": positions }),
    ))
}

/// PUT /users/{userId}/dashboard_positions — merges the submitted positions.
/// Unknown assets are 404; non-numeric or abs(position) > 1000 values are 400.
async fn set_dashboard_positions(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(raw_user_id): Path<String>,
    ApiJson(payload): ApiJson<UpdateDashboardPositionsRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let user_id = authorize_user_manage(&state, &auth, &raw_user_id).await?;

    // Canvas reads `params[:dashboard_positions]` and calls `.each` on it
    // (`app/controllers/users_controller.rb:2152`). An absent parameter is
    // `nil`, the call raises, and Canvas answers the 500 below.
    let Some(positions) = payload.dashboard_positions.as_ref() else {
        return Err(ApiError::canvas_internal_error_with_report(
            error_report_id(),
        ));
    };

    for (asset_string, value) in positions {
        if !asset_exists(&state.db, asset_string).await? {
            return Err(ApiError::NotFound);
        }
        let position = parse_dashboard_position(value)
            .ok_or_else(|| ApiError::BadRequest("Invalid position provided".into()))?;
        if position.abs() > 1_000 {
            return Err(ApiError::BadRequest(format!(
                "Position {position} is too high. Your dashboard cards can probably be sorted with numbers 1-5, you could even use a 0."
            )));
        }
        let course_id = asset_string
            .strip_prefix("course_")
            .and_then(|id| id.parse::<i64>().ok())
            .ok_or(ApiError::NotFound)?;
        sqlx::query(
            r#"
            INSERT INTO dashboard_positions (user_id, course_id, position)
            VALUES ($1, $2, $3)
            ON CONFLICT (user_id, course_id) DO UPDATE
            SET position = EXCLUDED.position, updated_at = now()
            "#,
        )
        .bind(user_id)
        .bind(course_id)
        .bind(position as i32)
        .execute(&state.db)
        .await
        .map_err(ApiError::from)?;
    }

    let positions = load_dashboard_positions(&state.db, user_id).await?;
    Ok(Json(
        serde_json::json!({ "dashboard_positions": positions }),
    ))
}

/// Whether the actor may terminate the target user's sessions.
///
/// Canvas `users#terminate_sessions` (`app/controllers/users_controller.rb:2439`)
/// runs `authorized_action(user, @current_user, :terminate_sessions)`, which
/// resolves through the *User* policy (`app/models/user.rb:1529`):
///
/// ```ruby
/// given { |user| check_accounts_right?(user, :manage_user_logins) }
/// can %i[read read_reports read_profile api_show_user terminate_sessions read_files]
/// ```
///
/// `terminate_sessions` is deliberately **not** in the `given { |user| user == self }`
/// block, so acting on yourself is not enough.
///
/// `check_accounts_right?` looks at the accounts the *target* belongs to
/// (`app/models/user.rb:1417-1432`), and those are the target's
/// `associated_accounts` (`app/models/user.rb:153`) — the accounts of the
/// courses the target is enrolled in, not only the ones with an
/// `account_users` row. `users_api::user_account_ids` walks both.
///
/// star-lms has no per-right account permission table, so
/// `manage_user_logins` is stood in by the account-admin row, the same
/// stand-in `users_api::grants_manage_user_logins` already uses for `:read`
/// and `:api_show_user`. The `account_only: :root` note on the permission
/// (`config/initializers/permissions_registry.rb:500-504`) restricts which
/// account a *role override* may hand it out at
/// (`app/models/role_override.rb:136`, `:360-362`); the built-in AccountAdmin
/// role holds it outright.
async fn can_terminate_sessions(
    pool: &PgPool,
    auth: &AuthUser,
    target_id: i64,
) -> Result<bool, ApiError> {
    // Canvas does not let a user terminate their own sessions.
    if target_id == auth.id {
        return Ok(false);
    }
    for account_id in crate::users_api::user_account_ids(pool, target_id).await? {
        if crate::users_api::grants_manage_user_logins(pool, auth, account_id).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// DELETE /users/{userId}/sessions — Canvas users#terminate_sessions: stamps
/// `last_logged_out` and expires every active access token for the user.
async fn terminate_sessions(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(raw_user_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let user_id = resolve_path_user(&raw_user_id, auth.id)?;
    ensure_user_exists(&state.db, user_id).await?;
    if !can_terminate_sessions(&state.db, &auth, user_id).await? {
        return Err(ApiError::Forbidden);
    }

    sqlx::query("UPDATE users SET last_logged_out = now(), updated_at = now() WHERE id = $1")
        .bind(user_id)
        .execute(&state.db)
        .await
        .map_err(ApiError::from)?;
    sqlx::query(
        "UPDATE access_tokens \
         SET updated_at = now(), permanent_expires_at = now() \
         WHERE user_id = $1 AND workflow_state = 'active'",
    )
    .bind(user_id)
    .execute(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok(Json(
        serde_json::json!({ "message": "All sessions terminated" }),
    ))
}

// --------------------------------------------------------------------------
// Todo item count / missing + graded submissions / activity stream handlers
// --------------------------------------------------------------------------

/// GET /users/self/todo_item_count — Canvas UsersController#todo_item_count.
///
/// Canvas renders `{needs_grading_count:, assignments_needing_submitting:}`:
/// - `submissions_needing_grading_count`: submissions in the user's teacher/TA
///   courses that have been submitted but not graded yet, minus items hidden
///   via an `Ignore` row with purpose `grading`.
/// - `assignments_needing_submitting`: assignments in the user's active
///   student courses due in [4 weeks ago, 1 week from now] the user has not
///   submitted (with `include[]=ungraded_quizzes` the same count for
///   ungraded quizzes; the schema keeps quiz points in `quiz_submissions`,
///   so quizzes without a `quiz_submissions` row are counted the same way).
///
/// Simplifications documented against Canvas:
/// - Canvas caps the count at the first 100 todo items; no cap here (COUNT is
///   cheap on this schema).
/// - Canvas' `needs_grading` condition also counts resubmissions where
///   `grade_matches_current_submission` is false; this schema has no such
///   column, so a submission with a score never needs grading.
/// - `todo_ignores` is applied to both counts like Canvas' `Ignore` model.
async fn todo_item_count(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<SettingsQuery>,
) -> Result<Json<TodoItemCount>, ApiError> {
    let include_ungraded_quizzes = params.wants("ungraded_quizzes");

    // Canvas `todo_item_count` (`app/controllers/users_controller.rb:1074-1083`)
    // counts `User#submissions_needing_grading_count`
    // (`app/models/user_learning_object_scopes.rb:420-441`):
    //
    // * the submissions that need grading -- `Submission.active`
    //   (`app/models/submission.rb:218`) and the `needs_grading` scope
    //   (`:455-463`), which joins the **author's** enrollment and requires
    //   it to be an active student
    //   (`Enrollment.active_student_conditions`,
    //   `app/models/enrollment.rb:177-179`);
    // * the caller grading them -- an active `TeacherEnrollment` or
    //   `TaEnrollment` in the course (`:432`); and
    // * the assignments published (`:431`, `Assignment.published`,
    //   `app/models/abstract_assignment.rb:3526`).
    //
    // The ignore **is** applied to this count
    // (`app/models/user_learning_object_scopes.rb:435-440`).
    //
    // The count is of DISTINCT submissions: the `needs_grading` scope is
    // `distinct` (`app/models/submission.rb:462`), so the enrollment joins
    // cannot multiply it.
    let grader_type = canvas_enrollment_type("te");
    let student_type = canvas_enrollment_type("se");
    let grading: i64 = sqlx::query_scalar(&format!(
        r#"
        SELECT COUNT(DISTINCT s.id)
        FROM submissions s
        JOIN assignments a ON a.id = s.assignment_id
        JOIN enrollments te
          ON te.course_id = a.course_id
         AND te.user_id = $1
         AND {grader_type} IN ('TeacherEnrollment', 'TaEnrollment')
         AND te.workflow_state = 'active'
        JOIN enrollments se
          ON se.user_id = s.user_id
         AND se.course_id = a.course_id
         AND {student_type} IN ('StudentEnrollment', 'StudentViewEnrollment')
         AND se.workflow_state = 'active'
        WHERE a.workflow_state = 'published'
          AND s.workflow_state <> 'deleted'
          AND {NEEDS_GRADING_CONDITIONS}
          AND NOT EXISTS (
              SELECT 1 FROM todo_ignores ig
               WHERE ig.user_id = $1
                 AND ig.asset_type = 'assignment'
                 AND ig.asset_id = s.assignment_id
                 AND ig.purpose = 'grading')
        "#,
    ))
    .bind(auth.id)
    .fetch_one(&state.db)
    .await
    .map_err(ApiError::from)?;

    // Canvas assignments_needing_submitting (schema has no
    // assignments.submission_types so the not_graded/wiki_page/none exclusion
    // cannot be expressed; "submitted" means a submission row whose body or
    // submission_type is set, mirroring Canvas' workflow_state <> 'deleted'
    // plus (submission_type IS NOT NULL OR excused) rule).
    let submitting: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM assignments a
        JOIN courses c ON c.id = a.course_id
        WHERE EXISTS (
              SELECT 1 FROM enrollments e
               WHERE e.course_id = a.course_id
                 AND e.user_id = $1
                 AND e.role = 'student'
                 AND e.workflow_state = 'active')
          AND a.due_at IS NOT NULL
          AND a.due_at >= now() - interval '4 weeks'
          AND a.due_at <= now() + interval '1 week'
          AND NOT EXISTS (
              SELECT 1 FROM submissions s
               WHERE s.assignment_id = a.id
                 AND s.user_id = $1
                 AND (s.body IS NOT NULL OR s.submission_type IS NOT NULL OR s.excused))
          AND NOT EXISTS (
              SELECT 1 FROM todo_ignores ig
               WHERE ig.user_id = $1
                 AND ig.asset_type = 'assignment'
                 AND ig.asset_id = a.id
                 AND ig.purpose = 'submitting')
        "#,
    )
    .bind(auth.id)
    .fetch_one(&state.db)
    .await
    .map_err(ApiError::from)?;

    let quizzes: i64 = if include_ungraded_quizzes {
        sqlx::query_scalar(
            r#"
            SELECT COUNT(*)
            FROM quizzes q
            JOIN courses c ON c.id = q.course_id
            WHERE EXISTS (
                  SELECT 1 FROM enrollments e
                   WHERE e.course_id = q.course_id
                     AND e.user_id = $1
                     AND e.role = 'student'
                     AND e.workflow_state = 'active')
              AND q.published
              AND q.quiz_type IN ('assignment', 'graded_survey')
              AND NOT EXISTS (
                  SELECT 1 FROM quiz_submissions qs
                   WHERE qs.quiz_id = q.id AND qs.user_id = $1)
              AND NOT EXISTS (
                  SELECT 1 FROM todo_ignores ig
                   WHERE ig.user_id = $1
                     AND ig.asset_type = 'quiz'
                     AND ig.asset_id = q.id
                     AND ig.purpose = 'submitting')
            "#,
        )
        .bind(auth.id)
        .fetch_one(&state.db)
        .await
        .map_err(ApiError::from)?
    } else {
        0
    };

    Ok(Json(TodoItemCount {
        needs_grading_count: grading,
        assignments_needing_submitting: submitting + quizzes,
    }))
}

/// GET /users/{userId}/missing_submissions — Canvas
/// UsersController#missing_submissions.
///
/// Canvas resolves the user (`api_find(User, ...)`), then authorizes
/// `:read` on the user — the caller themself or an admin (observers are the
/// third path, via `observed_user_id`; this schema has no observer
/// enrollments, so that branch is omitted). It then returns the assignments
/// in the user's participating-student courses that have no submission from
/// the user (Canvas `Submission.active.missing`, effectively "no submission
/// row for a published assignment"), ordered by due date.
///
/// Simplifications documented against Canvas:
/// - The schema has no `assignments.published` / `submission_types` /
///   `lock_at` columns, so the published, expecting-submission, not-locked
///   and `filter[]=submittable` conditions cannot be expressed and are
///   omitted (the star-dashboard todo route makes the same trade-off).
/// - `course_ids[]` and `include[]=course` are not supported; the response
///   is the plain assignment list, paginated like Canvas (LIMIT/OFFSET).
async fn missing_submissions(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(raw_user_id): Path<String>,
    Query(pag): Query<Pagination>,
) -> Result<Json<Vec<TodoAssignment>>, ApiError> {
    let user_id = authorize_missing_submissions(&state, &auth, &raw_user_id).await?;
    let (_page, per_page, offset) = pagination_values(pag.page, pag.per_page);

    let rows: Vec<TodoAssignment> = sqlx::query_as(
        r#"
        SELECT a.id,
               a.course_id,
               a.title,
               a.description,
               a.points_possible::float8 AS points_possible,
               a.due_at,
               a.created_at,
               a.updated_at
        FROM assignments a
        JOIN courses c ON c.id = a.course_id
        WHERE EXISTS (
              SELECT 1 FROM enrollments e
               WHERE e.course_id = a.course_id
                 AND e.user_id = $1
                 AND e.role = 'student'
                 AND e.workflow_state = 'active')
          AND NOT EXISTS (
              SELECT 1 FROM submissions s
               WHERE s.assignment_id = a.id
                 AND s.user_id = $1
                 AND (s.body IS NOT NULL OR s.submission_type IS NOT NULL OR s.excused))
        ORDER BY a.due_at NULLS LAST, a.id
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(user_id)
    .bind(per_page)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok(Json(rows))
}

/// Canvas missing_submissions permission: `self` (or the caller's numeric id)
/// resolves to the caller; another user requires the admin role. The user
/// must exist (404 otherwise, including non-numeric ids).
async fn authorize_missing_submissions(
    state: &AppState,
    auth: &AuthUser,
    raw_user_id: &str,
) -> Result<i64, ApiError> {
    let user_id = resolve_path_user(raw_user_id, auth.id)?;
    // Canvas asks for `:read` on the resolved user
    // (`app/controllers/users_controller.rb:1192`), which is the same rule
    // the settings and colours endpoints use -- not the `:read_grades` rule
    // of `graded_submissions`.
    if !crate::users_api::can_read_user(&state.db, auth, user_id).await? {
        return Err(ApiError::Forbidden);
    }
    ensure_user_exists(&state.db, user_id).await?;
    Ok(user_id)
}

/// GET /users/{id}/graded_submissions — Canvas
/// UsersController#user_graded_submissions.
///
/// Canvas authorizes `read_grades` on the resolved user; see
/// `can_read_grades` for the rule.
///
/// Simplifications documented against Canvas:
/// - Canvas orders by `graded_at` DESC via a BookmarkedCollection; this
///   orders by `graded_at DESC NULLS LAST, id DESC` with LIMIT/OFFSET
///   pagination.
/// - `only_current_enrollments` and `only_published_assignments` are not
///   supported (no assignments.published column; enrollments in this schema
///   are active by construction).
/// - Canvas' `graded` scope also includes excused submissions; those have no
///   score here, so the `score IS NOT NULL` predicate matches the documented
///   "submissions with a score" shape.
async fn graded_submissions(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(user_id): Path<i64>,
    Query(pag): Query<Pagination>,
) -> Result<Json<Vec<GradedSubmission>>, ApiError> {
    // Canvas order: authorize (read_grades) first — a caller without the
    // right is 403 even for a missing id — then resolve the user (404 when
    // missing). See `can_read_grades` for the rule.
    if !can_read_grades(&state.db, &auth, user_id).await? {
        return Err(ApiError::Forbidden);
    }
    ensure_user_exists(&state.db, user_id).await?;
    let (_page, per_page, offset) = pagination_values(pag.page, pag.per_page);

    let rows: Vec<GradedSubmissionRow> = sqlx::query_as(
        r#"
        SELECT s.id,
               s.assignment_id,
               s.user_id,
               s.attempt,
               s.body,
               s.score::float8::text AS grade,
               s.score::float8 AS score,
               s.submitted_at,
               s.graded_at,
               s.grader_id,
               s.submission_type,
               s.workflow_state,
               a.course_id AS assignment_course_id,
               a.title AS assignment_title,
               a.description AS assignment_description,
               a.points_possible::float8 AS assignment_points_possible,
               a.due_at AS assignment_due_at,
               a.created_at AS assignment_created_at,
               a.updated_at AS assignment_updated_at
        FROM submissions s
        JOIN assignments a ON a.id = s.assignment_id
        WHERE s.user_id = $1
          AND s.score IS NOT NULL
        ORDER BY s.graded_at DESC NULLS LAST, s.id DESC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(user_id)
    .bind(per_page)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(ApiError::from)?;

    // The submission URL carries the assignment's course id, already present
    // on each joined row.
    Ok(Json(
        rows.into_iter()
            .map(|row| {
                let course_id = row.assignment_course_id;
                row.into_submission(course_id)
            })
            .collect(),
    ))
}

/// GET /users/self/activity_stream — Canvas UsersController#activity_stream.
///
/// Canvas aggregates StreamItemInstances across every context the user
/// participates in. This implementation reads the `stream_items` table
/// (migration 0106): rows are appended by the API itself (no background
/// dispatcher), so the stream reflects recorded activity rather than a
/// live query over discussions/conversations. `only_active_courses=true`
/// keeps only items whose context course has an active enrollment, matching
/// Canvas' option. Pagination follows Canvas (LIMIT/OFFSET).
async fn activity_stream(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<StreamQuery>,
) -> Result<Json<Vec<StreamItem>>, ApiError> {
    let (_page, per_page, offset) = pagination_values(params.page, params.per_page);
    let only_active_courses = params.only_active_courses.unwrap_or(false);

    let rows: Vec<StreamItem> = sqlx::query_as(
        r#"
        SELECT si.id,
               si.asset_string,
               si.item_type,
               si.context_code,
               si.title,
               si.created_at
        FROM stream_items si
        WHERE si.user_id = $1
          AND NOT si.hidden
          AND (NOT $2::boolean OR EXISTS (
               SELECT 1 FROM enrollments e
                WHERE e.user_id = $1
                  AND e.role = 'student'
                  AND e.workflow_state = 'active'
                  AND si.context_code = 'course_' || e.course_id))
        ORDER BY si.created_at DESC, si.id DESC
        LIMIT $3 OFFSET $4
        "#,
    )
    .bind(auth.id)
    .bind(only_active_courses)
    .bind(per_page)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok(Json(rows))
}

/// GET /users/self/activity_stream/summary — Canvas
/// UsersController#activity_stream_summary: one `{type, unread_count, count}`
/// entry per stream item type.
///
/// Simplification: Canvas tracks per-item read state
/// (ContentParticipation); this schema records no read state, so
/// `unread_count` is always 0 (Canvas emits the field with 0 for fully-read
/// types).
async fn activity_stream_summary(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<StreamItemSummary>>, ApiError> {
    let rows: Vec<StreamItemSummary> = sqlx::query_as(
        r#"
        SELECT si.item_type,
               0::bigint AS unread_count,
               COUNT(*) AS count
        FROM stream_items si
        WHERE si.user_id = $1
          AND NOT si.hidden
        GROUP BY si.item_type
        ORDER BY si.item_type
        "#,
    )
    .bind(auth.id)
    .fetch_all(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok(Json(rows))
}

/// DELETE /users/self/activity_stream/{id} — Canvas
/// UsersController#ignore_stream_item: hide one stream item. Canvas always
/// renders `{"hidden": true}`, even when the id does not belong to the user
/// (the update simply matches no rows).
async fn ignore_stream_item(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(item_id): Path<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    sqlx::query(
        "UPDATE stream_items SET hidden = TRUE, updated_at = now() \
                 WHERE user_id = $1 AND id = $2",
    )
    .bind(auth.id)
    .bind(item_id)
    .execute(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok(Json(serde_json::json!({ "hidden": true })))
}

/// DELETE /users/self/activity_stream — Canvas
/// UsersController#ignore_all_stream_items: hide every stream item.
async fn ignore_all_stream_items(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    sqlx::query(
        "UPDATE stream_items SET hidden = TRUE, updated_at = now() \
                 WHERE user_id = $1 AND NOT hidden",
    )
    .bind(auth.id)
    .execute(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok(Json(serde_json::json!({ "hidden": true })))
}

/// DELETE /users/self/todo/{assetString}/{purpose} — Canvas
/// UsersController#ignore_item: record a todo ignore so the item stops
/// counting in todo_item_count. Canvas upserts an `Ignore` row keyed on
/// (user, asset, purpose) with a `permanent` flag (`permanent=1` hides the
/// item forever, otherwise until the item changes); this schema's
/// `todo_ignores` table carries the same columns. Canvas answers
/// `{"ignored": true}` on success and 400 when the purpose is unknown.
async fn ignore_todo_item(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((asset_string, purpose)): Path<(String, String)>,
    Query(params): Query<IgnoreQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !matches!(
        purpose.as_str(),
        "grading" | "submitting" | "reviewing" | "moderation"
    ) {
        // Canvas answers an unknown purpose with `{"ignored":false}` — not
        // with the generic `errors` array
        // (`app/controllers/users_controller.rb:1244-1246`).
        return Err(ApiError::canvas_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({ "ignored": false }),
        ));
    }
    let Some((asset_type, asset_id)) = split_asset_string(&asset_string) else {
        return Err(ApiError::NotFound);
    };
    if !asset_type_exists(&state.db, asset_type, asset_id).await? {
        return Err(ApiError::NotFound);
    }

    let permanent = params.permanent.as_deref() == Some("1");
    sqlx::query(
        r#"
        INSERT INTO todo_ignores (user_id, asset_type, asset_id, purpose, permanent)
        VALUES ($1, $2, $3, $4, $5)
        ON CONFLICT (user_id, asset_type, asset_id, purpose, permanent)
        DO UPDATE SET updated_at = now()
        "#,
    )
    .bind(auth.id)
    .bind(asset_type)
    .bind(asset_id)
    .bind(&purpose)
    .bind(permanent)
    .execute(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok(Json(serde_json::json!({ "ignored": true })))
}

/// Query params for the activity stream routes.
#[derive(Debug, Default, Deserialize)]
pub struct StreamQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
    /// Canvas `only_active_courses` for activity_stream / summary.
    #[serde(default, deserialize_with = "deserialize_optional_bool")]
    pub only_active_courses: Option<bool>,
}

/// Query params for DELETE /users/self/todo/{assetString}/{purpose}:
/// Canvas checks `params[:permanent] == "1"`.
#[derive(Debug, Default, Deserialize)]
pub struct IgnoreQuery {
    pub permanent: Option<String>,
}

/// Split a Canvas asset string `"<type>_<id>"` like
/// `Context.find_by_asset_string` would parse it.
fn split_asset_string(asset_string: &str) -> Option<(&str, i64)> {
    let (kind, id) = asset_string.split_once('_')?;
    let id = id.parse::<i64>().ok()?;
    Some((kind, id))
}

/// The asset types todo ignores address (Canvas' allowlist minus the ones
/// this schema has no table for: AssessmentRequest, SubAssignment,
/// PeerReviewSubAssignment).
async fn asset_type_exists(
    pool: &PgPool,
    asset_type: &str,
    asset_id: i64,
) -> Result<bool, ApiError> {
    let table = match asset_type {
        "assignment" => "assignments",
        "quiz" => "quizzes",
        _ => return Ok(false),
    };
    let row: Option<(i32,)> = sqlx::query_as(&format!("SELECT 1 FROM {table} WHERE id = $1"))
        .bind(asset_id)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::from)?;
    Ok(row.is_some())
}

// --------------------------------------------------------------------------
// Users controller tail: self registration, mobile sessions, pandata token,
// k5 dashboard, clear cache (issue #57, Group A).
// --------------------------------------------------------------------------

/// Request body for POST /accounts/{account_id}/self_registration. Canvas
/// wraps the fields (`user[name]`, `user[initial_enrollment_type]`,
/// `pseudonym[unique_id]`, `communication_channel[...]`) but the API also
/// accepts the flattened `unique_id` form used by the mobile
/// self-registration screen.
#[derive(Debug, Default, Deserialize)]
pub struct SelfRegistrationRequest {
    #[serde(default)]
    pub user: SelfRegistrationUserFields,
    #[serde(default)]
    pub pseudonym: AccountPseudonym,
    /// Flattened fallback for `pseudonym[unique_id]`.
    pub unique_id: Option<String>,
    pub password: Option<String>,
}

/// `user[...]` fields for self registration. `initial_enrollment_type`
/// (e.g. "observer") participates in the
/// `self_registration_allowed_for?` check.
#[derive(Debug, Default, Deserialize)]
pub struct SelfRegistrationUserFields {
    pub name: Option<String>,
    pub sortable_name: Option<String>,
    pub initial_enrollment_type: Option<String>,
}

/// Canvas `Account#self_registration?` / `#self_registration_allowed_for?`
/// (app/models/account.rb): the root account's active `canvas` auth provider
/// must have `jit_provisioning` on, and `self_registration_type` (Canvas
/// column `auth_filter`) must be `"all"` or match the requested enrollment
/// type. star-lms keeps provider config in the `settings` JSONB (migration
/// 0103) — `jit_provisioning` / `auth_filter` keys — which is the documented
/// mapping for the Canvas columns of the same name.
async fn self_registration_allowed(
    pool: &PgPool,
    root_account_id: i64,
    initial_enrollment_type: Option<&str>,
) -> Result<bool, ApiError> {
    let row: Option<(serde_json::Value,)> = sqlx::query_as(
        r#"
        SELECT COALESCE(settings, '{}'::jsonb)
        FROM authentication_providers
        WHERE account_id = $1
          AND auth_type = 'canvas'
          AND workflow_state = 'active'
        ORDER BY position NULLS LAST, id
        LIMIT 1
        "#,
    )
    .bind(root_account_id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;
    let Some((settings,)) = row else {
        return Ok(false);
    };
    let enabled = settings
        .get("jit_provisioning")
        .and_then(canvas_boolean)
        .unwrap_or(false);
    if !enabled {
        return Ok(false);
    }
    let reg_type = settings
        .get("auth_filter")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    Ok(reg_type == "all" || Some(reg_type) == initial_enrollment_type.filter(|t| !t.is_empty()))
}

/// Resolve an account id to its root account. Unknown ids fall back to the
/// site root account, mirroring Canvas `require_self_registration`'s
/// `@context = @domain_root_account unless @context.is_a?(Account)`.
async fn root_account_id(pool: &PgPool, account_id: i64) -> Result<i64, ApiError> {
    let mut current = account_id;
    for _ in 0..16 {
        let row: Option<(Option<i64>,)> =
            sqlx::query_as("SELECT parent_account_id FROM accounts WHERE id = $1")
                .bind(current)
                .fetch_optional(pool)
                .await
                .map_err(ApiError::from)?;
        match row {
            None => {
                // Unknown id: Canvas substitutes the domain root account.
                let root: Option<(i64,)> = sqlx::query_as(
                    "SELECT id FROM accounts WHERE parent_account_id IS NULL ORDER BY id LIMIT 1",
                )
                .fetch_optional(pool)
                .await
                .map_err(ApiError::from)?;
                return Ok(root.map(|(root_id,)| root_id).unwrap_or(current));
            }
            Some((Some(parent),)) if parent != current => current = parent,
            Some(_) => return Ok(current),
        }
    }
    Ok(current)
}

/// POST /accounts/{account_id}/self_registration — Canvas
/// UsersController#create_self_registered_user (delegates to create_user).
///
/// `require_self_registration` (users_controller.rb) runs first: the root
/// account must allow self registration for the requested
/// `user[initial_enrollment_type]`, otherwise 403
/// `{"error": "Self registration has not been enabled for this account"}`.
/// The anonymous path then mirrors the admin create: name defaults to the
/// unique_id, `pre_registered` workflow is simplified to a directly usable
/// account (this schema has no email-confirmation loop), and the response is
/// the Canvas user JSON.
async fn create_self_registered_user(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    ApiJson(payload): ApiJson<SelfRegistrationRequest>,
) -> Result<Json<UserResponse>, ApiError> {
    let root = root_account_id(&state.db, account_id).await?;
    if !self_registration_allowed(
        &state.db,
        root,
        payload.user.initial_enrollment_type.as_deref(),
    )
    .await?
    {
        // Canvas renders an empty JSON object for this refusal
        // (app/controllers/users_controller.rb:3101).
        return Err(ApiError::canvas_json(
            StatusCode::FORBIDDEN,
            serde_json::json!({}),
        ));
    }

    // Canvas' require_self_registration falls back to the root account when
    // the id does not name an Account, so the gate above ran against the
    // root; the creation itself still needs a real account row.
    let account: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)?;
    account.ok_or(ApiError::NotFound)?;

    let email = payload
        .pseudonym
        .unique_id
        .or(payload.unique_id)
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .ok_or_else(|| ApiError::BadRequest("pseudonym[unique_id] is required".into()))?;

    let taken: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM users WHERE email = $1")
        .bind(&email)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)?;
    if taken.is_some() {
        return Err(ApiError::BadRequest("email has already been taken".into()));
    }

    let name = payload
        .user
        .name
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| email.clone());
    let sortable_name = payload
        .user
        .sortable_name
        .unwrap_or_else(|| match name.rsplit_once(' ') {
            Some((first, last)) => format!("{last}, {first}"),
            None => name.clone(),
        });
    let password = payload
        .password
        .unwrap_or_else(|| SaltString::generate(&mut OsRng).as_str().to_string());
    let hash = hash_password(&password).map_err(ApiError::BadRequest)?;
    // Canvas derives the two name parts from the sortable name
    // (app/models/user.rb:1014 and :1018) and falls back to the name for the
    // short name (app/models/user.rb:1213).
    let (first_name, last_name) = user_name_parts(&sortable_name);

    let user: UserResponse = sqlx::query_as(
        r#"
        INSERT INTO users (name, sortable_name, short_name, first_name, last_name,
                           email, password_hash, role)
        VALUES ($1, $2, $1, $3, $4, $5, $6, 'student')
        RETURNING id, name, sortable_name, email, role, created_at
        "#,
    )
    .bind(&name)
    .bind(&sortable_name)
    .bind(&first_name)
    .bind(&last_name)
    .bind(&email)
    .bind(&hash)
    .fetch_one(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok(Json(user))
}

/// DELETE /users/mobile_sessions — Canvas UsersController#expire_mobile_sessions
/// (no-id form: every user in the institution). `manage_user_logins` on the
/// root account; `skip_admins` keeps account admins' sessions.
///
/// Token invalidation is a documented no-op: Canvas scopes it to
/// `DeveloperKey.mobile_app_keys` (rows with a non-null sns_arn) and this
/// schema's developer_keys table (migration 0032) has no sns_arn, so the
/// matching key set — and therefore the affected token set — is empty.
async fn expire_mobile_sessions_all(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    expire_mobile_sessions_impl(&state, &auth).await
}

/// DELETE /users/{id}/mobile_sessions — per-user variant of the same action.
async fn expire_mobile_sessions(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(raw_user_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let user_id = resolve_path_user(&raw_user_id, auth.id)?;
    ensure_user_exists(&state.db, user_id).await?;
    expire_mobile_sessions_impl(&state, &auth).await
}

async fn expire_mobile_sessions_impl(
    state: &AppState,
    auth: &AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    // Canvas checks `manage_user_logins` on the root account (account 1).
    if !is_admin(&auth.role) {
        let admin: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM account_users WHERE account_id = 1 AND user_id = $1 AND role = 'admin'",
        )
        .bind(auth.id)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)?;
        if admin.is_none() {
            return Err(ApiError::Forbidden);
        }
    }
    Ok(Json(
        serde_json::json!({ "message": "All mobile sessions terminated" }),
    ))
}

/// POST /users/self/pandata_events_token — Canvas
/// UsersController#pandata_events_token.
///
/// Canvas runs two guards (`app/controllers/users_controller.rb:2946-2960`):
///
/// ```ruby
/// unless @access_token
///   return render json: { message: "Access token required" }, status: :bad_request
/// end
///
/// unless dk_ids.include?(@access_token.global_developer_key_id.to_s)
///   return render json: { message: "Developer key not authorized" }, status: :forbidden
/// end
/// ```
///
/// `dk_ids` is `Setting.get("pandata_events_token_allowed_developer_key_ids", "")`,
/// which is empty in a stock install, so every access token gets the 403 and
/// the allow-list is never the reason a caller is turned away.
///
/// The first guard asks whether the request carried an *access token* at all.
/// The port's API answers with one (`lib/authentication_methods.rb:144-177`),
/// and its own signed session token is the only other caller — a session is
/// not an access token, so it takes the 400.
async fn pandata_events_token(
    State(state): State<AppState>,
    _auth: AuthUser,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let Some(token) = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
    else {
        return Err(ApiError::Unauthorized);
    };

    if !caller_used_access_token(&state, token).await? {
        return Err(ApiError::canvas_message(
            StatusCode::BAD_REQUEST,
            "Access token required",
        ));
    }

    Err(ApiError::canvas_message(
        StatusCode::FORBIDDEN,
        "Developer key not authorized",
    ))
}

/// Whether the bearer token the request carried names an `access_tokens` row.
///
/// The port hashes the token the way `star_auth` does
/// (`crates/star-auth/src/access_token.rs:40-50`) and looks the digest up, the
/// same way `star_auth::access_token::authenticate` resolves the caller
/// (`crates/star-auth/src/access_token.rs:128-143`).
async fn caller_used_access_token(state: &AppState, token: &str) -> Result<bool, ApiError> {
    let hash = star_auth::hashed_token(token, &state.jwt_secret);
    // `SELECT 1` is an `int4` in PostgreSQL, so it decodes into an `i32`.
    let row: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM access_tokens WHERE crypted_token = $1 LIMIT 1")
            .bind(hash)
            .fetch_optional(&state.db)
            .await?;
    Ok(row.is_some())
}

/// POST /users/{id}/clear_cache — Canvas UsersController#clear_cache.
///
/// `manage_site_settings` on the root account; a missing user is 404 (the
/// `api_find` runs first), then `{"status": "ok"}`.
async fn clear_cache(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(raw_user_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let user_id = resolve_path_user(&raw_user_id, auth.id)?;
    ensure_user_exists(&state.db, user_id).await?;

    // Canvas: authorized_action(@domain_root_account, ..., :manage_site_settings)
    if !is_admin(&auth.role) {
        let admin: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM account_users WHERE account_id = 1 AND user_id = $1 AND role = 'admin'",
        )
        .bind(auth.id)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)?;
        if admin.is_none() {
            return Err(ApiError::Forbidden);
        }
    }
    Ok(Json(serde_json::json!({ "status": "ok" })))
}

/// GET /show_k5_dashboard — Canvas UsersController#show_k5_dashboard.
///
/// Returns `{show_k5_dashboard, use_classic_font}` from K5::UserService:
/// the caller is a k5 user when they have an enrollment or admin
/// association with any account listed in a root account's
/// `settings.k5_accounts` (Canvas `Account#settings`), and admins/teachers
/// may opt out via the `elementary_dashboard_disabled` preference
/// (user_settings). `use_classic_font` additionally requires an association
/// with a `k5_classic_font_accounts` entry.
async fn show_k5_dashboard(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    let k5_accounts = k5_setting_accounts(&state.db, "k5_accounts").await?;
    let classic_accounts = k5_setting_accounts(&state.db, "k5_classic_font_accounts").await?;

    // Only admins and teachers can opt out (K5::UserService::ROLES_THAT_CAN_DISABLE_K5).
    let can_disable = is_admin(&auth.role) || user_has_role(&state.db, auth.id, "teacher").await?;

    let associated = user_associated_with_accounts(&state.db, auth.id, &k5_accounts).await?;
    let k5 = if can_disable {
        let disabled: Option<(bool,)> = sqlx::query_as(
            "SELECT elementary_dashboard_disabled FROM user_settings WHERE user_id = $1",
        )
        .bind(auth.id)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)?;
        !disabled.map(|(disabled,)| disabled).unwrap_or(false) && associated
    } else {
        associated
    };

    let classic =
        k5 && user_associated_with_accounts(&state.db, auth.id, &classic_accounts).await?;

    Ok(Json(serde_json::json!({
        "show_k5_dashboard": k5,
        "use_classic_font": classic,
    })))
}

/// Collect the account ids listed under `settings.<key>` across root accounts
/// (Canvas K5::UserService#global_k5_account_ids reads the same setting).
async fn k5_setting_accounts(pool: &PgPool, key: &str) -> Result<Vec<i64>, ApiError> {
    let rows: Vec<(serde_json::Value,)> = sqlx::query_as(
        "SELECT COALESCE(settings, '{}'::jsonb) FROM accounts WHERE parent_account_id IS NULL",
    )
    .fetch_all(pool)
    .await
    .map_err(ApiError::from)?;
    let mut ids = Vec::new();
    for (settings,) in rows {
        if let Some(list) = settings.get(key).and_then(|v| v.as_array()) {
            ids.extend(list.iter().filter_map(|v| v.as_i64()));
        }
    }
    Ok(ids)
}

/// Canvas K5::UserService#user_has_association?: the user is enrolled in a
/// course whose account (or any k5 account in its chain, via
/// Account#multi_account_chain_ids) is in `account_ids`, or is an active
/// account admin of one of them.
async fn user_associated_with_accounts(
    pool: &PgPool,
    user_id: i64,
    account_ids: &[i64],
) -> Result<bool, ApiError> {
    if account_ids.is_empty() {
        return Ok(false);
    }
    let enrolled: Option<(i32,)> = sqlx::query_as(
        r#"
        WITH RECURSIVE chain AS (
            SELECT id, parent_account_id FROM accounts WHERE id = ANY($2)
            UNION ALL
            SELECT a.id, a.parent_account_id
            FROM accounts a
            JOIN chain ch ON a.parent_account_id = ch.id
        )
        SELECT 1
        FROM enrollments e
        JOIN courses c ON c.id = e.course_id
        WHERE e.user_id = $1
          AND e.workflow_state = 'active'
          AND c.account_id IN (SELECT id FROM chain)
        LIMIT 1
        "#,
    )
    .bind(user_id)
    .bind(account_ids)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;
    if enrolled.is_some() {
        return Ok(true);
    }
    let admin: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM account_users WHERE user_id = $1 AND account_id = ANY($2) LIMIT 1",
    )
    .bind(user_id)
    .bind(account_ids)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(admin.is_some())
}

/// Whether the user holds the given role in any enrollment.
async fn user_has_role(pool: &PgPool, user_id: i64, role: &str) -> Result<bool, ApiError> {
    let row: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM enrollments WHERE user_id = $1 AND role = $2 LIMIT 1")
            .bind(user_id)
            .bind(role)
            .fetch_optional(pool)
            .await
            .map_err(ApiError::from)?;
    Ok(row.is_some())
}

// --------------------------------------------------------------------------
// User-observees (observer enrollment) types
// --------------------------------------------------------------------------

/// Canvas UserObservee / Observer JSON shape:
/// `{"id": <user_id>, "name": ..., "display_name": ..., "enrollments": [...]}`
/// The enrollments array holds the course-scoped observer links.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ObserveeResponse {
    pub id: i64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub enrollments: Vec<ObserverEnrollmentJson>,
}

/// One observer-link record embedded in an observee response.
/// course_id = NULL means "all courses" (global observer link).
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct ObserverEnrollmentJson {
    pub course_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub course_name: Option<String>,
    pub enrollment_state: String,
}

/// 6-tuple returned by observee queries:
/// (user_id, name, display_name, course_id, course_name, workflow_state)
type ObserveeRow = (
    i64,
    String,
    Option<String>,
    Option<i64>,
    Option<String>,
    String,
);

/// Observer link created by POST /users/{userId}/observees.
#[derive(Debug, Deserialize, Default)]
pub struct CreateObserveeRequest {
    pub user_id: i64,
    pub course_id: Option<i64>,
}

/// Course-scoped update for PUT /users/{userId}/observees/{observeeId}.
#[derive(Debug, Deserialize, Default)]
pub struct UpdateObserveeRequest {
    pub course_id: Option<i64>,
}

// --------------------------------------------------------------------------
// User-observees helpers
// --------------------------------------------------------------------------

/// Check whether `auth_user` may read/modify observee links for `user_id`.
async fn authorize_observee_access(
    state: &AppState,
    auth: &AuthUser,
    user_id: i64,
) -> Result<(), ApiError> {
    let role = get_user_role(&state.db, auth.id).await?;
    let role = role.unwrap_or_else(|| "student".to_string());
    if is_self(auth.id, user_id) || is_admin(&role) {
        return Ok(());
    }
    // Observers may manage their own observee links.
    let observer_link: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM observer_enrollments WHERE observer_id = $1 LIMIT 1")
            .bind(auth.id)
            .fetch_optional(&state.db)
            .await
            .map_err(ApiError::from)?;
    if observer_link.is_some() {
        return Ok(());
    }
    Err(ApiError::Forbidden)
}

/// Load all observees for a given observer user, optionally scoped to a
/// course.  Each distinct (user_id, course_id) pair is returned as one
/// ObserverEnrollmentJson entry; the user name is emitted once.
async fn load_observees(
    pool: &PgPool,
    observer_id: i64,
    course_id: Option<i64>,
) -> Result<Vec<ObserveeResponse>, ApiError> {
    let rows: Vec<ObserveeRow> = sqlx::query_as(
        r#"
            SELECT oe.user_id,
                   u.name,
                   NULL::text          AS display_name,
                   oe.course_id,
                   c.name              AS course_name,
                   oe.workflow_state
            FROM observer_enrollments oe
            JOIN users u ON u.id = oe.user_id
            LEFT JOIN courses c ON c.id = oe.course_id
            WHERE oe.observer_id = $1
              AND ($2::bigint IS NULL OR oe.course_id = $2)
            ORDER BY u.name, oe.course_id
            "#,
    )
    .bind(observer_id)
    .bind(course_id)
    .fetch_all(pool)
    .await
    .map_err(ApiError::from)?;

    // Group by observee user id; collapse multiple course links into one
    // enrollments array per user.
    let mut by_user: BTreeMap<i64, ObserveeResponse> = BTreeMap::new();
    for (user_id, name, display_name, cid, course_name, workflow_state) in rows {
        let entry = by_user.entry(user_id).or_insert_with(|| ObserveeResponse {
            id: user_id,
            name,
            display_name,
            enrollments: Vec::new(),
        });
        entry.enrollments.push(ObserverEnrollmentJson {
            course_id: cid,
            course_name,
            enrollment_state: workflow_state,
        });
    }
    Ok(by_user.into_values().collect())
}

/// Load all observers for a given observee user (users who watch this user).
async fn load_observers(pool: &PgPool, user_id: i64) -> Result<Vec<UserResponse>, ApiError> {
    let observers: Vec<UserResponse> = sqlx::query_as(
        r#"
        SELECT DISTINCT u.id, u.name, COALESCE(u.sortable_name, u.name) AS sortable_name,
               u.email, u.role, u.created_at
        FROM observer_enrollments oe
        JOIN users u ON u.id = oe.observer_id
        WHERE oe.user_id = $1
        ORDER BY u.name
        "#,
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(observers)
}

// --------------------------------------------------------------------------
// User-observees handlers
// --------------------------------------------------------------------------

/// GET /users/{userId}/observers — list observers of this user.
async fn list_observers(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(user_id): Path<i64>,
) -> Result<Json<Vec<UserResponse>>, ApiError> {
    ensure_user_exists(&state.db, user_id).await?;
    authorize_observee_access(&state, &auth, user_id).await?;
    load_observers(&state.db, user_id).await.map(Json)
}

/// GET /users/{userId}/observees — list users this user observes.
async fn list_observees(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(user_id): Path<i64>,
    Query(params): Query<ObserveeQuery>,
) -> Result<Json<Vec<ObserveeResponse>>, ApiError> {
    ensure_user_exists(&state.db, user_id).await?;
    authorize_observee_access(&state, &auth, user_id).await?;
    load_observees(&state.db, user_id, params.course_id)
        .await
        .map(Json)
}

/// Query params for GET /users/{userId}/observees.
#[derive(Debug, Default, Deserialize)]
pub struct ObserveeQuery {
    pub course_id: Option<i64>,
}

/// POST /users/{userId}/observees — link a user as an observee.
async fn create_observee(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(user_id): Path<i64>,
    ApiJson(payload): ApiJson<CreateObserveeRequest>,
) -> Result<Json<ObserveeResponse>, ApiError> {
    ensure_user_exists(&state.db, user_id).await?;
    authorize_observee_access(&state, &auth, user_id).await?;

    // The observee must exist.
    ensure_user_exists(&state.db, payload.user_id).await?;

    // Validate course_id if provided.
    if let Some(cid) = payload.course_id {
        let course: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM courses WHERE id = $1")
            .bind(cid)
            .fetch_optional(&state.db)
            .await
            .map_err(ApiError::from)?;
        if course.is_none() {
            return Err(ApiError::NotFound);
        }
    }

    sqlx::query(
        r#"
            INSERT INTO observer_enrollments (observer_id, user_id, course_id)
            VALUES ($1, $2, $3)
            ON CONFLICT (observer_id, user_id, course_id) DO UPDATE
                SET updated_at = now()
            "#,
    )
    .bind(user_id)
    .bind(payload.user_id)
    .bind(payload.course_id)
    .execute(&state.db)
    .await
    .map_err(ApiError::from)?;

    let rows: Vec<ObserveeRow> = sqlx::query_as(
        r#"
            SELECT oe.user_id, u.name, NULL::text,
                   oe.course_id, c.name, oe.workflow_state
            FROM observer_enrollments oe
            JOIN users u ON u.id = oe.user_id
            LEFT JOIN courses c ON c.id = oe.course_id
            WHERE oe.observer_id = $1 AND oe.user_id = $2
              AND oe.course_id IS NOT DISTINCT FROM $3
            ORDER BY oe.course_id
            "#,
    )
    .bind(user_id)
    .bind(payload.user_id)
    .bind(payload.course_id)
    .fetch_all(&state.db)
    .await
    .map_err(ApiError::from)?;

    let row = rows.first().ok_or(ApiError::NotFound)?;

    let (uid, name, display_name, cid, course_name, workflow_state) = row.clone();

    Ok(Json(ObserveeResponse {
        id: uid,
        name,
        display_name,
        enrollments: vec![ObserverEnrollmentJson {
            course_id: cid,
            course_name,
            enrollment_state: workflow_state,
        }],
    }))
}

/// GET /users/{userId}/observees/{observeeId} — fetch one observee record.
async fn get_observee(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((user_id, observee_id)): Path<(i64, i64)>,
) -> Result<Json<ObserveeResponse>, ApiError> {
    ensure_user_exists(&state.db, user_id).await?;
    authorize_observee_access(&state, &auth, user_id).await?;

    let rows: Vec<ObserveeRow> = sqlx::query_as(
        r#"
            SELECT oe.user_id, u.name, NULL::text,
                   oe.course_id, c.name, oe.workflow_state
            FROM observer_enrollments oe
            JOIN users u ON u.id = oe.user_id
            LEFT JOIN courses c ON c.id = oe.course_id
            WHERE oe.observer_id = $1 AND oe.user_id = $2
            ORDER BY oe.course_id
            "#,
    )
    .bind(user_id)
    .bind(observee_id)
    .fetch_all(&state.db)
    .await
    .map_err(ApiError::from)?;

    let first = rows.first().ok_or(ApiError::NotFound)?;
    let (uid, name, display_name, _, _, _) = first.clone();

    let enrollments: Vec<ObserverEnrollmentJson> = rows
        .into_iter()
        .map(
            |(_, _, _, cid, course_name, workflow_state)| ObserverEnrollmentJson {
                course_id: cid,
                course_name,
                enrollment_state: workflow_state,
            },
        )
        .collect();

    Ok(Json(ObserveeResponse {
        id: uid,
        name,
        display_name,
        enrollments,
    }))
}

/// GET /users/{userId}/observers/{observerId} — fetch one observer record.
async fn get_observer(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((user_id, observer_id)): Path<(i64, i64)>,
) -> Result<Json<UserResponse>, ApiError> {
    ensure_user_exists(&state.db, user_id).await?;
    authorize_observee_access(&state, &auth, user_id).await?;

    let observer: Option<UserResponse> = sqlx::query_as(
        r#"
        SELECT u.id, u.name, COALESCE(u.sortable_name, u.name) AS sortable_name,
               u.email, u.role, u.created_at
        FROM observer_enrollments oe
        JOIN users u ON u.id = oe.observer_id
        WHERE oe.user_id = $1 AND oe.observer_id = $2
        "#,
    )
    .bind(user_id)
    .bind(observer_id)
    .fetch_optional(&state.db)
    .await
    .map_err(ApiError::from)?;

    observer.ok_or(ApiError::NotFound).map(Json)
}

/// PUT /users/{userId}/observees/{observeeId} — update the course scope of an
/// existing observee link.
async fn update_observee(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((user_id, observee_id)): Path<(i64, i64)>,
    ApiJson(payload): ApiJson<UpdateObserveeRequest>,
) -> Result<Json<ObserveeResponse>, ApiError> {
    ensure_user_exists(&state.db, user_id).await?;
    authorize_observee_access(&state, &auth, user_id).await?;

    if let Some(cid) = payload.course_id {
        let course: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM courses WHERE id = $1")
            .bind(cid)
            .fetch_optional(&state.db)
            .await
            .map_err(ApiError::from)?;
        if course.is_none() {
            return Err(ApiError::NotFound);
        }
    }

    sqlx::query(
        r#"
            UPDATE observer_enrollments
            SET course_id = $3, updated_at = now()
            WHERE observer_id = $1 AND user_id = $2
            "#,
    )
    .bind(user_id)
    .bind(observee_id)
    .bind(payload.course_id)
    .execute(&state.db)
    .await
    .map_err(ApiError::from)?;

    let rows: Vec<ObserveeRow> = sqlx::query_as(
        r#"
            SELECT oe.user_id, u.name, NULL::text,
                   oe.course_id, c.name, oe.workflow_state
            FROM observer_enrollments oe
            JOIN users u ON u.id = oe.user_id
            LEFT JOIN courses c ON c.id = oe.course_id
            WHERE oe.observer_id = $1 AND oe.user_id = $2
              AND oe.course_id IS NOT DISTINCT FROM $3
            ORDER BY oe.course_id
            "#,
    )
    .bind(user_id)
    .bind(observee_id)
    .bind(payload.course_id)
    .fetch_all(&state.db)
    .await
    .map_err(ApiError::from)?;

    let row = rows.first().ok_or(ApiError::NotFound)?;

    let (uid, name, display_name, cid, course_name, workflow_state) = row.clone();

    Ok(Json(ObserveeResponse {
        id: uid,
        name,
        display_name,
        enrollments: vec![ObserverEnrollmentJson {
            course_id: cid,
            course_name,
            enrollment_state: workflow_state,
        }],
    }))
}

/// DELETE /users/{userId}/observees/{observeeId} — remove an observee link.
async fn delete_observee(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((user_id, observee_id)): Path<(i64, i64)>,
) -> Result<StatusCode, ApiError> {
    ensure_user_exists(&state.db, user_id).await?;
    authorize_observee_access(&state, &auth, user_id).await?;

    let result =
        sqlx::query("DELETE FROM observer_enrollments WHERE observer_id = $1 AND user_id = $2")
            .bind(user_id)
            .bind(observee_id)
            .execute(&state.db)
            .await
            .map_err(ApiError::from)?;

    if result.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

// --------------------------------------------------------------------------
// Users controller tail group B: preferences, merge_into, split (#57,
// migration 0123: user_preferences + user_merges).
// --------------------------------------------------------------------------

/// Canvas `User#set_preference` / `#get_preference` backed by the
/// `user_preferences` JSONB document (migration 0123). Setting None removes
/// the key so it reads back as null, mirroring Canvas' serialized hash.
async fn set_user_preference(
    pool: &PgPool,
    user_id: i64,
    key: &str,
    value: Option<&serde_json::Value>,
) -> Result<(), ApiError> {
    sqlx::query(
        r#"
        INSERT INTO user_preferences (user_id, preferences)
        VALUES ($1, jsonb_build_object($2::text, $3::jsonb))
        ON CONFLICT (user_id) DO UPDATE
        SET preferences = CASE
                WHEN $3::jsonb = 'null'::jsonb
                THEN user_preferences.preferences - $2::text
                ELSE user_preferences.preferences || jsonb_build_object($2::text, $3::jsonb)
            END,
            updated_at = now()
        "#,
    )
    .bind(user_id)
    .bind(key)
    .bind(value.unwrap_or(&serde_json::Value::Null))
    .execute(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(())
}

/// Read one preference key (null when unset).
async fn get_user_preference(
    pool: &PgPool,
    user_id: i64,
    key: &str,
) -> Result<serde_json::Value, ApiError> {
    let row: Option<(serde_json::Value,)> = sqlx::query_as(
        "SELECT COALESCE(preferences -> $2::text, 'null'::jsonb) \
         FROM user_preferences WHERE user_id = $1",
    )
    .bind(user_id)
    .bind(key)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(row.map(|(v,)| v).unwrap_or(serde_json::Value::Null))
}

/// Canvas users_controller#set_text_editor_preference (~line 2045).
///
/// `api_find` (404) then `[:manage, :manage_user_details]` (self or admin).
/// Canvas raises `ActiveRecord::RecordInvalid` for a value outside
/// rce/block_editor/"" — and for a value that is absent altogether, because
/// `params[:text_editor_preference]` is then `nil` and `nil != ""`. The
/// exception is an *expected* error type
/// (`app/controllers/application_controller.rb:2143`), so Canvas answers 422;
/// its body stays empty, because the error reporter's own JSON needs the
/// record the exception was raised without
/// (`app/controllers/application_controller.rb:2293-2294`) and the failsafe
/// renders no body (`app/controllers/application_controller.rb:2225-2228`).
/// The empty string clears the preference (stored as null, read back as null).
async fn set_text_editor_preference(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(raw_user_id): Path<String>,
    ApiJson(payload): ApiJson<TextEditorPreferenceRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let user_id = authorize_preference_update(&state, &auth, &raw_user_id).await?;

    let pref = payload.text_editor_preference.as_deref();
    if !matches!(pref, Some("rce") | Some("block_editor") | Some("")) {
        // Canvas: raise ActiveRecord::RecordInvalid -> 422 with no body.
        return Err(ApiError::Canvas {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            body: String::new(),
        });
    }
    let value = match pref {
        Some("") => None,
        Some(v) => Some(serde_json::json!(v)),
        None => None,
    };
    set_user_preference(&state.db, user_id, "text_editor_preference", value.as_ref()).await?;
    let stored = get_user_preference(&state.db, user_id, "text_editor_preference").await?;
    Ok(Json(
        serde_json::json!({ "text_editor_preference": stored }),
    ))
}

/// Body for PUT /users/{id}/text_editor_preference.
#[derive(Debug, Default, Deserialize)]
pub struct TextEditorPreferenceRequest {
    pub text_editor_preference: Option<String>,
}

/// Canvas users_controller#set_files_ui_version_preference (~line 2080).
///
/// Same permission as the text editor route; invalid values (outside
/// v1/v2) are a 400 `{"message": "Invalid files_ui_version provided"}`.
async fn set_files_ui_version_preference(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(raw_user_id): Path<String>,
    ApiJson(payload): ApiJson<FilesUiVersionRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let user_id = authorize_preference_update(&state, &auth, &raw_user_id).await?;

    // Canvas renders this failure with a single `message` key of its own
    // (`app/controllers/users_controller.rb:2086`).
    let Some(version) = payload.files_ui_version.as_deref() else {
        return Err(ApiError::canvas_message(
            StatusCode::BAD_REQUEST,
            "Invalid files_ui_version provided",
        ));
    };
    if !matches!(version, "v1" | "v2") {
        return Err(ApiError::canvas_message(
            StatusCode::BAD_REQUEST,
            "Invalid files_ui_version provided",
        ));
    }
    let value = serde_json::json!(version);
    set_user_preference(&state.db, user_id, "files_ui_version", Some(&value)).await?;
    let stored = get_user_preference(&state.db, user_id, "files_ui_version").await?;
    Ok(Json(serde_json::json!({ "files_ui_version": stored })))
}

/// Body for PUT /users/{id}/files_ui_version_preference.
#[derive(Debug, Default, Deserialize)]
pub struct FilesUiVersionRequest {
    pub files_ui_version: Option<String>,
}

/// Resolve the user and enforce Canvas'
/// `authorized_action(user, @current_user, [:manage, :manage_user_details])`.
async fn authorize_preference_update(
    state: &AppState,
    auth: &AuthUser,
    raw_user_id: &str,
) -> Result<i64, ApiError> {
    authorize_user_manage(state, auth, raw_user_id).await
}

/// Canvas `valid_names` list for new_user_tutorial_statuses.
const TUTORIAL_PAGE_NAMES: [&str; 15] = [
    "home",
    "modules",
    "pages",
    "assignments",
    "quizzes",
    "settings",
    "files",
    "people",
    "announcements",
    "grades",
    "discussions",
    "syllabus",
    "collaborations",
    "import",
    "conferences",
];

/// Canvas users_controller#get_new_user_tutorial_statuses (~line 1866).
/// Current-user only: 401 JSON message when the id is someone else, then
/// the `:manage` right (self always has it), then
/// `{new_user_tutorial_statuses: {collapsed: {page: bool, ...}}}`.
async fn get_new_user_tutorial_statuses(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(raw_user_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let user_id = resolve_path_user(&raw_user_id, auth.id)?;
    ensure_user_exists(&state.db, user_id).await?;
    if user_id != auth.id {
        // Canvas renders this failure with a single `message` key of its own
        // (`app/controllers/users_controller.rb:1869`).
        return Err(ApiError::canvas_message(
            StatusCode::UNAUTHORIZED,
            "This endpoint only works against the current user",
        ));
    }
    let statuses = get_user_preference(&state.db, user_id, "new_user_tutorial_statuses").await?;
    let collapsed = statuses.as_object().cloned().unwrap_or_default();
    Ok(Json(serde_json::json!({
        "new_user_tutorial_statuses": { "collapsed": collapsed }
    })))
}

/// Canvas users_controller#set_new_user_tutorial_status (~line 1876).
/// Current-user only (401), page_name must be in the valid list (400
/// `{"message": "Invalid Page Name Provided"}`), `collapsed` coerced with
/// `value_to_boolean`, response mirrors the GET.
async fn set_new_user_tutorial_status(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((raw_user_id, page_name)): Path<(String, String)>,
    ApiJson(payload): ApiJson<TutorialStatusRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let user_id = resolve_path_user(&raw_user_id, auth.id)?;
    ensure_user_exists(&state.db, user_id).await?;
    if user_id != auth.id {
        // Canvas renders this failure with a single `message` key of its own
        // (`app/controllers/users_controller.rb:1879`).
        return Err(ApiError::canvas_message(
            StatusCode::UNAUTHORIZED,
            "This endpoint only works against the current user",
        ));
    }
    if !TUTORIAL_PAGE_NAMES.contains(&page_name.as_str()) {
        // Canvas renders this failure with a single `message` key of its own
        // (`app/controllers/users_controller.rb:1900`).
        return Err(ApiError::canvas_message(
            StatusCode::BAD_REQUEST,
            "Invalid Page Name Provided",
        ));
    }
    // The deserializer already applies Canvas' value_to_boolean coercion.
    let collapsed = payload.collapsed.unwrap_or(false);

    let mut statuses = get_user_preference(&state.db, user_id, "new_user_tutorial_statuses")
        .await?
        .as_object()
        .cloned()
        .unwrap_or_default();
    statuses.insert(page_name.clone(), serde_json::json!(collapsed));
    let value = serde_json::json!(statuses);
    set_user_preference(
        &state.db,
        user_id,
        "new_user_tutorial_statuses",
        Some(&value),
    )
    .await?;

    Ok(Json(serde_json::json!({
        "new_user_tutorial_statuses": { "collapsed": statuses }
    })))
}

/// Body for PUT /users/{id}/new_user_tutorial_statuses/{page_name};
/// `collapsed` accepts the Canvas boolean coercions.
#[derive(Debug, Default, Deserialize)]
pub struct TutorialStatusRequest {
    #[serde(default, deserialize_with = "deserialize_optional_bool")]
    pub collapsed: Option<bool>,
}

/// Canvas `:merge` right (app/models/user.rb ~line 1551): granted when a
/// pseudonym of the user grants `:update`, i.e. the caller holds
/// `manage_user_logins` on the user's account. star-lms stand-in: the
/// global admin role or a root-account account_users admin.
async fn can_merge_users(state: &AppState, auth: &AuthUser) -> Result<bool, ApiError> {
    if is_admin(&auth.role) {
        return Ok(true);
    }
    let admin: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM account_users WHERE account_id = 1 AND user_id = $1 AND role = 'admin'",
    )
    .bind(auth.id)
    .fetch_optional(&state.db)
    .await
    .map_err(ApiError::from)?;
    Ok(admin.is_some())
}

/// Snapshot of the merged-away user recorded at merge time (Canvas
/// UserMergeDataItem `user_name` / pseudonym data).
#[derive(Debug, sqlx::FromRow)]
struct MergeSnapshot {
    name: Option<String>,
    email: Option<String>,
    sortable_name: Option<String>,
    password_hash: Option<String>,
}

/// A splitable `user_merges` row (Canvas UserMergeData active + splitable).
#[derive(Debug, sqlx::FromRow)]
struct SplitCandidate {
    id: i64,
    from_user_id: i64,
    name: Option<String>,
    email: Option<String>,
    sortable_name: Option<String>,
    password_hash: Option<String>,
}

/// Path params for the simple merge form
/// PUT /users/{id}/merge_into/{destination_user_id}.
#[derive(Debug, Deserialize)]
pub struct MergeIntoPath {
    pub id: String,
    pub destination_user_id: String,
}

/// Path params for the cross-account form
/// PUT /users/{id}/merge_into/accounts/{destination_account_id}/users/{destination_user_id}.
#[derive(Debug, Deserialize)]
pub struct MergeIntoAccountPath {
    pub id: String,
    pub destination_account_id: String,
    pub destination_user_id: String,
}

/// Canvas users_controller#merge_into (~line 2736).
///
/// Order: `api_find(from)` 404 → `:merge` on from_user 403 → resolve the
/// destination account (`Account.find_by_domain` else `Account.find`, the
/// site root when absent) → `api_find(into_user)` 404 → `:merge` on
/// into_user 403 → merge → 200 with the surviving user's JSON.
///
/// The merge mirrors lib/user_merge.rb for the tables this schema has:
/// enrollments and submissions move to the surviving user (unique-index
/// conflicts keep the survivor's row, matching Canvas' swap logic that
/// preserves the graded one), account_users move unless the survivor
/// already has one on that account, communication channels move unless the
/// path is taken (the loser is retired), stream items and dashboard
/// positions move, preferences merge (survivor's win), and the merged-away
/// user row is deleted after its snapshot is recorded in `user_merges`
/// (Canvas soft-deletes it and stores UserMergeData).
async fn merge_into(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(path): Path<MergeIntoPath>,
) -> Result<Json<UserResponse>, ApiError> {
    merge_into_impl(state, auth, &path.id, None, &path.destination_user_id).await
}
async fn merge_into_cross_account(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(path): Path<MergeIntoAccountPath>,
) -> Result<Json<UserResponse>, ApiError> {
    merge_into_impl(
        state,
        auth,
        &path.id,
        Some(&path.destination_account_id),
        &path.destination_user_id,
    )
    .await
}

async fn merge_into_impl(
    state: AppState,
    auth: AuthUser,
    raw_from: &str,
    raw_destination_account: Option<&str>,
    raw_into: &str,
) -> Result<Json<UserResponse>, ApiError> {
    let from_user = resolve_path_user(raw_from, auth.id)?;
    ensure_user_exists(&state.db, from_user).await?;
    if !can_merge_users(&state, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Cross-account form: the destination account gates api_find(User, ...).
    if let Some(raw_account) = raw_destination_account {
        let account_id: i64 = raw_account.parse().map_err(|_| ApiError::NotFound)?;
        let account: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_optional(&state.db)
            .await
            .map_err(ApiError::from)?;
        account.ok_or(ApiError::NotFound)?;
    }

    let into_user = resolve_path_user(raw_into, auth.id)?;
    ensure_user_exists(&state.db, into_user).await?;
    if !can_merge_users(&state, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if from_user == into_user {
        // Canvas: `return if target_user == from_user` — the action renders
        // nothing, which Rails answers as an empty 200.
        return Ok(Json(user_response(&state.db, into_user).await?));
    }

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?;

    // Snapshot the merged-away user for split (Canvas UserMergeDataItem).
    let snapshot: Option<MergeSnapshot> =
        sqlx::query_as("SELECT name, email, sortable_name, password_hash FROM users WHERE id = $1")
            .bind(from_user)
            .fetch_optional(&mut *tx)
            .await
            .map_err(ApiError::from)?;
    let MergeSnapshot {
        name: from_name,
        email: from_email,
        sortable_name: from_sortable,
        password_hash: from_hash,
    } = snapshot.ok_or(ApiError::NotFound)?;
    sqlx::query(
        r#"
        INSERT INTO user_merges
            (user_id, from_user_id, from_name, from_email, from_sortable_name,
             from_password_hash, workflow_state)
        VALUES ($1, $2, $3, $4, $5, $6, 'active')
        "#,
    )
    .bind(into_user)
    .bind(from_user)
    .bind(&from_name)
    .bind(&from_email)
    .bind(&from_sortable)
    .bind(&from_hash)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;

    // Enrollments move; pairs already unique on (user, course, role) keep
    // the survivor's row (Canvas keeps the better workflow state of the
    // pair — the survivor's row stays).
    sqlx::query(
        r#"
        UPDATE enrollments e
        SET user_id = $2, updated_at = now()
        WHERE e.user_id = $1
          AND NOT EXISTS (
              SELECT 1 FROM enrollments e2
               WHERE e2.user_id = $2 AND e2.course_id = e.course_id AND e2.role = e.role)
        "#,
    )
    .bind(from_user)
    .bind(into_user)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;

    // Submissions move when the survivor has none for the assignment
    // (Canvas swaps colliding pairs so no submission is lost).
    sqlx::query(
        r#"
        UPDATE submissions s
        SET user_id = $2, updated_at = now()
        WHERE s.user_id = $1
          AND NOT EXISTS (
              SELECT 1 FROM submissions s2
               WHERE s2.user_id = $2 AND s2.assignment_id = s.assignment_id)
        "#,
    )
    .bind(from_user)
    .bind(into_user)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;

    // account_users move unless the survivor already administers the account.
    sqlx::query(
        r#"
        UPDATE account_users au
        SET user_id = $2, updated_at = now()
        WHERE au.user_id = $1
          AND NOT EXISTS (
              SELECT 1 FROM account_users a2 WHERE a2.user_id = $2 AND a2.account_id = au.account_id)
        "#,
    )
    .bind(from_user)
    .bind(into_user)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;

    // Communication channels: move free paths, retire conflicting ones.
    sqlx::query(
        r#"
        UPDATE communication_channels cc
        SET user_id = $2, updated_at = now()
        WHERE cc.user_id = $1
          AND NOT EXISTS (
              SELECT 1 FROM communication_channels c2
               WHERE c2.user_id = $2 AND c2.path = cc.path AND c2.path_type = cc.path_type)
        "#,
    )
    .bind(from_user)
    .bind(into_user)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    sqlx::query(
        "UPDATE communication_channels SET workflow_state = 'retired', updated_at = now() \
         WHERE user_id = $1",
    )
    .bind(from_user)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;

    // Per-user rows move with the user. Tables with a uniqueness tied to
    // user_id + a context column (dashboard_positions, user_colors,
    // favorites, todo_ignores) or user_id alone (user_settings) skip rows
    // the survivor already has — Canvas soft-deletes those losers.
    for table in [
        "stream_items",
        "todo_ignores",
        "user_files",
        "access_tokens",
        "planner_notes",
    ] {
        sqlx::query(&format!(
            "UPDATE {table} SET user_id = $2, updated_at = now() WHERE user_id = $1"
        ))
        .bind(from_user)
        .bind(into_user)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::from)?;
    }
    sqlx::query(
        r#"
        UPDATE dashboard_positions dp
        SET user_id = $2, updated_at = now()
        WHERE dp.user_id = $1
          AND NOT EXISTS (
              SELECT 1 FROM dashboard_positions dp2
               WHERE dp2.user_id = $2 AND dp2.course_id = dp.course_id)
        "#,
    )
    .bind(from_user)
    .bind(into_user)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    sqlx::query(
        r#"
        UPDATE user_colors uc
        SET user_id = $2, updated_at = now()
        WHERE uc.user_id = $1
          AND NOT EXISTS (
              SELECT 1 FROM user_colors uc2
               WHERE uc2.user_id = $2 AND uc2.context = uc.context)
        "#,
    )
    .bind(from_user)
    .bind(into_user)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    sqlx::query(
        r#"
        UPDATE favorites f
        SET user_id = $2, updated_at = now()
        WHERE f.user_id = $1
          AND NOT EXISTS (
              SELECT 1 FROM favorites f2
               WHERE f2.user_id = $2 AND f2.context_type = f.context_type
                 AND f2.context_id = f.context_id)
        "#,
    )
    .bind(from_user)
    .bind(into_user)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    sqlx::query(
        r#"
        UPDATE todo_ignores ti
        SET user_id = $2, updated_at = now()
        WHERE ti.user_id = $1
          AND NOT EXISTS (
              SELECT 1 FROM todo_ignores ti2
               WHERE ti2.user_id = $2 AND ti2.asset_type = ti.asset_type
                 AND ti2.asset_id = ti.asset_id AND ti2.purpose = ti.purpose
                 AND ti2.permanent = ti.permanent)
        "#,
    )
    .bind(from_user)
    .bind(into_user)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    sqlx::query(
        r#"
        UPDATE user_settings us
        SET manual_mark_as_read = us.manual_mark_as_read OR victim.manual_mark_as_read,
            collapse_global_nav = us.collapse_global_nav OR victim.collapse_global_nav,
            collapse_course_nav = us.collapse_course_nav OR victim.collapse_course_nav,
            hide_dashcard_color_overlays =
                us.hide_dashcard_color_overlays OR victim.hide_dashcard_color_overlays,
            release_notes_badge_disabled =
                us.release_notes_badge_disabled OR victim.release_notes_badge_disabled,
            comment_library_suggestions_enabled =
                us.comment_library_suggestions_enabled
                OR victim.comment_library_suggestions_enabled,
            elementary_dashboard_disabled =
                us.elementary_dashboard_disabled OR victim.elementary_dashboard_disabled,
            default_to_block_editor =
                us.default_to_block_editor OR victim.default_to_block_editor,
            widget_dashboard_user_preference =
                us.widget_dashboard_user_preference OR victim.widget_dashboard_user_preference,
            widget_dashboard_dark_mode =
                us.widget_dashboard_dark_mode OR victim.widget_dashboard_dark_mode,
            updated_at = now()
        FROM (
            SELECT * FROM user_settings WHERE user_id = $1
        ) victim
        WHERE us.user_id = $2
        "#,
    )
    .bind(from_user)
    .bind(into_user)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    sqlx::query("DELETE FROM user_settings WHERE user_id = $1")
        .bind(from_user)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::from)?;

    // Preferences merge (survivor's keys win, Canvas merges the hashes).
    sqlx::query(
        r#"
        UPDATE user_preferences up
        SET preferences = COALESCE(moved.preferences, '{}'::jsonb) || up.preferences,
            updated_at = now()
        FROM (
            SELECT preferences FROM user_preferences WHERE user_id = $1
        ) moved
        WHERE up.user_id = $2
        "#,
    )
    .bind(from_user)
    .bind(into_user)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;
    sqlx::query("DELETE FROM user_preferences WHERE user_id = $1")
        .bind(from_user)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::from)?;

    // Canvas: from_user.update!(merged_into_user: target); from_user.destroy
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(from_user)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::from)?;

    tx.commit().await.map_err(|e| ApiError::Db(e.to_string()))?;

    Ok(Json(user_response(&state.db, into_user).await?))
}

/// Canvas users_controller#split (~line 2832).
///
/// Order: `api_find` 404 → `UserMergeData.active.splitable.exists?`
/// (400 `{"message": "Nothing to split off of this user"}` FIRST, before
/// the permission) → `:merge` right → SplitUsers.split_db_users → array of
/// the resulting users sorted by short_name.
///
/// Split re-creates the merged-away user from the `user_merges` snapshot
/// (Canvas restores its name/preferences from UserMergeDataItem and a
/// fresh "registered" user), moves enrollments/submissions/channels back
/// (skipping rows the survivor legitimately owns), marks the merge deleted
/// and returns both users.
async fn split_user(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(raw_user_id): Path<String>,
) -> Result<Json<Vec<UserResponse>>, ApiError> {
    let user_id = resolve_path_user(&raw_user_id, auth.id)?;
    ensure_user_exists(&state.db, user_id).await?;

    // Canvas: active (not deleted/failed) AND splitable (< 180 days old).
    let merge: Option<SplitCandidate> = sqlx::query_as(
        r#"
            SELECT id, from_user_id,
                   from_name AS name, from_email AS email,
                   from_sortable_name AS sortable_name,
                   from_password_hash AS password_hash
            FROM user_merges
            WHERE user_id = $1
              AND workflow_state = 'active'
              AND created_at > now() - interval '180 days'
            ORDER BY created_at DESC, id DESC
            LIMIT 1
            "#,
    )
    .bind(user_id)
    .fetch_optional(&state.db)
    .await
    .map_err(ApiError::from)?;
    let Some(SplitCandidate {
        id: merge_id,
        from_user_id,
        name: from_name,
        email: from_email,
        sortable_name: from_sortable,
        password_hash: from_hash,
    }) = merge
    else {
        // Canvas renders this failure with a single `message` key of its own
        // (`app/controllers/users_controller.rb:2835`).
        return Err(ApiError::canvas_message(
            StatusCode::BAD_REQUEST,
            "Nothing to split off of this user",
        ));
    };

    if !can_merge_users(&state, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?;

    // Re-create the merged-away user (Canvas: User.new(name: ...,
    // workflow_state: "registered"); the email must stay unique — when the
    // survivor took it over (channels moved, not duplicated), keep it only
    // on the restored user and fall back otherwise).
    let survivor_email: Option<(String,)> = sqlx::query_as("SELECT email FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(ApiError::from)?;
    let mut restored_email = from_email.clone().unwrap_or_default();
    if let Some((survivor,)) = &survivor_email {
        if Some(survivor.clone()) == from_email {
            // The survivor kept the address; give the restored user a
            // derived one (Canvas would have moved the pseudonym away).
            restored_email = format!("restored-{from_user_id}-{survivor}");
        }
    }
    let restored_name = from_name.unwrap_or_else(|| "restored user".to_string());
    let restored_sortable = from_sortable.unwrap_or_else(|| match restored_name.rsplit_once(' ') {
        Some((first, last)) => format!("{last}, {first}"),
        None => restored_name.clone(),
    });
    let restored_hash = from_hash.unwrap_or_default();
    let (restored_first, restored_last) = user_name_parts(&restored_sortable);
    let restored_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO users (name, sortable_name, short_name, first_name, last_name,
                           email, password_hash, role)
        VALUES ($1, $2, $1, $3, $4, $5, $6, 'student')
        RETURNING id
        "#,
    )
    .bind(&restored_name)
    .bind(&restored_sortable)
    .bind(&restored_first)
    .bind(&restored_last)
    .bind(&restored_email)
    .bind(&restored_hash)
    .fetch_one(&mut *tx)
    .await
    .map_err(ApiError::from)?;

    // Move enrollments back unless the survivor has one for the course+role.
    sqlx::query(
        r#"
        UPDATE enrollments e
        SET user_id = $2, updated_at = now()
        WHERE e.user_id = $1
          AND NOT EXISTS (
              SELECT 1 FROM enrollments e2
               WHERE e2.user_id = $2 AND e2.course_id = e.course_id AND e2.role = e.role)
        "#,
    )
    .bind(user_id)
    .bind(restored_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;

    // Submissions back where the survivor has none for the assignment.
    sqlx::query(
        r#"
        UPDATE submissions s
        SET user_id = $2, updated_at = now()
        WHERE s.user_id = $1
          AND NOT EXISTS (
              SELECT 1 FROM submissions s2
               WHERE s2.user_id = $2 AND s2.assignment_id = s.assignment_id)
        "#,
    )
    .bind(user_id)
    .bind(restored_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;

    // Communication channels back where the survivor doesn't own the path.
    sqlx::query(
        r#"
        UPDATE communication_channels cc
        SET user_id = $2, updated_at = now()
        WHERE cc.user_id = $1
          AND NOT EXISTS (
              SELECT 1 FROM communication_channels c2
               WHERE c2.user_id = $2 AND c2.path = cc.path AND c2.path_type = cc.path_type)
        "#,
    )
    .bind(user_id)
    .bind(restored_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;

    // Canvas: merge_data.destroy sets workflow_state 'deleted'.
    sqlx::query(
        "UPDATE user_merges SET workflow_state = 'deleted', updated_at = now() WHERE id = $1",
    )
    .bind(merge_id)
    .execute(&mut *tx)
    .await
    .map_err(ApiError::from)?;

    tx.commit().await.map_err(|e| ApiError::Db(e.to_string()))?;

    // Canvas sorts the pair by short_name.
    let mut users = vec![
        user_response(&state.db, user_id).await?,
        user_response(&state.db, restored_id).await?,
    ];
    users.sort_by(|a, b| a.sortable_name.cmp(&b.sortable_name));
    Ok(Json(users))
}

/// Fetch the Canvas user JSON shape for one user.
async fn user_response(pool: &PgPool, user_id: i64) -> Result<UserResponse, ApiError> {
    let user: Option<UserResponse> = sqlx::query_as(
        "SELECT id, name, COALESCE(sortable_name, name) AS sortable_name, email, role, created_at \
         FROM users WHERE id = $1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;
    user.ok_or(ApiError::NotFound)
}

#[cfg(test)]
mod tests {
    use super::normalize_hexcode;
    use super::pagination_values;

    #[test]
    fn normalize_hexcode_matches_canvas_regex() {
        assert_eq!(normalize_hexcode("fffeee"), Some("#fffeee".into()));
        assert_eq!(normalize_hexcode("#ABC"), Some("#ABC".into()));
        assert_eq!(normalize_hexcode("#abcd"), None);
        assert_eq!(normalize_hexcode("zzz"), None);
        assert_eq!(normalize_hexcode(""), None);
    }

    #[test]
    fn pagination_clamps_limits_and_handles_extreme_page_numbers() {
        assert_eq!(pagination_values(None, None), (1, 50, 0));
        assert_eq!(pagination_values(Some(0), Some(500)), (1, 100, 0));
        assert_eq!(
            pagination_values(Some(i64::MAX), Some(100)),
            (i64::MAX, 100, i64::MAX)
        );
    }
}
