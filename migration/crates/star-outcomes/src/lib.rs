//! star-outcomes — Canvas learning outcomes, groups, links, and results.
//!
//! Implements the following Canvas API v1 endpoints:
//! - `POST /courses/{courseId}/outcome_groups` — create a group (teacher)
//! - `GET  /courses/{courseId}/outcome_groups` — list groups (enrolled)
//! - `GET  /outcome_groups/{id}` — show a group (enrolled)
//! - `PUT  /outcome_groups/{id}` — update a group (teacher)
//! - `DELETE /outcome_groups/{id}` — soft-delete a group (teacher)
//! - `POST /courses/{courseId}/outcomes` — create an outcome (teacher)
//! - `GET  /courses/{courseId}/outcomes` — list outcomes, excludes deleted (enrolled)
//! - `POST /outcome_groups/{id}/outcomes` — link (or create and link) an outcome (teacher)
//! - `GET  /outcome_groups/{id}/outcomes` — list OutcomeLinks of a group (enrolled)
//! - `POST /courses/{courseId}/outcome_groups/{groupId}/outcomes` — course-scoped link alias (teacher)
//! - `GET  /courses/{courseId}/outcome_groups/{groupId}/outcomes` — course-scoped outcomes (enrolled)
//! - `GET  /courses/{courseId}/root_outcome_group` — redirect to the course root group (enrolled)
//! - `GET  /courses/{courseId}/outcome_group_links` — all course OutcomeLinks (enrolled)
//! - `GET  /accounts/{accountId}/outcome_groups` — account groups (account admin)
//! - `GET    /accounts/{accountId}/outcome_groups/{id}` — account group show (account admin)
//! - `PUT    /accounts/{accountId}/outcome_groups/{id}` — account group update (account admin)
//! - `DELETE /accounts/{accountId}/outcome_groups/{id}` — account group soft-delete (account admin)
//! - `GET    /accounts/{accountId}/outcome_groups/{id}/subgroups` — account subgroups (account admin)
//! - `PUT    /courses/{courseId}/outcome_groups/{id}` — course group update (teacher)
//! - `DELETE /courses/{courseId}/outcome_groups/{id}` — course group soft-delete (teacher)
//! - `GET  /courses/{courseId}/outcome_groups/{id}` — course-scoped group show (enrolled)
//! - `POST /outcomes/{outcomeId}/results` — record a result (teacher)
//! - `GET  /outcomes/{outcomeId}/results` — list results (teacher or the user themself)

use std::collections::{HashMap, HashSet};

use axum::{
    extract::{Path, Query, State},
    http::{header::LOCATION, StatusCode},
    response::Response,
    routing::{get, post, put},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use star_auth::AuthUser;
use star_common::{ApiError, ApiJson, AppState};

mod outcome_gaps;
mod outcome_proficiency;
mod outcomes_api;
mod outcomes_direct_api;

// ---------------------------------------------------------------------------
// Domain types
// ---------------------------------------------------------------------------

/// A learning outcome. Title is required; description and display_name are optional.
/// Workflow_state is always active|archived|retired|deleted.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct LearningOutcome {
    pub id: i64,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub workflow_state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Request body for creating an outcome.
#[derive(Debug, Deserialize)]
pub struct CreateOutcome {
    pub title: String,
    pub description: Option<String>,
    pub display_name: Option<String>,
}

/// A learning outcome group, optionally tied to a course.
///
/// Matches the fields of the Canvas `OutcomeGroup` payload; `url`,
/// `subgroups_url`, `outcomes_url`, `import_url`, and `can_edit` are added by
/// the `group_json` helper.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct LearningOutcomeGroup {
    pub id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub course_id: Option<i64>,
    pub context_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_outcome_group_id: Option<i64>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor_guid: Option<String>,
    pub workflow_state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Request body for creating an outcome group.
#[derive(Debug, Default, Deserialize)]
pub struct CreateOutcomeGroup {
    pub title: String,
    pub description: Option<String>,
    pub vendor_guid: Option<String>,
}

/// Request body for `PUT /outcome_groups/{id}` (Canvas `outcome_groups_incoming_params`).
///
/// Omitted fields are left unchanged, matching Canvas. An explicit JSON `null`
/// is treated like an omitted field for the nullable text columns.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateOutcomeGroup {
    pub title: Option<String>,
    pub description: Option<String>,
    pub vendor_guid: Option<String>,
    pub parent_outcome_group_id: Option<i64>,
}

/// A link between an outcome and a group.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct LearningOutcomeLink {
    pub id: i64,
    pub outcome_id: i64,
    pub outcome_group_id: i64,
    pub context_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_id: Option<i64>,
    pub workflow_state: String,
}

/// Request body for linking an outcome to a group.
#[derive(Debug, Default, Deserialize)]
pub struct LinkOutcomeToGroup {
    pub outcome_id: i64,
}

/// Request body for `POST /courses/{courseId}/outcome_groups/{groupId}/outcomes`.
///
/// Canvas links an existing outcome when `outcome_id` is present. Without it,
/// Canvas builds the outcome from the request and renders the outcome's
/// errors when it is invalid
/// (`app/controllers/outcome_groups_api_controller.rb:517-551`).
#[derive(Debug, Default, Deserialize)]
pub struct LinkOutcomeToGroupRequest {
    pub outcome_id: Option<i64>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub display_name: Option<String>,
}

/// Request body for `POST /outcome_groups/{id}/outcomes`.
///
/// Canvas links an existing outcome when `outcome_id` is present. Without it,
/// a new outcome is created from `title` (plus optional `display_name` and
/// `description`) and linked into the group. `move_from` re-links an outcome
/// from another group when linking an existing outcome.
#[derive(Debug, Default, Deserialize)]
pub struct LinkOutcome {
    pub outcome_id: Option<i64>,
    pub move_from: Option<i64>,
    pub title: Option<String>,
    pub display_name: Option<String>,
    pub description: Option<String>,
}

/// A result recording a user's score on an outcome.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct LearningOutcomeResult {
    pub id: i64,
    pub outcome_id: i64,
    pub user_id: i64,
    pub score: f64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Request body for recording a result.
#[derive(Debug, Deserialize)]
pub struct CreateOutcomeResult {
    pub user_id: i64,
    pub score: f64,
}

/// Query params for filtering outcome results by user.
#[derive(Debug, Deserialize)]
pub struct OutcomeResultsQuery {
    pub user_id: Option<i64>,
}

// ---------------------------------------------------------------------------
// Global context helpers
// ---------------------------------------------------------------------------

/// Canvas' global scope: `LearningOutcomeGroup.global`
/// (`app/models/learning_outcome_group.rb:298`) — `where(context_id: nil)`.
///
/// `LearningOutcomeGroup.for_context(nil)` is what the global routes read
/// through (`app/models/learning_outcome_group.rb:302-304`), so a group that
/// belongs to a course or an account is **not in the global scope at all**:
/// the global route answers 404, it does not answer "forbidden".
///
/// The port stores the global scope as `context_type = 'Global'` — the
/// lazily created root group gets `context_id = 0`
/// (`ensure_root_outcome_group`), while a group seeded with Canvas' shape
/// keeps `context_id IS NULL`. Either way `context_type = 'Global'` is the
/// port's equivalent of Canvas' `context_id IS NULL`, and it is what keeps a
/// course's or an account's group out of the global scope.
async fn fetch_global_outcome_group(
    pool: &PgPool,
    group_id: i64,
) -> Result<LearningOutcomeGroup, ApiError> {
    let row: Option<LearningOutcomeGroup> = sqlx::query_as(
        r#"
        SELECT id, course_id, context_type, context_id, parent_outcome_group_id,
               title, description, vendor_guid, workflow_state, created_at, updated_at
        FROM outcome_groups
        WHERE id = $1 AND workflow_state <> 'deleted'
          AND context_type = 'Global'
        "#,
    )
    .bind(group_id)
    .fetch_optional(pool)
    .await?;
    row.ok_or(ApiError::NotFound)
}

/// Check whether the auth user is a global admin.
fn is_global_admin(auth: &AuthUser) -> bool {
    auth.role == "admin"
}

/// Canvas checks the global (site-admin) outcome group permissions on the
/// site-admin account itself, so the check does not need the group row.
fn check_global_manage_access(auth: &AuthUser) -> bool {
    is_global_admin(auth)
}

/// Check global outcome group manage access: global admin only.
async fn check_global_group_manage_access(
    _pool: &PgPool,
    _user_id: i64,
    _group: &LearningOutcomeGroup,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    Ok(is_global_admin(auth))
}

/// Check global outcome group read access.
///
/// Canvas grants `read_global_outcomes` on the site-admin account to **every**
/// logged-in user (`app/models/account.rb:1748-1750`):
///
/// ```ruby
/// # any logged in user can read global outcomes, but must be checked against the site admin
/// given { |user| site_admin? && user }
/// can :read_global_outcomes
/// ```
///
/// The rule only asks that there *is* a user, so the read is not an admin
/// right: a teacher may read the global outcome groups. It is `manage_global_
/// outcomes` — not the read — that the site admin keeps to itself, and the
/// manage check is a separate function.
async fn check_global_group_read_access(
    _pool: &PgPool,
    _user_id: i64,
    _auth: &AuthUser,
) -> Result<bool, ApiError> {
    Ok(true)
}

// ---------------------------------------------------------------------------
// Permission helpers
// ---------------------------------------------------------------------------

fn is_admin(auth: &AuthUser) -> bool {
    auth.role == "admin"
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
    // Canvas' course membership check runs over `not_inactive_by_date`
    // (`app/models/enrollment.rb:1454`), which counts an enrollment whose
    // state is active, invited, completed, pending_invited or pending_active
    // — a *completed* enrollment still counts (the state Canvas'
    // `DELETE /enrollments/:id` leaves behind, `app/models/enrollment.rb:957`)
    // and an *inactive* one does not.
    let row: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM enrollments
         WHERE user_id = $1 AND course_id = $2 AND workflow_state IN (
             'active', 'invited', 'completed', 'pending_invited', 'pending_active'
         )
         LIMIT 1",
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

/// Canvas `Account`'s `:read_outcomes` — "any user with an association to this
/// account" (`app/models/account.rb:1754`). The association comes from an
/// `account_users` row or from an enrollment in one of the account's courses.
async fn can_read_outcomes_on_account(
    pool: &PgPool,
    user_id: i64,
    account_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    // Canvas' account policy grants every permission to the users whose
    // `account_users` row permits it (`app/models/account.rb:1692-1714`), and
    // the site admin's membership is in the site admin account, which sits
    // above every account — so the site admin reads every account's
    // outcomes.
    if is_admin(auth) {
        return Ok(true);
    }
    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1
        WHERE EXISTS (
            SELECT 1 FROM account_users au
            WHERE au.user_id = $1 AND au.account_id = $2
        )
        OR EXISTS (
            SELECT 1 FROM enrollments e
            JOIN courses c ON c.id = e.course_id
            WHERE e.user_id = $1 AND c.account_id = $2
        )
        LIMIT 1
        "#,
    )
    .bind(user_id)
    .bind(account_id)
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
    let row: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM enrollments WHERE user_id = $1 AND course_id = $2 AND role = 'teacher' \
         AND workflow_state IN ('active', 'invited', 'completed', 'pending_invited', 'pending_active') \
         LIMIT 1",
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

/// Load an active outcome group or return 404 (Canvas scopes indexes to active groups).
async fn fetch_outcome_group(
    pool: &PgPool,
    group_id: i64,
) -> Result<LearningOutcomeGroup, ApiError> {
    let row: Option<LearningOutcomeGroup> = sqlx::query_as(
        r#"
        SELECT id, course_id, context_type, context_id, parent_outcome_group_id,
               title, description, vendor_guid, workflow_state, created_at, updated_at
        FROM outcome_groups
        WHERE id = $1 AND workflow_state <> 'deleted'
        "#,
    )
    .bind(group_id)
    .fetch_optional(pool)
    .await?;
    row.ok_or(ApiError::NotFound)
}

/// Canvas `read_outcomes`: enrolled in the owning course, admin, or admin for
/// global (account) groups.
async fn check_group_read_access(
    pool: &PgPool,
    user_id: i64,
    group: &LearningOutcomeGroup,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    match group.course_id {
        Some(course_id) => check_enrolled_or_admin(pool, user_id, course_id, auth).await,
        None => Ok(is_admin(auth)),
    }
}

/// Canvas `manage_outcomes`: teacher in the owning course, admin, or admin for
/// global (account) groups.
async fn check_group_manage_access(
    pool: &PgPool,
    user_id: i64,
    group: &LearningOutcomeGroup,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    match group.course_id {
        Some(course_id) => check_teacher_or_admin(pool, user_id, course_id, auth).await,
        None => Ok(is_admin(auth)),
    }
}

async fn check_teacher_or_admin_for_group(
    pool: &PgPool,
    user_id: i64,
    group_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    let group = fetch_outcome_group(pool, group_id).await?;
    check_group_manage_access(pool, user_id, &group, auth).await
}

/// Depth cap for account-tree walks (same guard as star-accounts).
const MAX_ACCOUNT_TREE_DEPTH: i64 = 10;

/// Canvas' `manage_outcomes` right.
///
/// The right is an account right (`app/models/account.rb:2344`) and the
/// built-in course roles do not carry it: the recorded corpus answers 403 for
/// a course teacher and for an admin of the course' own account. The port
/// therefore holds the right on the root account, which is where Canvas holds
/// it for the global outcome groups.
fn can_manage_outcomes(auth: &AuthUser) -> bool {
    is_global_admin(auth)
}

/// Is the user an admin of this specific account?
async fn is_account_admin(pool: &PgPool, user_id: i64, account_id: i64) -> Result<bool, ApiError> {
    let row: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM account_users WHERE account_id = $1 AND user_id = $2 LIMIT 1",
    )
    .bind(account_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

/// Canvas `read_outcomes` / `manage_outcomes` on an account: global admin, or
/// an admin of the account itself or any ancestor account.
async fn can_access_account(
    pool: &PgPool,
    user_id: i64,
    account_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }

    let mut current = Some(account_id);
    let mut depth = 0;
    while let Some(id) = current {
        if depth >= MAX_ACCOUNT_TREE_DEPTH {
            return Ok(false);
        }
        depth += 1;
        if is_account_admin(pool, user_id, id).await? {
            return Ok(true);
        }
        let parent: Option<(Option<i64>,)> =
            sqlx::query_as("SELECT parent_account_id FROM accounts WHERE id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await?;
        current = parent.and_then(|(parent_id,)| parent_id);
    }

    Ok(false)
}

/// Canvas `context.root_outcome_group`: the context's active root group,
/// created on first access (titled after the context, like Canvas).
///
/// The upsert is backed by the partial unique index from migration 0059, so
/// concurrent requests converge on a single row; a soft-deleted root is
/// revived rather than duplicated.
async fn ensure_root_outcome_group(
    pool: &PgPool,
    context_type: &str,
    context_id: i64,
    title: &str,
) -> Result<LearningOutcomeGroup, ApiError> {
    let course_id = (context_type == "Course").then_some(context_id);
    let row: LearningOutcomeGroup = sqlx::query_as(
        r#"
        INSERT INTO outcome_groups
            (course_id, context_type, context_id, title, root_group)
        VALUES ($1, $2, $3, $4, TRUE)
        ON CONFLICT (context_type, context_id) WHERE root_group
        DO UPDATE SET workflow_state = 'active', updated_at = now()
        RETURNING id, course_id, context_type, context_id, parent_outcome_group_id,
                  title, description, vendor_guid, workflow_state, created_at, updated_at
        "#,
    )
    .bind(course_id)
    .bind(context_type)
    .bind(context_id)
    .bind(title)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

/// The root group of a context, read the way Canvas reads it.
///
/// Canvas `LearningOutcomeGroup.find_or_create_root(context, force)`
/// (`app/models/learning_outcome_group.rb:306-325`) takes the first ACTIVE
/// group of `LearningOutcomeGroup.for_context(context)` (`:302-304`) whose
/// parent is nil (`scope :root`, `:300`). The port's global scope is
/// `context_type = 'Global'`, the equivalent of Canvas' `context_id IS NULL`
/// (`:298`), so the global scope is read by `context_type` alone.
///
/// The lowest id wins when the scope holds more than one root, so the answer
/// does not depend on the order the rows come back in.
async fn fetch_context_root_outcome_group(
    pool: &PgPool,
    context_type: &str,
    context_id: Option<i64>,
) -> Result<Option<LearningOutcomeGroup>, ApiError> {
    let row: Option<LearningOutcomeGroup> = sqlx::query_as(
        r#"
        SELECT id, course_id, context_type, context_id, parent_outcome_group_id,
               title, description, vendor_guid, workflow_state, created_at, updated_at
        FROM outcome_groups
        WHERE context_type = $1
          AND ($2::bigint IS NULL OR context_id = $2)
          AND parent_outcome_group_id IS NULL
          AND workflow_state <> 'deleted'
        ORDER BY id ASC
        LIMIT 1
        "#,
    )
    .bind(context_type)
    .bind(context_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// The root group of a context, created only when the scope holds none.
///
/// The READ comes first on purpose. Canvas builds the root when the scope has
/// none (`app/models/learning_outcome_group.rb:311-322`), but a root the port
/// builds gets its id from the sequence, and the sequence moves with whatever
/// else the session inserted — so the redirect's target would move with the
/// order the corpus runs in. Reading the seeded row keeps the answer the same
/// in every order.
pub(crate) async fn fetch_or_create_context_root_outcome_group(
    pool: &PgPool,
    context_type: &str,
    context_id: Option<i64>,
    title: &str,
) -> Result<LearningOutcomeGroup, ApiError> {
    if let Some(group) = fetch_context_root_outcome_group(pool, context_type, context_id).await? {
        return Ok(group);
    }
    ensure_root_outcome_group(pool, context_type, context_id.unwrap_or(0), title).await
}

// ---------------------------------------------------------------------------
// Canvas' outcome-group and outcome-link JSON
//
// Canvas renders an outcome group through `outcome_group_json`
// (`lib/api/v1/outcome.rb:114-136`) and an outcome link through
// `outcome_link_json` (`:153-190`). The port answered its own row shape
// before; the bodies below are the ones Canvas sends, field for field.
//
// The field ORDER is part of the contract, and `serde_json` is built here
// without its `preserve_order` feature — a `serde_json::Value` would be
// serialized with its keys in alphabetical order. These are therefore
// derived structs, whose field order is the declaration order, and the
// handlers return them typed rather than boxed into a `Value`.
// ---------------------------------------------------------------------------

/// Canvas `outcome_group_json` in the abbreviated style: the group's id,
/// title and vendor guid, the three URLs, and `can_edit`
/// (`lib/api/v1/outcome.rb:114-125`).
///
/// The abbreviated style is what a group is rendered as when it is nested in
/// another object — a link's `outcome_group` (`:160-165`) and a subgroup
/// (`app/controllers/outcome_groups_api_controller.rb:610`).
#[derive(Debug, Clone, Serialize)]
pub struct OutcomeGroupAbbrevJson {
    pub id: i64,
    pub title: String,
    pub vendor_guid: Option<String>,
    pub url: String,
    pub subgroups_url: String,
    pub outcomes_url: String,
    pub can_edit: bool,
}

/// Canvas `outcome_group_json` in the full style: the abbreviated fields plus
/// `import_url`, the parent group (only when the group has one), the context
/// and the description (`lib/api/v1/outcome.rb:126-134`).
#[derive(Debug, Clone, Serialize)]
pub struct OutcomeGroupJson {
    pub id: i64,
    pub title: String,
    pub vendor_guid: Option<String>,
    pub url: String,
    pub subgroups_url: String,
    pub outcomes_url: String,
    pub can_edit: bool,
    pub import_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_outcome_group: Option<OutcomeGroupAbbrevJson>,
    pub context_id: Option<i64>,
    pub context_type: Option<String>,
    pub description: Option<String>,
}

/// The learning outcome columns Canvas' `outcome_json` reads
/// (`lib/api/v1/outcome.rb:70-74`).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OutcomeJsonRow {
    pub id: i64,
    pub context_type: Option<String>,
    pub context_id: Option<i64>,
    pub vendor_guid: Option<String>,
    pub display_name: Option<String>,
    pub title: String,
}

/// Canvas `outcome_json` in the abbreviated style: the id, the context, the
/// vendor guid, the display name and the title, then the URL, `can_edit` and
/// `has_updateable_rubrics` (`lib/api/v1/outcome.rb:61-74`).
#[derive(Debug, Clone, Serialize)]
pub struct OutcomeJson {
    pub id: i64,
    pub context_type: Option<String>,
    pub context_id: Option<i64>,
    pub vendor_guid: Option<String>,
    pub display_name: Option<String>,
    pub title: String,
    pub url: String,
    pub can_edit: bool,
    pub has_updateable_rubrics: bool,
}

/// Canvas `outcome_link_json` (`lib/api/v1/outcome.rb:153-190`).
///
/// `quiz_lti` is not a column of the link: `ContentTag#as_json` always adds
/// it (`app/models/content_tag.rb:795-806`), and it is false for a link to
/// an outcome, because the tag's content is a `LearningOutcome` and not an
/// `Assignment`.
///
/// `can_unlink` is only present while the link is alive: Canvas sets it
/// `unless outcome_link.deleted?` (`:176-183`), so the answer to an unlink
/// carries no `can_unlink` key at all.
#[derive(Debug, Clone, Serialize)]
pub struct OutcomeLinkJson {
    pub context_type: Option<String>,
    pub context_id: Option<i64>,
    pub quiz_lti: bool,
    pub url: String,
    pub outcome_group: OutcomeGroupAbbrevJson,
    pub outcome: OutcomeJson,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_unlink: Option<bool>,
    pub assessed: bool,
}

/// Canvas routes a group under the context that owns it
/// (`lib/api/v1/outcome.rb:115-119`): a course, an account, or the global
/// scope when the group has no context.
///
/// The port's global scope is `context_type = 'Global'`, the equivalent of
/// Canvas' `context_id IS NULL` (`app/models/learning_outcome_group.rb:298`),
/// so a global group is addressed under `/api/v1/global/outcome_groups`.
fn outcome_group_url_prefix(group: &LearningOutcomeGroup) -> String {
    match group.context_type.as_str() {
        "Course" => match group.context_id.or(group.course_id) {
            Some(course_id) => format!("/api/v1/courses/{course_id}/outcome_groups"),
            None => "/api/v1/global/outcome_groups".to_string(),
        },
        "Account" => match group.context_id {
            Some(account_id) => format!("/api/v1/accounts/{account_id}/outcome_groups"),
            None => "/api/v1/global/outcome_groups".to_string(),
        },
        _ => "/api/v1/global/outcome_groups".to_string(),
    }
}

/// The four URLs Canvas builds for a group: the group itself, its subgroups,
/// its outcomes and its import (`lib/api/v1/outcome.rb:117-119,127`).
fn outcome_group_urls(group: &LearningOutcomeGroup) -> (String, String, String, String) {
    let base = format!("{}/{}", outcome_group_url_prefix(group), group.id);
    (
        base.clone(),
        format!("{base}/subgroups"),
        format!("{base}/outcomes"),
        format!("{base}/import"),
    )
}

/// The context Canvas reports for a group (`lib/api/v1/outcome.rb:131-132`):
/// a course or an account names itself, and a global group has none — its
/// `context_type` and `context_id` columns are NULL in Canvas
/// (`app/models/learning_outcome_group.rb:311-322` builds the global root
/// without a context).
fn outcome_group_context(group: &LearningOutcomeGroup) -> (Option<i64>, Option<String>) {
    match group.context_type.as_str() {
        "Course" => (
            group.context_id.or(group.course_id),
            Some("Course".to_string()),
        ),
        "Account" => (group.context_id, Some("Account".to_string())),
        _ => (None, None),
    }
}

/// Canvas' account chain entry
/// (`app/controllers/outcome_groups_api_controller.rb:388-398`).
///
/// This is not an `outcome_group_json`: the chain answers the account's own
/// name, a fixed description and `dontImport`.
#[derive(Debug, Clone, Serialize)]
pub struct AccountChainJson {
    pub id: i64,
    pub title: String,
    pub description: String,
    #[serde(rename = "dontImport")]
    pub dont_import: bool,
    pub url: String,
    pub subgroups_url: String,
    pub outcomes_url: String,
}

/// The account chain, the way Canvas builds it: the account itself and then
/// its ancestors (`Account.account_chain`, `app/models/account.rb:1173-1196`).
async fn fetch_account_chain(
    pool: &PgPool,
    account_id: i64,
) -> Result<Vec<(i64, String)>, ApiError> {
    let mut chain: Vec<(i64, String)> = Vec::new();
    let mut current = Some(account_id);
    while let Some(id) = current {
        let row: Option<(i64, String, Option<i64>)> =
            sqlx::query_as("SELECT id, name, parent_account_id FROM accounts WHERE id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await?;
        let Some((id, name, parent_account_id)) = row else {
            break;
        };
        chain.push((id, name));
        current = parent_account_id;
    }
    Ok(chain)
}

/// The account chain rendered the way Canvas renders it.
///
/// Each entry carries the account's ROOT outcome group
/// (`root_outcome_group`, `lib/learning_outcome_context.rb:84-86`).
async fn account_chain_json(
    pool: &PgPool,
    chain: &[(i64, String)],
) -> Result<Vec<AccountChainJson>, ApiError> {
    let mut rows = Vec::with_capacity(chain.len());
    for (account_id, name) in chain {
        let root =
            fetch_or_create_context_root_outcome_group(pool, "Account", Some(*account_id), name)
                .await?;
        let base = format!("/api/v1/accounts/{account_id}/outcome_groups/{}", root.id);
        rows.push(AccountChainJson {
            id: root.id,
            title: name.clone(),
            description: "Account level outcomes group.".to_string(),
            dont_import: true,
            url: base.clone(),
            subgroups_url: format!("{base}/subgroups"),
            outcomes_url: format!("{base}/outcomes"),
        });
    }
    Ok(rows)
}

/// Canvas `outcome_group_json` in the abbreviated style.
fn outcome_group_abbrev_json(
    group: &LearningOutcomeGroup,
    can_edit: bool,
) -> OutcomeGroupAbbrevJson {
    let (url, subgroups_url, outcomes_url, _) = outcome_group_urls(group);
    OutcomeGroupAbbrevJson {
        id: group.id,
        title: group.title.clone(),
        vendor_guid: group.vendor_guid.clone(),
        url,
        subgroups_url,
        outcomes_url,
        can_edit,
    }
}

/// A group by id, including the soft-deleted ones.
///
/// Canvas' `belongs_to :learning_outcome_group` carries no default scope, so
/// a parent that was deleted is still rendered in its child's JSON.
async fn fetch_outcome_group_including_deleted(
    pool: &PgPool,
    group_id: i64,
) -> Result<LearningOutcomeGroup, ApiError> {
    let row: Option<LearningOutcomeGroup> = sqlx::query_as(
        r#"
        SELECT id, course_id, context_type, context_id, parent_outcome_group_id,
               title, description, vendor_guid, workflow_state, created_at, updated_at
        FROM outcome_groups
        WHERE id = $1
        "#,
    )
    .bind(group_id)
    .fetch_optional(pool)
    .await?;
    row.ok_or(ApiError::NotFound)
}

/// Canvas `outcome_group_json` in the full style.
///
/// The parent group is read from the database and rendered in the abbreviated
/// style, the way Canvas does (`lib/api/v1/outcome.rb:128-130`).
pub(crate) async fn outcome_group_json(
    pool: &PgPool,
    group: &LearningOutcomeGroup,
    can_edit: bool,
) -> Result<OutcomeGroupJson, ApiError> {
    let (url, subgroups_url, outcomes_url, import_url) = outcome_group_urls(group);
    let parent_outcome_group = match group.parent_outcome_group_id {
        Some(parent_id) => {
            let parent = fetch_outcome_group_including_deleted(pool, parent_id).await?;
            Some(outcome_group_abbrev_json(&parent, can_edit))
        }
        None => None,
    };
    let (context_id, context_type) = outcome_group_context(group);
    Ok(OutcomeGroupJson {
        id: group.id,
        title: group.title.clone(),
        vendor_guid: group.vendor_guid.clone(),
        url,
        subgroups_url,
        outcomes_url,
        can_edit,
        import_url,
        parent_outcome_group,
        context_id,
        context_type,
        description: group.description.clone(),
    })
}

/// Canvas `outcome_json` in the abbreviated style.
fn outcome_json(row: &OutcomeJsonRow, can_edit: bool, has_updateable_rubrics: bool) -> OutcomeJson {
    OutcomeJson {
        id: row.id,
        context_type: row.context_type.clone(),
        context_id: row.context_id,
        vendor_guid: row.vendor_guid.clone(),
        display_name: row.display_name.clone(),
        title: row.title.clone(),
        url: format!("/api/v1/outcomes/{}", row.id),
        can_edit,
        has_updateable_rubrics,
    }
}

/// Canvas' `can_edit` for an outcome: `manage_outcomes` on the outcome's own
/// context, or the site admin's `manage_global_outcomes` for an outcome that
/// has no context (`lib/api/v1/outcome.rb:62-68`).
async fn outcome_can_edit(
    pool: &PgPool,
    auth: &AuthUser,
    outcome: &OutcomeJsonRow,
) -> Result<bool, ApiError> {
    match (outcome.context_type.as_deref(), outcome.context_id) {
        (Some("Course"), Some(course_id)) => {
            check_teacher_or_admin(pool, auth.id, course_id, auth).await
        }
        (Some("Account"), Some(account_id)) => {
            can_access_account(pool, auth.id, account_id, auth).await
        }
        _ => Ok(is_global_admin(auth)),
    }
}

/// Canvas `outcome.updateable_rubrics?` (`app/models/learning_outcome.rb:534-536`)
/// asks whether a rubric is aligned to the outcome. The port's alignment is
/// the `rubric_associations` row whose association is the outcome, so that
/// row is what the port counts.
async fn outcome_has_updateable_rubrics(pool: &PgPool, outcome_id: i64) -> Result<bool, ApiError> {
    let has: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM rubric_associations ra
            JOIN rubrics r ON r.id = ra.rubric_id
            WHERE ra.association_type = 'LearningOutcome'
              AND ra.association_id = $1
              AND r.workflow_state = 'active'
        )
        "#,
    )
    .bind(outcome_id)
    .fetch_one(pool)
    .await?;
    Ok(has)
}

/// Canvas `outcome_link_json` (`lib/api/v1/outcome.rb:153-190`).
///
/// The link's URL is built from the context that owns it, so a course link
/// resolves under `/courses` and an account link under `/accounts`.
fn outcome_link_json(
    link: &LearningOutcomeLink,
    group: &OutcomeGroupAbbrevJson,
    outcome: &OutcomeJson,
    can_unlink: Option<bool>,
    assessed: bool,
) -> OutcomeLinkJson {
    let url = match (link.context_type.as_str(), link.context_id) {
        ("Course", Some(context_id)) => format!(
            "/api/v1/courses/{context_id}/outcome_groups/{}/outcomes/{}",
            link.outcome_group_id, link.outcome_id
        ),
        ("Account", Some(context_id)) => format!(
            "/api/v1/accounts/{context_id}/outcome_groups/{}/outcomes/{}",
            link.outcome_group_id, link.outcome_id
        ),
        _ => format!(
            "/api/v1/global/outcome_groups/{}/outcomes/{}",
            link.outcome_group_id, link.outcome_id
        ),
    };
    OutcomeLinkJson {
        context_type: Some(link.context_type.clone()),
        context_id: link.context_id,
        quiz_lti: false,
        url,
        outcome_group: group.clone(),
        outcome: outcome.clone(),
        can_unlink,
        assessed,
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

// --- Outcome Groups ---

/// POST /courses/{courseId}/outcome_groups → 201
async fn create_outcome_group(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<CreateOutcomeGroup>,
) -> Result<(StatusCode, Json<OutcomeGroupJson>), ApiError> {
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if payload.title.trim().is_empty() {
        return Err(ApiError::Validation("title is required".into()));
    }

    // Canvas has no `POST /courses/{id}/outcome_groups` route. Every group it
    // creates is a CHILD of an existing group
    // (`app/controllers/outcome_groups_api_controller.rb:654`,
    // `@outcome_group.child_outcome_groups.build`), so the port's route
    // creates the group under the course's ROOT group.
    //
    // That is what makes the update's parentage rule
    // (`app/controllers/outcome_groups_api_controller.rb:275-278`) safe here:
    // a group without a parent is the root, and the root is the one group
    // Canvas refuses to update. A group the port creates is never parentless,
    // so the port can still rename a group it created itself.
    let name: Option<String> = sqlx::query_scalar("SELECT name FROM courses WHERE id = $1")
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;
    let name = name.ok_or(ApiError::NotFound)?;
    let root =
        fetch_or_create_context_root_outcome_group(&state.db, "Course", Some(course_id), &name)
            .await?;

    let row: LearningOutcomeGroup = sqlx::query_as(
        r#"
        INSERT INTO outcome_groups
            (course_id, context_type, context_id, parent_outcome_group_id,
             title, description, vendor_guid)
        VALUES ($1, 'Course', $1, $5, $2, $3, $4)
        RETURNING id, course_id, context_type, context_id, parent_outcome_group_id,
                  title, description, vendor_guid, workflow_state, created_at, updated_at
        "#,
    )
    .bind(course_id)
    .bind(&payload.title)
    .bind(&payload.description)
    .bind(&payload.vendor_guid)
    .bind(root.id)
    .fetch_one(&state.db)
    .await?;

    let can_edit = check_group_manage_access(&state.db, auth.id, &row, &auth).await?;
    Ok((
        StatusCode::CREATED,
        Json(outcome_group_json(&state.db, &row, can_edit).await?),
    ))
}

/// GET /courses/{courseId}/outcome_groups (enrolled)
async fn list_outcome_groups(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<OutcomeGroupJson>>, ApiError> {
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let rows: Vec<LearningOutcomeGroup> = sqlx::query_as(
        r#"
        SELECT id, course_id, context_type, context_id, parent_outcome_group_id,
               title, description, vendor_guid, workflow_state, created_at, updated_at
        FROM outcome_groups
        WHERE course_id = $1 AND workflow_state = 'active'
        ORDER BY created_at ASC, id ASC
        "#,
    )
    .bind(course_id)
    .fetch_all(&state.db)
    .await?;

    // Canvas' `can_edit` for a group is `manage_outcomes` on the group's own
    // context (`lib/api/v1/outcome.rb:120-125`), so a student who may read the
    // course's groups still gets `can_edit: false`.
    let can_edit = check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await?;

    let mut payload = Vec::with_capacity(rows.len());
    for group in &rows {
        payload.push(outcome_group_json(&state.db, group, can_edit).await?);
    }
    Ok(Json(payload))
}

/// GET /accounts/{accountId}/outcome_groups (account admin)
///
/// Canvas `index` for account contexts: every active Account group owned by
/// the account. `can_edit` is true for the account admins allowed to manage
/// them.
async fn list_account_outcome_groups(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<OutcomeGroupJson>>, ApiError> {
    // Canvas resolves the context first, so an unknown account is 404 even
    // for admins.
    let account_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM accounts WHERE id = $1 AND workflow_state <> 'deleted')",
    )
    .bind(account_id)
    .fetch_one(&state.db)
    .await?;
    if !account_exists {
        return Err(ApiError::NotFound);
    }

    // Canvas reads the account's outcomes with `:read_outcomes`
    // (`app/controllers/outcome_groups_api_controller.rb`), which any user
    // with an association to the account holds.
    let can_read = can_read_outcomes_on_account(&state.db, auth.id, account_id, &auth).await?;
    if !can_read {
        return Err(ApiError::Forbidden);
    }
    let can_manage = can_access_account(&state.db, auth.id, account_id, &auth).await?;

    let rows: Vec<LearningOutcomeGroup> = sqlx::query_as(
        r#"
        SELECT id, course_id, context_type, context_id, parent_outcome_group_id,
               title, description, vendor_guid, workflow_state, created_at, updated_at
        FROM outcome_groups
        WHERE context_type = 'Account'
          AND context_id = $1
          AND workflow_state = 'active'
        ORDER BY id ASC
        "#,
    )
    .bind(account_id)
    .fetch_all(&state.db)
    .await?;

    let mut payload = Vec::with_capacity(rows.len());
    for group in &rows {
        payload.push(outcome_group_json(&state.db, group, can_manage).await?);
    }
    Ok(Json(payload))
}

/// GET /outcome_groups/{id} (enrolled)
async fn show_outcome_group(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<OutcomeGroupJson>, ApiError> {
    let group = fetch_outcome_group(&state.db, group_id).await?;
    if !check_group_read_access(&state.db, auth.id, &group, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let can_edit = check_group_manage_access(&state.db, auth.id, &group, &auth).await?;
    Ok(Json(outcome_group_json(&state.db, &group, can_edit).await?))
}

/// GET /courses/{courseId}/outcome_groups/{id} (enrolled)
///
/// Canvas scopes the lookup to the context (`context_outcome_groups.find`), so
/// a group owned by another course is 404, not 403.
async fn show_course_outcome_group(
    State(state): State<AppState>,
    Path((course_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<OutcomeGroupJson>, ApiError> {
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let group = fetch_course_outcome_group(&state.db, course_id, group_id).await?;

    let can_edit = check_group_manage_access(&state.db, auth.id, &group, &auth).await?;
    Ok(Json(outcome_group_json(&state.db, &group, can_edit).await?))
}

/// GET /courses/{courseId}/root_outcome_group (enrolled)
///
/// Canvas `OutcomeGroupsApiController#redirect`
/// (`app/controllers/outcome_groups_api_controller.rb:154-163`) answers 302
/// with the root group's canonical URL and an empty body. Rails' `redirect_to`
/// makes the location absolute with the host the request arrived on.
async fn root_outcome_group(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    headers: axum::http::HeaderMap,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let name: Option<String> = sqlx::query_scalar("SELECT name FROM courses WHERE id = $1")
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;
    let name = name.ok_or(ApiError::NotFound)?;

    let group =
        fetch_or_create_context_root_outcome_group(&state.db, "Course", Some(course_id), &name)
            .await?;
    // The redirect answers an EMPTY body, so the group's `can_edit` never
    // reaches the client — but the manage check still runs.
    check_group_manage_access(&state.db, auth.id, &group, &auth).await?;
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost");
    let location = format!(
        "http://{host}/api/v1/courses/{course_id}/outcome_groups/{}",
        group.id
    );

    Ok(Response::builder()
        .status(StatusCode::FOUND)
        .header(LOCATION, location)
        .header(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")
        .body(axum::body::Body::empty())
        .expect("the redirect response is well formed"))
}

/// PUT /outcome_groups/{id} (teacher)
///
/// Canvas semantics: omitted fields are left unchanged; a new parent must
/// belong to the same context and must not create a cycle.
async fn update_outcome_group(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
    payload: Option<Json<UpdateOutcomeGroup>>,
) -> Result<Json<OutcomeGroupJson>, ApiError> {
    let group = fetch_outcome_group(&state.db, group_id).await?;
    if !check_group_manage_access(&state.db, auth.id, &group, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let payload = payload.map(|Json(fields)| fields).unwrap_or_default();
    apply_outcome_group_update(&state.db, group, payload).await
}

/// Shared update body for the unscoped and context-scoped Canvas `update`
/// actions: validate the parent, persist the provided fields, re-render.
async fn apply_outcome_group_update(
    pool: &PgPool,
    group: LearningOutcomeGroup,
    payload: UpdateOutcomeGroup,
) -> Result<Json<OutcomeGroupJson>, ApiError> {
    let group_id = group.id;

    // Canvas' `update` refuses a group without a parent before it writes
    // anything (`app/controllers/outcome_groups_api_controller.rb:275-278`):
    //
    //   @outcome_group = context_outcome_groups.find(params[:id])
    //   if @outcome_group.learning_outcome_group_id.nil?
    //     render json: "error".to_json, status: :bad_request
    //     return
    //   end
    //
    // The refusal is the same rule the delete uses: a group without a parent
    // is the context's ROOT, and the root is the one group Canvas will not
    // rename. It is safe here because the port's own creation makes a CHILD
    // of the course's root (`create_outcome_group`), so the port can still
    // rename a group it created itself.
    refuse_root_group_change(&group)?;

    if payload
        .title
        .as_deref()
        .is_some_and(|title| title.trim().is_empty())
    {
        return Err(ApiError::Validation("title cannot be blank".into()));
    }

    if let Some(parent_id) = payload.parent_outcome_group_id {
        if parent_id == group_id {
            return Err(ApiError::BadRequest(
                "cannot move an outcome group under itself".into(),
            ));
        }

        let parent: Option<(i64, Option<i64>, String)> = sqlx::query_as(
            "SELECT id, course_id, workflow_state FROM outcome_groups WHERE id = $1",
        )
        .bind(parent_id)
        .fetch_optional(pool)
        .await?;
        let (_, parent_course_id, parent_state) = parent.ok_or(ApiError::NotFound)?;
        if parent_state == "deleted" {
            return Err(ApiError::NotFound);
        }
        if parent_course_id != group.course_id {
            return Err(ApiError::BadRequest(
                "parent outcome group must belong to the same context".into(),
            ));
        }

        let in_subtree: bool = sqlx::query_scalar(
            r#"
            WITH RECURSIVE subtree AS (
                SELECT id FROM outcome_groups WHERE id = $1
                UNION ALL
                SELECT child.id
                FROM outcome_groups child
                JOIN subtree ON child.parent_outcome_group_id = subtree.id
            )
            SELECT EXISTS (SELECT 1 FROM subtree WHERE id = $2)
            "#,
        )
        .bind(group_id)
        .bind(parent_id)
        .fetch_one(pool)
        .await?;
        if in_subtree {
            return Err(ApiError::BadRequest(
                "cannot move an outcome group under its own descendant".into(),
            ));
        }
    }

    let row: Option<LearningOutcomeGroup> = sqlx::query_as(
        r#"
        UPDATE outcome_groups
        SET title = COALESCE($2, title),
            description = COALESCE($3, description),
            vendor_guid = COALESCE($4, vendor_guid),
            parent_outcome_group_id = COALESCE($5, parent_outcome_group_id),
            updated_at = now()
        WHERE id = $1 AND workflow_state <> 'deleted'
        RETURNING id, course_id, context_type, context_id, parent_outcome_group_id,
                  title, description, vendor_guid, workflow_state, created_at, updated_at
        "#,
    )
    .bind(group_id)
    .bind(payload.title.as_deref())
    .bind(payload.description.as_deref())
    .bind(payload.vendor_guid.as_deref())
    .bind(payload.parent_outcome_group_id)
    .fetch_optional(pool)
    .await?;

    let row = row.ok_or(ApiError::NotFound)?;
    Ok(Json(outcome_group_json(pool, &row, true).await?))
}

/// Does the account exist and is it not deleted?
async fn account_exists(pool: &PgPool, account_id: i64) -> Result<bool, ApiError> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM accounts WHERE id = $1 AND workflow_state <> 'deleted')",
    )
    .bind(account_id)
    .fetch_one(pool)
    .await?;
    Ok(exists)
}

/// Canvas `context_outcome_groups.find`: a group outside the URL's context is
/// 404, not 403.
async fn fetch_account_outcome_group(
    pool: &PgPool,
    account_id: i64,
    group_id: i64,
) -> Result<LearningOutcomeGroup, ApiError> {
    let group = fetch_outcome_group(pool, group_id).await?;
    if group.context_type != "Account" || group.context_id != Some(account_id) {
        return Err(ApiError::NotFound);
    }
    Ok(group)
}

/// Canvas `context_outcome_groups.find` for a course context.
///
/// `course.learning_outcome_groups` is `has_many :learning_outcome_groups,
/// as: :context` (`lib/learning_outcome_context.rb:26`), so the scope is
/// *the group's context is this course*: `context_type = 'Course'` and
/// `context_id = course_id`. A global group or an account's group under a
/// course's URL is 404, not 403.
async fn fetch_course_outcome_group(
    pool: &PgPool,
    course_id: i64,
    group_id: i64,
) -> Result<LearningOutcomeGroup, ApiError> {
    let group = fetch_outcome_group(pool, group_id).await?;
    if group.context_type != "Course" || group.context_id != Some(course_id) {
        return Err(ApiError::NotFound);
    }
    Ok(group)
}

/// Canvas refuses to change a context's **root** outcome group.
///
/// Both actions carry the same check — `update`
/// (`app/controllers/outcome_groups_api_controller.rb:275-278`) and `destroy`
/// (`:317-320`):
///
/// ```ruby
/// if @outcome_group.learning_outcome_group_id.nil?
///   render json: "error".to_json, status: :bad_request
///   return
/// end
/// ```
///
/// `learning_outcome_group_id` is the group's **parent**: a group without one
/// is its context's root. The port's `parent_outcome_group_id` is the same
/// column. The refusal comes before the change, so the group and its outcome
/// links are left exactly as they were — this is the "a refused delete
/// preserves the group and its links" half of the contract.
///
/// Canvas' `destroy` is one action for all three contexts (course, account
/// and global), so the rule is the same for each of them.
///
/// The port also carries a `root_group` marker column (migration 0059) for the
/// lazily created context root, but Canvas' rule is the *parent*: every group
/// Canvas creates is a child (`child_outcome_groups.build`,
/// `outcome_groups_api_controller.rb:654`), so a group without a parent is the
/// root. The marker says which parentless group was the one Canvas created;
/// the parent says whether a group is a root at all.
fn refuse_root_group_change(group: &LearningOutcomeGroup) -> Result<(), ApiError> {
    if group.parent_outcome_group_id.is_none() {
        return Err(ApiError::Canvas {
            status: StatusCode::BAD_REQUEST,
            body: "\"error\"".to_string(),
        });
    }
    Ok(())
}

/// Canvas `#destroy` for context-scoped routes: soft-delete and render the
/// deleted group (200), unlike the legacy unscoped DELETE which returns 204.
async fn destroy_scoped_outcome_group(
    pool: &PgPool,
    group: LearningOutcomeGroup,
) -> Result<Json<OutcomeGroupJson>, ApiError> {
    refuse_root_group_change(&group)?;

    let row: Option<LearningOutcomeGroup> = sqlx::query_as(
        r#"
        UPDATE outcome_groups
        SET workflow_state = 'deleted', updated_at = now()
        WHERE id = $1 AND workflow_state <> 'deleted'
        RETURNING id, course_id, context_type, context_id, parent_outcome_group_id,
                  title, description, vendor_guid, workflow_state, created_at, updated_at
        "#,
    )
    .bind(group.id)
    .fetch_optional(pool)
    .await?;
    let row = row.ok_or(ApiError::NotFound)?;
    Ok(Json(outcome_group_json(pool, &row, true).await?))
}

/// GET /accounts/{accountId}/outcome_groups/{id} (account admin)
async fn show_account_outcome_group(
    State(state): State<AppState>,
    Path((account_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<OutcomeGroupJson>, ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    // Canvas reads the account's outcomes with `:read_outcomes`
    // (`app/models/account.rb:1754`) — any user with an association to the
    // account holds it.
    if !can_read_outcomes_on_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let can_manage = can_access_account(&state.db, auth.id, account_id, &auth).await?;

    let group = fetch_account_outcome_group(&state.db, account_id, group_id).await?;
    Ok(Json(
        outcome_group_json(&state.db, &group, can_manage).await?,
    ))
}

/// PUT /accounts/{accountId}/outcome_groups/{id} (account admin)
async fn update_account_outcome_group(
    State(state): State<AppState>,
    Path((account_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
    payload: Option<Json<UpdateOutcomeGroup>>,
) -> Result<Json<OutcomeGroupJson>, ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let group = fetch_account_outcome_group(&state.db, account_id, group_id).await?;
    let payload = payload.map(|Json(fields)| fields).unwrap_or_default();
    apply_outcome_group_update(&state.db, group, payload).await
}

/// DELETE /accounts/{accountId}/outcome_groups/{id} (account admin)
async fn delete_account_outcome_group(
    State(state): State<AppState>,
    Path((account_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<OutcomeGroupJson>, ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let group = fetch_account_outcome_group(&state.db, account_id, group_id).await?;
    destroy_scoped_outcome_group(&state.db, group).await
}

/// GET /accounts/{accountId}/outcome_groups/{id}/subgroups (account admin)
///
/// Canvas `#subgroups`: immediate active children, ordered by title.
async fn list_account_outcome_subgroups(
    State(state): State<AppState>,
    Path((account_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<OutcomeGroupAbbrevJson>>, ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    // Canvas reads the account's outcomes with `:read_outcomes`
    // (`app/models/account.rb:1754`) — any user with an association to the
    // account holds it.
    if !can_read_outcomes_on_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let can_manage = can_access_account(&state.db, auth.id, account_id, &auth).await?;

    let group = fetch_account_outcome_group(&state.db, account_id, group_id).await?;
    let rows: Vec<LearningOutcomeGroup> = sqlx::query_as(
        r#"
        SELECT id, course_id, context_type, context_id, parent_outcome_group_id,
               title, description, vendor_guid, workflow_state, created_at, updated_at
        FROM outcome_groups
        WHERE parent_outcome_group_id = $1 AND workflow_state = 'active'
        ORDER BY title ASC, id ASC
        "#,
    )
    .bind(group.id)
    .fetch_all(&state.db)
    .await?;

    // Canvas' `subgroups` action renders each child in the ABBREVIATED style
    // (`app/controllers/outcome_groups_api_controller.rb:610`).
    let rows: Vec<OutcomeGroupAbbrevJson> = rows
        .iter()
        .map(|child| outcome_group_abbrev_json(child, can_manage))
        .collect();

    Ok(Json(rows))
}

/// PUT /courses/{courseId}/outcome_groups/{id} (teacher)
async fn update_course_outcome_group(
    State(state): State<AppState>,
    Path((course_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
    payload: Option<Json<UpdateOutcomeGroup>>,
) -> Result<Json<OutcomeGroupJson>, ApiError> {
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let group = fetch_course_outcome_group(&state.db, course_id, group_id).await?;
    let payload = payload.map(|Json(fields)| fields).unwrap_or_default();
    apply_outcome_group_update(&state.db, group, payload).await
}

/// DELETE /courses/{courseId}/outcome_groups/{id} (teacher)
async fn delete_course_outcome_group(
    State(state): State<AppState>,
    Path((course_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<OutcomeGroupJson>, ApiError> {
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let group = fetch_course_outcome_group(&state.db, course_id, group_id).await?;
    destroy_scoped_outcome_group(&state.db, group).await
}

/// DELETE /outcome_groups/{id} (teacher) — soft-delete
async fn delete_outcome_group(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    if !check_teacher_or_admin_for_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let result = sqlx::query(
        "UPDATE outcome_groups SET workflow_state = 'deleted', updated_at = now() WHERE id = $1",
    )
    .bind(group_id)
    .execute(&state.db)
    .await?;

    if result.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }

    Ok(StatusCode::NO_CONTENT)
}

// --- Outcomes ---

/// POST /courses/{courseId}/outcomes → 201
async fn create_outcome(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<CreateOutcome>,
) -> Result<(StatusCode, Json<LearningOutcome>), ApiError> {
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if payload.title.trim().is_empty() {
        return Err(ApiError::Validation("title is required".into()));
    }

    let row: LearningOutcome = sqlx::query_as(
        r#"
        INSERT INTO learning_outcomes (title, description, display_name)
        VALUES ($1, $2, $3)
        RETURNING id, title, description, display_name, workflow_state, created_at, updated_at
        "#,
    )
    .bind(&payload.title)
    .bind(&payload.description)
    .bind(&payload.display_name)
    .fetch_one(&state.db)
    .await?;

    Ok((StatusCode::CREATED, Json(row)))
}

/// GET /courses/{courseId}/outcomes (enrolled) — excludes deleted
async fn list_outcomes(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<LearningOutcome>>, ApiError> {
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Outcomes are linked to courses through outcome_groups that have that course_id.
    // We return outcomes that are linked via active links to groups belonging to this course.
    let rows: Vec<LearningOutcome> = sqlx::query_as(
        r#"
        SELECT DISTINCT lo.id, lo.title, lo.description, lo.display_name, lo.workflow_state,
               lo.created_at, lo.updated_at
        FROM learning_outcomes lo
        JOIN outcome_links ol ON ol.outcome_id = lo.id
        JOIN outcome_groups og ON og.id = ol.outcome_group_id
        WHERE og.course_id = $1
          AND og.workflow_state = 'active'
          AND ol.workflow_state = 'active'
          AND lo.workflow_state = 'active'
        ORDER BY lo.created_at ASC
        "#,
    )
    .bind(course_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(rows))
}

// --- Outcome Links ---

/// POST /outcome_groups/{id}/outcomes → 201
///
/// Mirrors Canvas `outcome_groups_api#link`: link an existing outcome
/// (`outcome_id`, optionally relinking from `move_from`) or create and link a
/// new outcome (`title` + optional `display_name` / `description`).
async fn link_outcome_by_group_id(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<LinkOutcome>,
) -> Result<(StatusCode, Json<OutcomeLinkJson>), ApiError> {
    let group = fetch_outcome_group(&state.db, group_id).await?;
    if !check_group_manage_access(&state.db, auth.id, &group, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    link_outcome_core(&state, group, payload, &auth).await
}

/// Shared link/create-and-link body for the outcome-link routes.
///
/// The group is fetched and authorized by the caller, so each context
/// (global, account, course, unscoped) can scope it to its own URL
/// parameters -- Canvas does the same with `context_outcome_groups`
/// (`canvas-src/app/controllers/outcome_groups_api_controller.rb:770-772`),
/// which is `LearningOutcomeGroup.for_context(@context).active` and 404s a
/// group that belongs to a different context.
///
/// Status note: Canvas renders `link` with 200
/// (`outcome_groups_api_controller.rb:553`, no `status:`), while this body has
/// always answered 201 and the crate's tests assert that. All three link forms
/// now share the one status, so the divergence is in one place instead of
/// split between the POST and PUT halves of the same Canvas action.
async fn link_outcome_core(
    state: &AppState,
    group: LearningOutcomeGroup,
    payload: LinkOutcome,
    auth: &AuthUser,
) -> Result<(StatusCode, Json<OutcomeLinkJson>), ApiError> {
    let group_id = group.id;
    let outcome_id = match payload.outcome_id {
        Some(outcome_id) => {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM learning_outcomes WHERE id = $1 AND workflow_state = 'active')",
            )
            .bind(outcome_id)
            .fetch_one(&state.db)
            .await?;
            if !exists {
                return Err(ApiError::NotFound);
            }
            outcome_id
        }
        None => {
            let title = payload
                .title
                .as_deref()
                .ok_or_else(|| ApiError::Validation("outcome_id or title is required".into()))?;
            if title.trim().is_empty() {
                return Err(ApiError::Validation("title cannot be blank".into()));
            }
            let outcome: LearningOutcome = sqlx::query_as(
                r#"
                INSERT INTO learning_outcomes (title, description, display_name)
                VALUES ($1, $2, $3)
                RETURNING id, title, description, display_name, workflow_state, created_at, updated_at
                "#,
            )
            .bind(title)
            .bind(&payload.description)
            .bind(&payload.display_name)
            .fetch_one(&state.db)
            .await?;
            outcome.id
        }
    };

    if let Some(from_group_id) = payload.move_from {
        // Canvas moves the existing link instead of creating a second one.
        let moved: Option<LearningOutcomeLink> = sqlx::query_as(
            r#"
            UPDATE outcome_links
            SET outcome_group_id = $1,
                context_type = $2,
                context_id = $3,
                workflow_state = 'active',
                updated_at = now()
            WHERE outcome_id = $4 AND outcome_group_id = $5
            RETURNING id, outcome_id, outcome_group_id, context_type, context_id, workflow_state
            "#,
        )
        .bind(group_id)
        .bind(&group.context_type)
        .bind(group.context_id)
        .bind(outcome_id)
        .bind(from_group_id)
        .fetch_optional(&state.db)
        .await?;
        let link = moved.ok_or_else(|| ApiError::BadRequest("outcome link not found".into()))?;
        let json = link_response(&state.db, &group, &link, true, Some(true), auth).await?;
        return Ok((StatusCode::OK, Json(json)));
    }

    let link: LearningOutcomeLink = sqlx::query_as(
        r#"
        INSERT INTO outcome_links (outcome_id, outcome_group_id, context_type, context_id)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT (outcome_id, outcome_group_id)
        DO UPDATE SET workflow_state = 'active', updated_at = now()
        RETURNING id, outcome_id, outcome_group_id, context_type, context_id, workflow_state
        "#,
    )
    .bind(outcome_id)
    .bind(group_id)
    .bind(&group.context_type)
    .bind(group.context_id)
    .fetch_one(&state.db)
    .await?;

    let json = link_response(&state.db, &group, &link, true, Some(true), auth).await?;
    Ok((StatusCode::CREATED, Json(json)))
}

/// POST /accounts/{accountId}/outcome_groups/{id}/outcomes → 201
///
/// Account-scoped variant of `link_outcome_by_group_id`. Canvas resolves the
/// context first (`before_action :get_context`,
/// `outcome_groups_api_controller.rb:146`), then applies
/// `can_manage_outcomes`, then looks the group up inside that context
/// (`link`, `:512-514`) -- so a missing account is 404, an unauthorized user
/// 403, and an account-owned group asked for under the wrong account 404.
/// The permission order below copies all three, and mirrors
/// `unlink_account_outcome`, the DELETE route on the same scope.
async fn link_outcome_by_group_id_in_account(
    State(state): State<AppState>,
    Path((account_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<LinkOutcome>,
) -> Result<(StatusCode, Json<OutcomeLinkJson>), ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let group = fetch_account_outcome_group(&state.db, account_id, group_id).await?;
    link_outcome_core(&state, group, payload, &auth).await
}

/// PUT /global/outcome_groups/{id}/outcomes/{outcomeId}
///
/// Canvas' `put .../outcomes/:outcome_id, action: :link`
/// (`canvas-src/config/routes.rb:2549`) names the outcome in the path instead
/// of the body, so this feeds the path value into the same link body. The
/// previous handler here took `Path<i64>` on a two-parameter route, which axum
/// rejects as a mismatched segment count before the handler runs.
async fn link_global_outcome_path(
    State(state): State<AppState>,
    Path((group_id, outcome_id)): Path<(i64, i64)>,
    auth: AuthUser,
    payload: Option<Json<LinkOutcome>>,
) -> Result<(StatusCode, Json<OutcomeLinkJson>), ApiError> {
    // Canvas checks `can_manage_outcomes` before it looks the group up
    // (`app/controllers/outcome_groups_api_controller.rb:516-517`); the global
    // scope is the site admin account's, where the right is the account admin
    // right. A caller without it is refused before the group is resolved.
    if !can_manage_outcomes(&auth) {
        return Err(ApiError::Forbidden);
    }
    let group = fetch_global_outcome_group(&state.db, group_id).await?;
    if !check_global_group_manage_access(&state.db, auth.id, &group, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let mut payload = payload.map(|Json(inner)| inner).unwrap_or_default();
    payload.outcome_id = Some(outcome_id);
    link_outcome_core(&state, group, payload, &auth).await
}

/// PUT /accounts/{accountId}/outcome_groups/{id}/outcomes/{outcomeId}
///
/// Account-scoped form of `link_global_outcome_path`; permission order copied
/// from `unlink_account_outcome`.
async fn link_account_outcome_path(
    State(state): State<AppState>,
    Path((account_id, group_id, outcome_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    payload: Option<Json<LinkOutcome>>,
) -> Result<(StatusCode, Json<OutcomeLinkJson>), ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let group = fetch_account_outcome_group(&state.db, account_id, group_id).await?;
    let mut payload = payload.map(|Json(inner)| inner).unwrap_or_default();
    payload.outcome_id = Some(outcome_id);
    link_outcome_core(&state, group, payload, &auth).await
}

/// PUT /courses/{courseId}/outcome_groups/{id}/outcomes/{outcomeId}
///
/// Course-scoped form: teacher or admin on the course, and the group must
/// belong to that course (`fetch_course_outcome_group`), the same two checks
/// `unlink_course_outcome` makes on its DELETE twin.
async fn link_course_outcome_path(
    State(state): State<AppState>,
    Path((course_id, group_id, outcome_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    payload: Option<Json<LinkOutcome>>,
) -> Result<(StatusCode, Json<OutcomeLinkJson>), ApiError> {
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let group = fetch_course_outcome_group(&state.db, course_id, group_id).await?;
    let mut payload = payload.map(|Json(inner)| inner).unwrap_or_default();
    payload.outcome_id = Some(outcome_id);
    link_outcome_core(&state, group, payload, &auth).await
}

/// Build the Canvas `outcome_link_json` payload for a stored link.
///
/// Canvas renders the link's group in the abbreviated style and the link's
/// outcome in the abbreviated style (`lib/api/v1/outcome.rb:160-167`), and it
/// leaves `can_unlink` out once the link has been deleted (`:176-183`) — which
/// is what the answer to an unlink carries.
async fn link_response(
    pool: &PgPool,
    group: &LearningOutcomeGroup,
    link: &LearningOutcomeLink,
    can_manage: bool,
    can_unlink: Option<bool>,
    auth: &AuthUser,
) -> Result<OutcomeLinkJson, ApiError> {
    let outcome: Option<OutcomeJsonRow> = sqlx::query_as(
        r#"
        SELECT id, context_type, context_id, vendor_guid, display_name, title
        FROM learning_outcomes
        WHERE id = $1
        "#,
    )
    .bind(link.outcome_id)
    .fetch_optional(pool)
    .await?;
    let outcome = outcome.ok_or(ApiError::NotFound)?;
    let assessed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM learning_outcome_results WHERE outcome_id = $1)",
    )
    .bind(link.outcome_id)
    .fetch_one(pool)
    .await?;

    let can_edit = outcome_can_edit(pool, auth, &outcome).await?;
    let has_updateable_rubrics = outcome_has_updateable_rubrics(pool, outcome.id).await?;

    Ok(outcome_link_json(
        link,
        &outcome_group_abbrev_json(group, can_manage),
        &outcome_json(&outcome, can_edit, has_updateable_rubrics),
        can_unlink,
        assessed,
    ))
}

/// Build the Canvas link payload for a set of links.
///
/// Canvas' `outcome_links_json` (`lib/api/v1/outcome.rb:141-151`) renders each
/// link with the abbreviated group and the abbreviated outcome.
async fn outcome_links_json(
    pool: &PgPool,
    links: &[LearningOutcomeLink],
    groups: &HashMap<i64, LearningOutcomeGroup>,
    can_manage: bool,
    auth: &AuthUser,
) -> Result<Vec<OutcomeLinkJson>, ApiError> {
    let outcome_ids: Vec<i64> = links.iter().map(|link| link.outcome_id).collect();
    let outcomes: Vec<OutcomeJsonRow> = if outcome_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            r#"
            SELECT id, context_type, context_id, vendor_guid, display_name, title
            FROM learning_outcomes
            WHERE id = ANY($1) AND workflow_state = 'active'
            "#,
        )
        .bind(&outcome_ids)
        .fetch_all(pool)
        .await?
    };
    let outcomes: HashMap<i64, OutcomeJsonRow> = outcomes
        .into_iter()
        .map(|outcome| (outcome.id, outcome))
        .collect();

    let assessed_ids: Vec<i64> = if outcome_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar(
            "SELECT DISTINCT outcome_id FROM learning_outcome_results WHERE outcome_id = ANY($1)",
        )
        .bind(&outcome_ids)
        .fetch_all(pool)
        .await?
    };
    let assessed: HashSet<i64> = assessed_ids.into_iter().collect();

    let mut rows = Vec::with_capacity(links.len());
    for link in links {
        let Some(group) = groups.get(&link.outcome_group_id) else {
            continue;
        };
        let Some(outcome) = outcomes.get(&link.outcome_id) else {
            continue;
        };
        let can_edit = outcome_can_edit(pool, auth, outcome).await?;
        let has_updateable_rubrics = outcome_has_updateable_rubrics(pool, outcome.id).await?;
        rows.push(outcome_link_json(
            link,
            &outcome_group_abbrev_json(group, can_manage),
            &outcome_json(outcome, can_edit, has_updateable_rubrics),
            Some(can_manage),
            assessed.contains(&outcome.id),
        ));
    }
    Ok(rows)
}

/// GET /outcome_groups/{id}/outcomes (enrolled) — Canvas `OutcomeLink` list.
async fn list_group_outcome_links(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<OutcomeLinkJson>>, ApiError> {
    let group = fetch_outcome_group(&state.db, group_id).await?;
    if !check_group_read_access(&state.db, auth.id, &group, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    list_group_outcome_links_core(&state, group, &auth).await
}

/// GET /accounts/{accountId}/outcome_groups/{id}/outcomes
///
/// Account-scoped variant. The shared list body was reached directly from this
/// two-parameter route, which axum rejects (Path arity), and it took the group
/// by id alone -- so even if it had answered, any account's group could be
/// listed through any other account's URL. Order copies Canvas'
/// `get_context` → `can_read_outcomes` → `context_outcome_groups.find`
/// (`outcome_groups_api_controller.rb:146`, `:343-345`).
async fn list_account_group_outcome_links(
    State(state): State<AppState>,
    Path((account_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<OutcomeLinkJson>>, ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let group = fetch_account_outcome_group(&state.db, account_id, group_id).await?;
    list_group_outcome_links_core(&state, group, &auth).await
}

/// GET /global/outcome_groups/{id}/outcomes
///
/// Canvas' `outcomes` action (`app/controllers/outcome_groups_api_controller.rb:343-351`)
/// looks the group up in `context_outcome_groups`, which for the global route
/// is `LearningOutcomeGroup.global` — the groups that have no context
/// (`app/models/learning_outcome_group.rb:298,302-304`). A group that belongs
/// to a course or to an account is **not found** (404): the global route
/// cannot read across contexts, it does not answer "forbidden" for a group
/// from another context.
///
/// The read itself is `read_global_outcomes`, which every logged-in user
/// holds (`app/models/account.rb:1748-1750`).
async fn list_global_group_outcome_links(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<OutcomeLinkJson>>, ApiError> {
    let group = fetch_global_outcome_group(&state.db, group_id).await?;
    if !check_global_group_read_access(&state.db, auth.id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    list_group_outcome_links_core(&state, group, &auth).await
}

/// Shared OutcomeLink list body; the group is fetched and authorized by the
/// caller so each context can scope it to its own URL parameters.
async fn list_group_outcome_links_core(
    state: &AppState,
    group: LearningOutcomeGroup,
    auth: &AuthUser,
) -> Result<Json<Vec<OutcomeLinkJson>>, ApiError> {
    let group_id = group.id;
    let can_manage = check_group_manage_access(&state.db, auth.id, &group, auth).await?;

    // Canvas' `outcomes` action orders the links by the OUTCOME's title
    // (`@outcome_group.child_outcome_links.active.order_by_outcome_title`,
    // `app/controllers/outcome_groups_api_controller.rb:349`), and the title
    // it orders by is the outcome's short description
    // (`ContentTag.outcome_title_order_by_clause`,
    // `app/models/content_tag.rb:678-684`).
    let links: Vec<LearningOutcomeLink> = sqlx::query_as(
        r#"
        SELECT ol.id, ol.outcome_id, ol.outcome_group_id,
               ol.context_type, ol.context_id, ol.workflow_state
        FROM outcome_links ol
        JOIN learning_outcomes lo ON lo.id = ol.outcome_id
        WHERE ol.outcome_group_id = $1
          AND ol.workflow_state = 'active'
          AND lo.workflow_state = 'active'
        ORDER BY COALESCE(lo.short_description, lo.title) ASC, ol.id ASC
        "#,
    )
    .bind(group_id)
    .fetch_all(&state.db)
    .await?;

    let mut groups = HashMap::new();
    groups.insert(group.id, group.clone());
    let rows = outcome_links_json(&state.db, &links, &groups, can_manage, auth).await?;

    Ok(Json(rows))
}

/// GET /courses/{courseId}/outcome_group_links (enrolled)
///
/// Canvas `link_index`: every active OutcomeLink in the course, ordered by id.
/// The `outcome_style` / `outcome_group_style` query parameters are accepted
/// but ignored — this route always returns the same detail level as
/// `GET /outcome_groups/{id}/outcomes`.
async fn list_course_outcome_group_links(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<OutcomeLinkJson>>, ApiError> {
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let links: Vec<LearningOutcomeLink> = sqlx::query_as(
        r#"
        SELECT ol.id, ol.outcome_id, ol.outcome_group_id,
               ol.context_type, ol.context_id, ol.workflow_state
        FROM outcome_links ol
        JOIN outcome_groups og ON og.id = ol.outcome_group_id
        WHERE og.course_id = $1
          AND og.workflow_state = 'active'
          AND ol.workflow_state = 'active'
        ORDER BY ol.id ASC
        "#,
    )
    .bind(course_id)
    .fetch_all(&state.db)
    .await?;

    if links.is_empty() {
        return Ok(Json(Vec::new()));
    }

    let group_ids: Vec<i64> = links.iter().map(|link| link.outcome_group_id).collect();
    let groups: Vec<LearningOutcomeGroup> = sqlx::query_as(
        r#"
        SELECT id, course_id, context_type, context_id, parent_outcome_group_id,
               title, description, vendor_guid, workflow_state, created_at, updated_at
        FROM outcome_groups
        WHERE id = ANY($1) AND workflow_state = 'active'
        "#,
    )
    .bind(&group_ids)
    .fetch_all(&state.db)
    .await?;
    let groups: HashMap<i64, LearningOutcomeGroup> =
        groups.into_iter().map(|group| (group.id, group)).collect();

    let can_manage = check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await?;
    let rows = outcome_links_json(&state.db, &links, &groups, can_manage, &auth).await?;

    Ok(Json(rows))
}

/// POST /courses/{courseId}/outcome_groups/{groupId}/outcomes {outcome_id} → 201
async fn link_outcome_to_group(
    State(state): State<AppState>,
    Path((course_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<LinkOutcomeToGroupRequest>,
) -> Result<(StatusCode, Json<LearningOutcomeLink>), ApiError> {
    // Canvas checks `can_manage_outcomes` before it looks the group up
    // (`app/controllers/outcome_groups_api_controller.rb:516-517`). On a course
    // context that right belongs to the course's teachers
    // (`app/models/role.rb`, TeacherEnrollment), so the port must not hold it
    // on the global admin alone.
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Verify group belongs to this course
    let group_row: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM outcome_groups WHERE id = $1 AND course_id = $2 AND workflow_state = 'active'",
    )
    .bind(group_id)
    .bind(course_id)
    .fetch_optional(&state.db)
    .await?;
    if group_row.is_none() {
        return Err(ApiError::NotFound);
    }

    // Without an outcome id Canvas builds the outcome from the request and
    // renders the outcome's errors when it is invalid
    // (`app/controllers/outcome_groups_api_controller.rb:543-551`). Canvas'
    // LearningOutcome carries the title in `short_description`
    // (`app/models/learning_outcome.rb`), so the blank attribute is that one.
    let outcome_id = match payload.outcome_id {
        Some(outcome_id) => outcome_id,
        None => {
            let title = payload.title.as_deref().unwrap_or_default();
            if title.trim().is_empty() {
                return Err(ApiError::canvas_json(
                    StatusCode::BAD_REQUEST,
                    serde_json::json!({
                        "errors": {
                            "short_description": [{
                                "attribute": "short_description",
                                "message": "can't be blank",
                                "type": "blank",
                            }]
                        }
                    }),
                ));
            }
            let created: (i64,) = sqlx::query_as(
                r#"
                INSERT INTO learning_outcomes (title, description, display_name)
                VALUES ($1, $2, $3)
                RETURNING id
                "#,
            )
            .bind(title)
            .bind(payload.description.as_deref())
            .bind(payload.display_name.as_deref())
            .fetch_one(&state.db)
            .await?;
            created.0
        }
    };

    let row: LearningOutcomeLink = sqlx::query_as(
        r#"
        INSERT INTO outcome_links (outcome_id, outcome_group_id, context_type, context_id)
        VALUES ($1, $2, 'Course', $3)
        ON CONFLICT (outcome_id, outcome_group_id)
        DO UPDATE SET workflow_state = 'active', updated_at = now()
        RETURNING id, outcome_id, outcome_group_id, context_type, context_id, workflow_state
        "#,
    )
    .bind(outcome_id)
    .bind(group_id)
    .bind(course_id)
    .fetch_one(&state.db)
    .await?;

    Ok((StatusCode::CREATED, Json(row)))
}

/// GET /courses/{courseId}/outcome_groups/{groupId}/outcomes (enrolled)
async fn list_group_outcomes(
    State(state): State<AppState>,
    Path((course_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<OutcomeLinkJson>>, ApiError> {
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Verify group belongs to this course
    let group_row: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM outcome_groups WHERE id = $1 AND course_id = $2 AND workflow_state = 'active'",
    )
    .bind(group_id)
    .bind(course_id)
    .fetch_optional(&state.db)
    .await?;
    if group_row.is_none() {
        return Err(ApiError::NotFound);
    }

    // Canvas' `outcomes` action answers the group's LINKS, not the outcomes
    // themselves (`app/controllers/outcome_groups_api_controller.rb:343-352`):
    //
    //   link_scope = @outcome_group.child_outcome_links.active.order_by_outcome_title
    //   ...
    //   render json: outcome_links_json(links, @current_user, session, outcome_params)
    let group = fetch_course_outcome_group(&state.db, course_id, group_id).await?;
    list_group_outcome_links_core(&state, group, &auth).await
}

// --- Results ---

/// POST /outcomes/{outcomeId}/results {user_id, score} → 201
async fn create_outcome_result(
    State(state): State<AppState>,
    Path(outcome_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<CreateOutcomeResult>,
) -> Result<(StatusCode, Json<LearningOutcomeResult>), ApiError> {
    // Only teachers or admins can record results
    // We need to verify the user is a teacher in the course that owns this outcome
    let outcome_row: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT og.course_id
        FROM learning_outcomes lo
        JOIN outcome_links ol ON ol.outcome_id = lo.id
        JOIN outcome_groups og ON og.id = ol.outcome_group_id
        WHERE lo.id = $1 AND lo.workflow_state = 'active'
        LIMIT 1
        "#,
    )
    .bind(outcome_id)
    .fetch_optional(&state.db)
    .await?;

    let course_id = match outcome_row {
        Some((cid,)) => cid,
        None => return Err(ApiError::NotFound),
    };

    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let row: LearningOutcomeResult = sqlx::query_as(
        r#"
        INSERT INTO learning_outcome_results (outcome_id, user_id, score)
        VALUES ($1, $2, $3)
        RETURNING id, outcome_id, user_id, score, created_at, updated_at
        "#,
    )
    .bind(outcome_id)
    .bind(payload.user_id)
    .bind(payload.score)
    .fetch_one(&state.db)
    .await?;

    Ok((StatusCode::CREATED, Json(row)))
}

/// GET /outcomes/{outcomeId}/results?user_id= (teacher or the user themself)
async fn list_outcome_results(
    State(state): State<AppState>,
    Path(outcome_id): Path<i64>,
    auth: AuthUser,
    Query(params): Query<OutcomeResultsQuery>,
) -> Result<Json<Vec<LearningOutcomeResult>>, ApiError> {
    // Verify outcome exists
    let outcome_row: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT og.course_id
        FROM learning_outcomes lo
        JOIN outcome_links ol ON ol.outcome_id = lo.id
        JOIN outcome_groups og ON og.id = ol.outcome_group_id
        WHERE lo.id = $1 AND lo.workflow_state = 'active'
        LIMIT 1
        "#,
    )
    .bind(outcome_id)
    .fetch_optional(&state.db)
    .await?;

    let (course_id,) = outcome_row.ok_or(ApiError::NotFound)?;

    // If filtering by user_id, check permissions
    if let Some(uid) = params.user_id {
        if uid != auth.id && !is_admin(&auth) {
            // Check if the requesting user is a teacher in the course
            if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
                return Err(ApiError::Forbidden);
            }
        }
        let rows: Vec<LearningOutcomeResult> = sqlx::query_as(
            r#"
            SELECT id, outcome_id, user_id, score, created_at, updated_at
            FROM learning_outcome_results
            WHERE outcome_id = $1 AND user_id = $2
            ORDER BY created_at ASC
            "#,
        )
        .bind(outcome_id)
        .bind(uid)
        .fetch_all(&state.db)
        .await?;
        Ok(Json(rows))
    } else {
        // No user_id filter: require teacher/admin
        if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
            return Err(ApiError::Forbidden);
        }
        let rows: Vec<LearningOutcomeResult> = sqlx::query_as(
            r#"
            SELECT id, outcome_id, user_id, score, created_at, updated_at
            FROM learning_outcome_results
            WHERE outcome_id = $1
            ORDER BY created_at ASC
            "#,
        )
        .bind(outcome_id)
        .fetch_all(&state.db)
        .await?;
        Ok(Json(rows))
    }
}

// --- Global root redirect ---

/// GET /global/root_outcome_group — 302 redirect to the global root group.
///
/// Canvas' `redirect` action (`app/controllers/outcome_groups_api_controller.rb:149-163`)
///
/// ```ruby
/// def redirect
///   return unless can_read_outcomes
///
///   @outcome_group = if @context
///                      @context.root_outcome_group
///                    else
///                      LearningOutcomeGroup.global_root_outcome_group
///                    end
///   redirect_to polymorphic_path [:api_v1, @context || :global, :outcome_group], id: @outcome_group.id
/// end
/// ```
///
/// The read is `read_global_outcomes`, which every logged-in user holds
/// (`app/models/account.rb:1748-1750`) — it is not an admin right. The
/// redirect itself is a 302 with an absolute location and **no body**, which
/// is what Canvas' `redirect_to` answers for an API request.
async fn global_root_outcome_group(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    // Canvas checks the right BEFORE it resolves the root
    // (`app/controllers/outcome_groups_api_controller.rb:155`), and the
    // resolution can CREATE the root — so the check has to come first.
    if !check_global_group_read_access(&state.db, auth.id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let group =
        fetch_or_create_context_root_outcome_group(&state.db, "Global", None, "ROOT").await?;

    // Rails' `redirect_to` makes the location absolute with the host the
    // request arrived on.
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost");
    let location = format!("http://{host}/api/v1/global/outcome_groups/{}", group.id);

    Ok(Response::builder()
        .status(StatusCode::FOUND)
        .header(LOCATION, location)
        .header(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")
        .body(axum::body::Body::empty())
        .expect("the redirect response is well formed"))
}

// --- Account chain ---

/// GET /global/outcome_groups/account_chain — Canvas answers a 500 here.
///
/// Canvas' `account_chain` action (`app/controllers/outcome_groups_api_controller.rb:380`)
/// asks for `manage_outcomes` on the context:
///
/// ```ruby
/// def account_chain
///   return unless authorized_action(@context, @current_user, :manage_outcomes)
///   ...
/// ```
///
/// The global route has no `@context`, so `authorized_action` is called with
/// `nil` and raises. Canvas' exception handler answers its generic 500
/// (`app/controllers/application_controller.rb:2325`) and records the failure
/// in `ErrorReport`, whose id the body carries
/// (`app/controllers/application_controller.rb:2284-2286`).
///
/// **The 500 is the contract for this route.** It is Canvas' behaviour at the
/// pin, not a defect in the port to repair, so the port must not "improve" it
/// into a 403 or a list.
async fn global_outcome_group_account_chain(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    let report_id = record_global_account_chain_failure(&state.db, auth.id).await?;
    let body = format!(
        "{{\"errors\":[{{\"message\":\"An error occurred.\",\"error_code\":\"internal_server_error\"}}],\
         \"error_report_id\":{report_id}}}"
    );
    Err(ApiError::Canvas {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        body,
    })
}

/// Canvas records the failure in `ErrorReport` before it answers the 500
/// (`app/controllers/application_controller.rb:2284-2286`).
///
/// The port's `error_reports` table (`migration/crates/star-db/migrations/0219_account_settings_career_error_reports.sql`)
/// holds the same columns. The user is only attached when the id names a row
/// in `users` — a global id does not, and the column is nullable.
async fn record_global_account_chain_failure(pool: &PgPool, user_id: i64) -> Result<i64, ApiError> {
    let report_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO error_reports (user_id, subject, description)
        VALUES (
            (SELECT id FROM users WHERE id = $1),
            'outcome_groups_api',
            'global outcome group account chain'
        )
        RETURNING id
        "#,
    )
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    Ok(report_id)
}

/// GET /accounts/{accountId}/outcome_groups/account_chain
async fn account_outcome_group_account_chain(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<AccountChainJson>>, ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    let can_manage = can_access_account(&state.db, auth.id, account_id, &auth).await?;
    if !can_manage {
        return Err(ApiError::Forbidden);
    }

    // Canvas answers the account's chain — the account and its ancestors
    // (`Account.account_chain`, `app/models/account.rb:1173-1196`) — and drops
    // the account itself: `@context.account_chain[1..]`
    // (`app/controllers/outcome_groups_api_controller.rb:384`).
    let chain = fetch_account_chain(&state.db, account_id).await?;
    let rows = account_chain_json(&state.db, &chain[1..]).await?;

    Ok(Json(rows))
}

/// GET /courses/{courseId}/outcome_groups/account_chain
async fn course_outcome_group_account_chain(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<AccountChainJson>>, ApiError> {
    // Canvas `OutcomeGroupsApiController#account_chain` needs
    // `manage_outcomes` on the context
    // (`app/controllers/outcome_groups_api_controller.rb:380`), not the
    // read-only `read_outcomes` the index uses.
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas answers the course's ACCOUNT chain: `@context.account.account_chain`
    // (`app/controllers/outcome_groups_api_controller.rb:386`).
    let account_id: Option<i64> =
        sqlx::query_scalar("SELECT account_id FROM courses WHERE id = $1")
            .bind(course_id)
            .fetch_optional(&state.db)
            .await?;
    let account_id = account_id.ok_or(ApiError::NotFound)?;

    let chain = fetch_account_chain(&state.db, account_id).await?;
    let rows = account_chain_json(&state.db, &chain).await?;

    Ok(Json(rows))
}

// --- Global outcome group show / update / destroy ---

/// GET /global/outcome_groups/{id} (global admin)
async fn show_global_outcome_group(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<OutcomeGroupJson>, ApiError> {
    let group = fetch_global_outcome_group(&state.db, group_id).await?;
    if !check_global_group_read_access(&state.db, auth.id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let can_edit = check_global_group_manage_access(&state.db, auth.id, &group, &auth).await?;
    Ok(Json(outcome_group_json(&state.db, &group, can_edit).await?))
}

/// PUT /global/outcome_groups/{id} (global admin)
async fn update_global_outcome_group(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
    payload: Option<Json<UpdateOutcomeGroup>>,
) -> Result<Json<OutcomeGroupJson>, ApiError> {
    // Canvas checks `manage_outcomes` on the site-admin account *before* it
    // looks the group up (`authorized_action(@context, @current_user, ...)`),
    // so a caller without the right gets 403 even for a missing group.
    if !check_global_manage_access(&auth) {
        return Err(ApiError::Forbidden);
    }
    let group = fetch_global_outcome_group(&state.db, group_id).await?;
    let payload = payload.map(|Json(fields)| fields).unwrap_or_default();
    apply_outcome_group_update(&state.db, group, payload).await
}

/// DELETE /global/outcome_groups/{id} (global admin) — 204
async fn delete_global_outcome_group(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    // Canvas checks `manage_outcomes` on the site-admin account *before* it
    // looks the group up (`authorized_action(@context, @current_user, ...)`),
    // so a caller without the right gets 403 even for a missing group.
    if !check_global_manage_access(&auth) {
        return Err(ApiError::Forbidden);
    }
    let group = fetch_global_outcome_group(&state.db, group_id).await?;

    // Canvas' `destroy` refuses to delete a context's root group for the
    // global scope too — it is one action for all three contexts
    // (`app/controllers/outcome_groups_api_controller.rb:317-320`).
    refuse_root_group_change(&group)?;

    let result = sqlx::query(
        "UPDATE outcome_groups SET workflow_state = 'deleted', updated_at = now() WHERE id = $1",
    )
    .bind(group_id)
    .execute(&state.db)
    .await?;

    if result.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }

    Ok(StatusCode::NO_CONTENT)
}

// --- Subgroups ---

/// GET /global/outcome_groups/{id}/subgroups (global admin)
async fn list_global_outcome_subgroups(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<OutcomeGroupAbbrevJson>>, ApiError> {
    let group = fetch_global_outcome_group(&state.db, group_id).await?;
    if !check_global_group_read_access(&state.db, auth.id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let can_manage = check_global_group_manage_access(&state.db, auth.id, &group, &auth).await?;

    let rows: Vec<LearningOutcomeGroup> = sqlx::query_as(
        r#"
        SELECT id, course_id, context_type, context_id, parent_outcome_group_id,
               title, description, vendor_guid, workflow_state, created_at, updated_at
        FROM outcome_groups
        WHERE parent_outcome_group_id = $1 AND workflow_state = 'active'
        ORDER BY title ASC, id ASC
        "#,
    )
    .bind(group_id)
    .fetch_all(&state.db)
    .await?;

    // Canvas' `subgroups` action renders each child in the ABBREVIATED style
    // (`app/controllers/outcome_groups_api_controller.rb:610`).
    let rows: Vec<OutcomeGroupAbbrevJson> = rows
        .iter()
        .map(|child| outcome_group_abbrev_json(child, can_manage))
        .collect();

    Ok(Json(rows))
}

/// POST /global/outcome_groups/{id}/subgroups → 201
async fn create_global_outcome_subgroup(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<CreateOutcomeGroup>,
) -> Result<(StatusCode, Json<OutcomeGroupJson>), ApiError> {
    // Canvas checks `can_manage_outcomes` before it looks the group up
    // (app/controllers/outcome_groups_api_controller.rb:650-651).
    if !is_global_admin(&auth) {
        return Err(ApiError::Forbidden);
    }
    let parent = fetch_global_outcome_group(&state.db, group_id).await?;
    if !check_global_group_manage_access(&state.db, auth.id, &parent, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if payload.title.trim().is_empty() {
        return Err(ApiError::Validation("title is required".into()));
    }

    let row: LearningOutcomeGroup = sqlx::query_as(
        r#"
        INSERT INTO outcome_groups
            (course_id, context_type, context_id, parent_outcome_group_id, title, description, vendor_guid)
        VALUES (NULL, 'Global', 0, $1, $2, $3, $4)
        RETURNING id, course_id, context_type, context_id, parent_outcome_group_id,
                  title, description, vendor_guid, workflow_state, created_at, updated_at
        "#,
    )
    .bind(group_id)
    .bind(&payload.title)
    .bind(&payload.description)
    .bind(&payload.vendor_guid)
    .fetch_one(&state.db)
    .await?;

    // Canvas renders the new child through `outcome_group_json`
    // (`app/controllers/outcome_groups_api_controller.rb:657`).
    let can_edit = check_global_group_manage_access(&state.db, auth.id, &parent, &auth).await?;
    Ok((
        StatusCode::CREATED,
        Json(outcome_group_json(&state.db, &row, can_edit).await?),
    ))
}

/// GET /courses/{courseId}/outcome_groups/{id}/subgroups (enrolled)
async fn list_course_outcome_subgroups(
    State(state): State<AppState>,
    Path((course_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<OutcomeGroupAbbrevJson>>, ApiError> {
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let group = fetch_course_outcome_group(&state.db, course_id, group_id).await?;
    let can_manage = check_group_manage_access(&state.db, auth.id, &group, &auth).await?;

    let rows: Vec<LearningOutcomeGroup> = sqlx::query_as(
        r#"
        SELECT id, course_id, context_type, context_id, parent_outcome_group_id,
               title, description, vendor_guid, workflow_state, created_at, updated_at
        FROM outcome_groups
        WHERE parent_outcome_group_id = $1 AND workflow_state = 'active'
        ORDER BY title ASC, id ASC
        "#,
    )
    .bind(group_id)
    .fetch_all(&state.db)
    .await?;

    // Canvas' `subgroups` action renders each child in the ABBREVIATED style
    // (`app/controllers/outcome_groups_api_controller.rb:610`).
    let rows: Vec<OutcomeGroupAbbrevJson> = rows
        .iter()
        .map(|child| outcome_group_abbrev_json(child, can_manage))
        .collect();

    Ok(Json(rows))
}

/// POST /courses/{courseId}/outcome_groups/{id}/subgroups → 201 (teacher)
async fn create_course_outcome_subgroup(
    State(state): State<AppState>,
    Path((course_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<CreateOutcomeGroup>,
) -> Result<(StatusCode, Json<OutcomeGroupJson>), ApiError> {
    // Canvas checks `can_manage_outcomes` before it looks the group up
    // (`app/controllers/outcome_groups_api_controller.rb:651-652`). On a course
    // context that right belongs to the course's teachers.
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    fetch_course_outcome_group(&state.db, course_id, group_id).await?;
    // Canvas renders the bare string `"error"` when the child group does not
    // save (`app/controllers/outcome_groups_api_controller.rb:657-660`).
    if payload.title.trim().is_empty() {
        return Err(ApiError::canvas_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!("error"),
        ));
    }

    let row: LearningOutcomeGroup = sqlx::query_as(
        r#"
        INSERT INTO outcome_groups
            (course_id, context_type, context_id, parent_outcome_group_id, title, description, vendor_guid)
        VALUES ($1, 'Course', $1, $2, $3, $4, $5)
        RETURNING id, course_id, context_type, context_id, parent_outcome_group_id,
                  title, description, vendor_guid, workflow_state, created_at, updated_at
        "#,
    )
    .bind(course_id)
    .bind(group_id)
    .bind(&payload.title)
    .bind(&payload.description)
    .bind(&payload.vendor_guid)
    .fetch_one(&state.db)
    .await?;

    // Canvas renders the new child through `outcome_group_json`
    // (`app/controllers/outcome_groups_api_controller.rb:657`).
    let can_edit = check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await?;
    Ok((
        StatusCode::CREATED,
        Json(outcome_group_json(&state.db, &row, can_edit).await?),
    ))
}

// --- Import (no-op, returns empty) ---

/// POST /global/outcome_groups/{id}/import — returns empty JSON array.
async fn import_global_outcome_group(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    // Canvas checks `manage_outcomes` on the site-admin account *before* it
    // looks the group up (`authorized_action(@context, @current_user, ...)`),
    // so a caller without the right gets 403 even for a missing group.
    if !check_global_manage_access(&auth) {
        return Err(ApiError::Forbidden);
    }
    let _group = fetch_global_outcome_group(&state.db, group_id).await?;
    Ok(Json(Vec::new()))
}

/// POST /accounts/{accountId}/outcome_groups/{id}/import — returns empty JSON array.
async fn import_account_outcome_group(
    State(state): State<AppState>,
    Path((account_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    fetch_account_outcome_group(&state.db, account_id, group_id).await?;
    Ok(Json(Vec::new()))
}

/// POST /courses/{courseId}/outcome_groups/{id}/import — returns empty JSON array.
async fn import_course_outcome_group(
    State(state): State<AppState>,
    Path((course_id, group_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    fetch_course_outcome_group(&state.db, course_id, group_id).await?;
    Ok(Json(Vec::new()))
}

// --- Unlink ---

/// Canvas' `unlink` (`app/controllers/outcome_groups_api_controller.rb:571-587`):
/// the link is destroyed and the DESTROYED link is rendered, so the answer
/// carries no `can_unlink` key (`lib/api/v1/outcome.rb:176-183`).
async fn unlink_outcome_core(
    state: &AppState,
    group: LearningOutcomeGroup,
    outcome_id: i64,
    auth: &AuthUser,
) -> Result<Json<OutcomeLinkJson>, ApiError> {
    let link: Option<LearningOutcomeLink> = sqlx::query_as(
        r#"
        UPDATE outcome_links
        SET workflow_state = 'deleted', updated_at = now()
        WHERE outcome_group_id = $1 AND outcome_id = $2 AND workflow_state = 'active'
        RETURNING id, outcome_id, outcome_group_id, context_type, context_id, workflow_state
        "#,
    )
    .bind(group.id)
    .bind(outcome_id)
    .fetch_optional(&state.db)
    .await?;
    let link = link.ok_or(ApiError::NotFound)?;

    Ok(Json(
        link_response(&state.db, &group, &link, true, None, auth).await?,
    ))
}

/// DELETE /global/outcome_groups/{id}/outcomes/{outcomeId} — global admin.
async fn unlink_global_outcome(
    State(state): State<AppState>,
    Path((group_id, outcome_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<OutcomeLinkJson>, ApiError> {
    // Canvas checks `manage_outcomes` on the site-admin account *before* it
    // looks the group up (`authorized_action(@context, @current_user, ...)`),
    // so a caller without the right gets 403 even for a missing group.
    if !check_global_manage_access(&auth) {
        return Err(ApiError::Forbidden);
    }
    let group = fetch_global_outcome_group(&state.db, group_id).await?;

    unlink_outcome_core(&state, group, outcome_id, &auth).await
}

/// DELETE /accounts/{accountId}/outcome_groups/{id}/outcomes/{outcomeId} — account admin.
async fn unlink_account_outcome(
    State(state): State<AppState>,
    Path((account_id, group_id, outcome_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<OutcomeLinkJson>, ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let group = fetch_account_outcome_group(&state.db, account_id, group_id).await?;

    unlink_outcome_core(&state, group, outcome_id, &auth).await
}

/// DELETE /courses/{courseId}/outcome_groups/{id}/outcomes/{outcomeId} — teacher.
async fn unlink_course_outcome(
    State(state): State<AppState>,
    Path((course_id, group_id, outcome_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<OutcomeLinkJson>, ApiError> {
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let group = fetch_course_outcome_group(&state.db, course_id, group_id).await?;

    unlink_outcome_core(&state, group, outcome_id, &auth).await
}

// --- Account outcome_group_links ---

/// GET /accounts/{accountId}/outcome_group_links (account admin)
async fn list_account_outcome_group_links(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<OutcomeLinkJson>>, ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    // Canvas reads the account's outcome links with `:read_outcomes`
    // (`app/models/account.rb:1754`).
    if !can_read_outcomes_on_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let can_manage = can_access_account(&state.db, auth.id, account_id, &auth).await?;

    let links: Vec<LearningOutcomeLink> = sqlx::query_as(
        r#"
        SELECT ol.id, ol.outcome_id, ol.outcome_group_id,
               ol.context_type, ol.context_id, ol.workflow_state
        FROM outcome_links ol
        JOIN outcome_groups og ON og.id = ol.outcome_group_id
        WHERE og.context_type = 'Account'
          AND og.context_id = $1
          AND og.workflow_state = 'active'
          AND ol.workflow_state = 'active'
        ORDER BY ol.id ASC
        "#,
    )
    .bind(account_id)
    .fetch_all(&state.db)
    .await?;

    if links.is_empty() {
        return Ok(Json(Vec::new()));
    }

    let group_ids: Vec<i64> = links.iter().map(|l| l.outcome_group_id).collect();
    let groups: Vec<LearningOutcomeGroup> = sqlx::query_as(
        r#"
        SELECT id, course_id, context_type, context_id, parent_outcome_group_id,
               title, description, vendor_guid, workflow_state, created_at, updated_at
        FROM outcome_groups
        WHERE id = ANY($1) AND workflow_state = 'active'
        "#,
    )
    .bind(&group_ids)
    .fetch_all(&state.db)
    .await?;
    let groups: HashMap<i64, LearningOutcomeGroup> =
        groups.into_iter().map(|g| (g.id, g)).collect();

    let rows = outcome_links_json(&state.db, &links, &groups, can_manage, &auth).await?;

    Ok(Json(rows))
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// POST /global/outcome_groups/{id}/outcomes → 201.
///
/// The global outcome groups belong to the root account, so Canvas checks
/// `manage_outcomes` on the root account before it looks the group up
/// (app/controllers/outcome_groups_api_controller.rb:512-514).
async fn link_global_outcome(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<LinkOutcome>,
) -> Result<(StatusCode, Json<OutcomeLinkJson>), ApiError> {
    if !is_global_admin(&auth) {
        return Err(ApiError::Forbidden);
    }
    // Canvas checks `manage_outcomes` on the site-admin account *before* it
    // looks the group up (`authorized_action(@context, @current_user, ...)`),
    // so a caller without the right gets 403 even for a missing group.
    if !check_global_manage_access(&auth) {
        return Err(ApiError::Forbidden);
    }
    let group = fetch_global_outcome_group(&state.db, group_id).await?;
    link_outcome_by_group(state, group, group_id, auth, payload).await
}

/// The shared body of the outcome-group link routes.
async fn link_outcome_by_group(
    state: AppState,
    group: LearningOutcomeGroup,
    group_id: i64,
    auth: AuthUser,
    payload: LinkOutcome,
) -> Result<(StatusCode, Json<OutcomeLinkJson>), ApiError> {
    let outcome_id = match payload.outcome_id {
        Some(outcome_id) => {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM learning_outcomes WHERE id = $1 AND workflow_state = 'active')",
            )
            .bind(outcome_id)
            .fetch_one(&state.db)
            .await?;
            if !exists {
                return Err(ApiError::NotFound);
            }
            outcome_id
        }
        None => {
            let title = payload
                .title
                .as_deref()
                .ok_or_else(|| ApiError::Validation("outcome_id or title is required".into()))?;
            if title.trim().is_empty() {
                return Err(ApiError::Validation("title cannot be blank".into()));
            }
            let outcome: LearningOutcome = sqlx::query_as(
                r#"
                INSERT INTO learning_outcomes (title, description, display_name)
                VALUES ($1, $2, $3)
                RETURNING id, title, description, display_name, workflow_state, created_at, updated_at
                "#,
            )
            .bind(title)
            .bind(&payload.description)
            .bind(&payload.display_name)
            .fetch_one(&state.db)
            .await?;
            outcome.id
        }
    };

    if let Some(from_group_id) = payload.move_from {
        // Canvas moves the existing link instead of creating a second one.
        let moved: Option<LearningOutcomeLink> = sqlx::query_as(
            r#"
            UPDATE outcome_links
            SET outcome_group_id = $1,
                context_type = $2,
                context_id = $3,
                workflow_state = 'active',
                updated_at = now()
            WHERE outcome_id = $4 AND outcome_group_id = $5
            RETURNING id, outcome_id, outcome_group_id, context_type, context_id, workflow_state
            "#,
        )
        .bind(group_id)
        .bind(&group.context_type)
        .bind(group.context_id)
        .bind(outcome_id)
        .bind(from_group_id)
        .fetch_optional(&state.db)
        .await?;
        let link = moved.ok_or_else(|| ApiError::BadRequest("outcome link not found".into()))?;
        let json = link_response(&state.db, &group, &link, true, Some(true), &auth).await?;
        return Ok((StatusCode::OK, Json(json)));
    }

    let link: LearningOutcomeLink = sqlx::query_as(
        r#"
        INSERT INTO outcome_links (outcome_id, outcome_group_id, context_type, context_id)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT (outcome_id, outcome_group_id)
        DO UPDATE SET workflow_state = 'active', updated_at = now()
        RETURNING id, outcome_id, outcome_group_id, context_type, context_id, workflow_state
        "#,
    )
    .bind(outcome_id)
    .bind(group_id)
    .bind(&group.context_type)
    .bind(group.context_id)
    .fetch_one(&state.db)
    .await?;

    let json = link_response(&state.db, &group, &link, true, Some(true), &auth).await?;
    Ok((StatusCode::CREATED, Json(json)))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(outcome_proficiency::outcome_proficiency_routes())
        .merge(outcomes_direct_api::outcomes_api_routes())
        // The outcome imports and the outcome results.
        .merge(outcomes_api::router())
        // outcome groups
        .route(
            "/courses/{courseId}/outcome_groups",
            get(list_outcome_groups).post(create_outcome_group),
        )
        .route(
            "/outcome_groups/{id}",
            get(show_outcome_group)
                .put(update_outcome_group)
                .delete(delete_outcome_group),
        )
        // context-scoped group navigation (Canvas outcome_groups_api)
        .route(
            "/courses/{courseId}/root_outcome_group",
            get(root_outcome_group),
        )
        .route(
            "/courses/{courseId}/outcome_group_links",
            get(list_course_outcome_group_links),
        )
        .route(
            "/courses/{courseId}/outcome_groups/{id}",
            get(show_course_outcome_group)
                .put(update_course_outcome_group)
                .delete(delete_course_outcome_group),
        )
        .route(
            "/accounts/{accountId}/outcome_groups",
            get(list_account_outcome_groups),
        )
        .route(
            "/accounts/{accountId}/outcome_groups/{id}",
            get(show_account_outcome_group)
                .put(update_account_outcome_group)
                .delete(delete_account_outcome_group),
        )
        .route(
            "/accounts/{accountId}/outcome_groups/{id}/subgroups",
            get(list_account_outcome_subgroups).post(outcome_gaps::create_account_outcome_subgroup),
        )
        // global root redirect
        .route("/global/root_outcome_group", get(global_root_outcome_group))
        // global outcome groups
        .route(
            "/global/outcome_groups/{id}",
            get(show_global_outcome_group)
                .put(update_global_outcome_group)
                .delete(delete_global_outcome_group),
        )
        .route(
            "/global/outcome_groups/{id}/subgroups",
            get(list_global_outcome_subgroups).post(create_global_outcome_subgroup),
        )
        .route(
            "/global/outcome_groups/{id}/outcomes",
            get(list_global_group_outcome_links).post(link_global_outcome),
        )
        .route(
            "/global/outcome_groups/{id}/outcomes/{outcomeId}",
            put(link_global_outcome_path).delete(unlink_global_outcome),
        )
        .route(
            "/global/outcome_groups/{id}/import",
            post(import_global_outcome_group),
        )
        .route(
            "/global/outcome_groups/account_chain",
            get(global_outcome_group_account_chain),
        )
        // account chain
        .route(
            "/accounts/{accountId}/outcome_groups/account_chain",
            get(account_outcome_group_account_chain),
        )
        .route(
            "/accounts/{accountId}/outcome_group_links",
            get(list_account_outcome_group_links),
        )
        .route(
            "/accounts/{accountId}/outcome_groups/{id}/outcomes",
            get(list_account_group_outcome_links).post(link_outcome_by_group_id_in_account),
        )
        .route(
            "/accounts/{accountId}/outcome_groups/{id}/outcomes/{outcomeId}",
            put(link_account_outcome_path).delete(unlink_account_outcome),
        )
        .route(
            "/accounts/{accountId}/outcome_groups/{id}/import",
            post(import_account_outcome_group),
        )
        // course subgroups and account chain
        .route(
            "/courses/{courseId}/outcome_groups/{id}/subgroups",
            get(list_course_outcome_subgroups).post(create_course_outcome_subgroup),
        )
        .route(
            "/courses/{courseId}/outcome_groups/account_chain",
            get(course_outcome_group_account_chain),
        )
        .route(
            "/courses/{courseId}/outcome_groups/{id}/outcomes/{outcomeId}",
            put(link_course_outcome_path).delete(unlink_course_outcome),
        )
        .route(
            "/courses/{courseId}/outcome_groups/{id}/import",
            post(import_course_outcome_group),
        )
        // outcomes
        .route(
            "/courses/{courseId}/outcomes",
            get(list_outcomes).post(create_outcome),
        )
        // linking outcomes to groups
        .route(
            "/outcome_groups/{id}/outcomes",
            get(list_group_outcome_links).post(link_outcome_by_group_id),
        )
        .route(
            "/courses/{courseId}/outcome_groups/{groupId}/outcomes",
            get(list_group_outcomes).post(link_outcome_to_group),
        )
        // results
        .route(
            "/outcomes/{outcomeId}/results",
            get(list_outcome_results).post(create_outcome_result),
        )
        // P5 gap routes (account root redirect, account subgroup create,
        // global AB outcomes import family).
        .merge(outcome_gaps::outcome_gaps_routes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Path;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::Json;
    use chrono::Utc;
    use sqlx::PgPool;
    use star_auth::AuthUser;

    #[tokio::test]
    async fn only_active_enrollments_grant_course_outcome_permissions() {
        let Some(database_url) = std::env::var("DATABASE_URL").ok() else {
            eprintln!("SKIP: DATABASE_URL not set");
            return;
        };
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&database_url)
            .await
            .expect("connect DATABASE_URL");
        star_db::run_migrations(&pool)
            .await
            .expect("run migrations");

        let prefix = format!(
            "outcomes-authz-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_millis()
        );
        let course_id: i64 = sqlx::query_scalar(
            "INSERT INTO courses (name, course_code) VALUES ($1, $2) RETURNING id",
        )
        .bind(format!("{prefix} course"))
        .bind(&prefix)
        .fetch_one(&pool)
        .await
        .expect("seed course");

        async fn seed_user(pool: &sqlx::PgPool, prefix: &str, label: &str) -> i64 {
            sqlx::query_scalar(
                "INSERT INTO users (name, email, password_hash) VALUES ($1, $2, $3) RETURNING id",
            )
            .bind(label)
            .bind(format!("{prefix}-{label}@test.local"))
            .bind("unused-test-hash")
            .fetch_one(pool)
            .await
            .expect("seed user")
        }

        async fn enroll(
            pool: &sqlx::PgPool,
            user_id: i64,
            course_id: i64,
            role: &str,
            state: &str,
        ) {
            sqlx::query(
                "INSERT INTO enrollments (user_id, course_id, role, workflow_state) VALUES ($1, $2, $3, $4)",
            )
            .bind(user_id)
            .bind(course_id)
            .bind(role)
            .bind(state)
            .execute(pool)
            .await
            .expect("seed enrollment");
        }

        let active_student = seed_user(&pool, &prefix, "active-student").await;
        let inactive_student = seed_user(&pool, &prefix, "inactive-student").await;
        let active_teacher = seed_user(&pool, &prefix, "active-teacher").await;
        let inactive_teacher = seed_user(&pool, &prefix, "inactive-teacher").await;
        enroll(&pool, active_student, course_id, "student", "active").await;
        enroll(&pool, inactive_student, course_id, "student", "inactive").await;
        enroll(&pool, active_teacher, course_id, "teacher", "active").await;
        enroll(&pool, inactive_teacher, course_id, "teacher", "inactive").await;

        let auth = |id: i64, role: &str| AuthUser {
            id,
            role: role.to_string(),
        };
        assert!(check_enrolled_or_admin(
            &pool,
            active_student,
            course_id,
            &auth(active_student, "student")
        )
        .await
        .expect("active student check"));
        assert!(!check_enrolled_or_admin(
            &pool,
            inactive_student,
            course_id,
            &auth(inactive_student, "student")
        )
        .await
        .expect("inactive student check"));
        assert!(check_teacher_or_admin(
            &pool,
            active_teacher,
            course_id,
            &auth(active_teacher, "teacher")
        )
        .await
        .expect("active teacher check"));
        assert!(!check_teacher_or_admin(
            &pool,
            inactive_teacher,
            course_id,
            &auth(inactive_teacher, "teacher")
        )
        .await
        .expect("inactive teacher check"));

        sqlx::query("DELETE FROM courses WHERE id = $1")
            .bind(course_id)
            .execute(&pool)
            .await
            .expect("cleanup course");
        sqlx::query("DELETE FROM users WHERE id = ANY($1)")
            .bind([
                active_student,
                inactive_student,
                active_teacher,
                inactive_teacher,
            ])
            .execute(&pool)
            .await
            .expect("cleanup users");
    }

    // -----------------------------------------------------------------------
    // Phase 2: outcome group / outcome link parity
    // -----------------------------------------------------------------------

    #[test]
    fn outcome_group_json_exposes_canvas_urls_and_can_edit() {
        let created_at = Utc::now();
        let group = LearningOutcomeGroup {
            id: 7,
            course_id: Some(3),
            context_type: "Course".to_string(),
            context_id: Some(3),
            parent_outcome_group_id: None,
            title: "Group".to_string(),
            description: Some("desc".to_string()),
            vendor_guid: None,
            workflow_state: "active".to_string(),
            created_at,
            updated_at: created_at,
        };

        let json = outcome_group_abbrev_json(&group, true);
        assert_eq!(json.id, 7);
        assert_eq!(json.url, "/api/v1/courses/3/outcome_groups/7");
        assert_eq!(
            json.subgroups_url,
            "/api/v1/courses/3/outcome_groups/7/subgroups"
        );
        assert_eq!(
            json.outcomes_url,
            "/api/v1/courses/3/outcome_groups/7/outcomes"
        );
        assert!(json.can_edit);

        let (url, subgroups_url, outcomes_url, import_url) = outcome_group_urls(&group);
        assert_eq!(url, "/api/v1/courses/3/outcome_groups/7");
        assert_eq!(
            subgroups_url,
            "/api/v1/courses/3/outcome_groups/7/subgroups"
        );
        assert_eq!(outcomes_url, "/api/v1/courses/3/outcome_groups/7/outcomes");
        assert_eq!(import_url, "/api/v1/courses/3/outcome_groups/7/import");
        assert_eq!(
            outcome_group_context(&group),
            (Some(3), Some("Course".to_string()))
        );

        // A global group is addressed under /global and has no context — its
        // `context_type` and `context_id` columns are NULL in Canvas.
        let global = LearningOutcomeGroup {
            course_id: None,
            context_type: "Global".to_string(),
            context_id: None,
            ..group
        };
        let json = outcome_group_abbrev_json(&global, false);
        assert_eq!(json.url, "/api/v1/global/outcome_groups/7");
        assert!(!json.can_edit);
        assert_eq!(outcome_group_context(&global), (None, None));
    }

    /// The field ORDER is part of the Canvas answer, and `serde_json` is
    /// built without its `preserve_order` feature — so the serializer must
    /// stay a derived struct, never a `serde_json::Value`.
    #[test]
    fn outcome_group_json_keeps_canvas_field_order() {
        let created_at = Utc::now();
        let group = LearningOutcomeGroup {
            id: 7,
            course_id: Some(3),
            context_type: "Course".to_string(),
            context_id: Some(3),
            parent_outcome_group_id: None,
            title: "Group".to_string(),
            description: Some("desc".to_string()),
            vendor_guid: None,
            workflow_state: "active".to_string(),
            created_at,
            updated_at: created_at,
        };

        let json = OutcomeGroupJson {
            id: group.id,
            title: group.title.clone(),
            vendor_guid: group.vendor_guid.clone(),
            url: outcome_group_urls(&group).0,
            subgroups_url: outcome_group_urls(&group).1,
            outcomes_url: outcome_group_urls(&group).2,
            can_edit: true,
            import_url: outcome_group_urls(&group).3,
            parent_outcome_group: None,
            context_id: Some(3),
            context_type: Some("Course".to_string()),
            description: group.description.clone(),
        };
        let body = serde_json::to_string(&json).expect("the group serializes");
        assert_eq!(
            body,
            r#"{"id":7,"title":"Group","vendor_guid":null,"url":"/api/v1/courses/3/outcome_groups/7","subgroups_url":"/api/v1/courses/3/outcome_groups/7/subgroups","outcomes_url":"/api/v1/courses/3/outcome_groups/7/outcomes","can_edit":true,"import_url":"/api/v1/courses/3/outcome_groups/7/import","context_id":3,"context_type":"Course","description":"desc"}"#
        );
    }

    async fn test_pool() -> Option<PgPool> {
        let Some(database_url) = std::env::var("DATABASE_URL").ok() else {
            eprintln!("SKIP: DATABASE_URL not set");
            return None;
        };
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&database_url)
            .await
            .expect("connect DATABASE_URL");
        star_db::run_migrations(&pool)
            .await
            .expect("run migrations");
        Some(pool)
    }

    /// Seed a course plus an active teacher enrollment.
    async fn seed_course_with_teacher(pool: &PgPool, label: &str) -> (i64, i64) {
        let prefix = format!(
            "outcomes-{label}-{}-{}",
            std::process::id(),
            Utc::now().timestamp_millis()
        );
        let course_id: i64 = sqlx::query_scalar(
            "INSERT INTO courses (name, course_code) VALUES ($1, $2) RETURNING id",
        )
        .bind(format!("{prefix} course"))
        .bind(&prefix)
        .fetch_one(pool)
        .await
        .expect("seed course");
        let teacher_id: i64 = sqlx::query_scalar(
            "INSERT INTO users (name, email, password_hash) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind("Outcomes Teacher")
        .bind(format!("{prefix}@test.local"))
        .bind("unused-test-hash")
        .fetch_one(pool)
        .await
        .expect("seed teacher");
        sqlx::query(
            "INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'teacher')",
        )
        .bind(teacher_id)
        .bind(course_id)
        .execute(pool)
        .await
        .expect("seed enrollment");
        (course_id, teacher_id)
    }

    async fn teardown(pool: &PgPool, course_id: i64, user_ids: &[i64]) {
        sqlx::query("DELETE FROM courses WHERE id = $1")
            .bind(course_id)
            .execute(pool)
            .await
            .expect("cleanup course");
        sqlx::query("DELETE FROM users WHERE id = ANY($1)")
            .bind(user_ids.to_vec())
            .execute(pool)
            .await
            .expect("cleanup users");
    }

    fn test_state(pool: &PgPool) -> AppState {
        AppState {
            db: pool.clone(),
            jwt_secret: "test-secret".to_string(),
        }
    }

    async fn create_group(
        state: &AppState,
        course_id: i64,
        auth: &AuthUser,
        title: &str,
    ) -> OutcomeGroupJson {
        let (status, Json(group)) = create_outcome_group(
            State(state.clone()),
            Path(course_id),
            auth.clone(),
            ApiJson(CreateOutcomeGroup {
                title: title.to_string(),
                description: None,
                vendor_guid: None,
            }),
        )
        .await
        .expect("create outcome group");
        assert_eq!(status, StatusCode::CREATED);
        group
    }

    #[tokio::test]
    async fn group_show_and_update_share_course_storage() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (course_id, teacher_id) = seed_course_with_teacher(&pool, "show-update").await;
        let auth = AuthUser {
            id: teacher_id,
            role: "teacher".to_string(),
        };
        let state = test_state(&pool);

        let group = create_group(&state, course_id, &auth, "Created Group").await;

        // GET /outcome_groups/{id} sees groups created by the course route.
        let Json(shown) = show_outcome_group(State(state.clone()), Path(group.id), auth.clone())
            .await
            .expect("show outcome group");
        assert_eq!(shown.id, group.id);
        assert_eq!(shown.title, "Created Group");
        assert_eq!(shown.context_type.as_deref(), Some("Course"));
        assert_eq!(
            shown.url,
            format!("/api/v1/courses/{course_id}/outcome_groups/{}", group.id)
        );
        assert!(shown.can_edit);

        // PUT /outcome_groups/{id} updates only the provided fields.
        let Json(updated) = update_outcome_group(
            State(state.clone()),
            Path(group.id),
            auth.clone(),
            Some(Json(UpdateOutcomeGroup {
                title: Some("Renamed Group".to_string()),
                description: Some("updated description".to_string()),
                vendor_guid: Some("customid9000".to_string()),
                parent_outcome_group_id: None,
            })),
        )
        .await
        .expect("update outcome group");
        assert_eq!(updated.title, "Renamed Group");
        assert_eq!(updated.description.as_deref(), Some("updated description"));
        assert_eq!(updated.vendor_guid.as_deref(), Some("customid9000"));
        // Canvas' `outcome_group_json` carries no workflow state, so the row
        // is what proves the update did not delete the group.
        let workflow_state: String =
            sqlx::query_scalar("SELECT workflow_state FROM outcome_groups WHERE id = $1")
                .bind(group.id)
                .fetch_one(&pool)
                .await
                .expect("group state");
        assert_eq!(workflow_state, "active");

        teardown(&pool, course_id, &[teacher_id]).await;
    }

    #[tokio::test]
    async fn group_scoped_link_routes_expose_canvas_outcome_links() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (course_id, teacher_id) = seed_course_with_teacher(&pool, "links").await;
        let auth = AuthUser {
            id: teacher_id,
            role: "teacher".to_string(),
        };
        let state = test_state(&pool);

        let group = create_group(&state, course_id, &auth, "Link Group").await;

        // POST creates the outcome and the link in one call (Canvas `link`).
        let (status, Json(link)) = link_outcome_by_group_id(
            State(state.clone()),
            Path(group.id),
            auth.clone(),
            ApiJson(LinkOutcome {
                outcome_id: None,
                move_from: None,
                title: Some("Critical Thinking".to_string()),
                display_name: Some("CT".to_string()),
                description: Some("Think critically".to_string()),
            }),
        )
        .await
        .expect("create and link outcome");
        assert_eq!(status, StatusCode::CREATED);
        let outcome_id = link.outcome.id;
        assert_eq!(link.outcome.title, "Critical Thinking");
        assert_eq!(link.outcome_group.id, group.id);
        assert_eq!(link.can_unlink, Some(true));
        assert!(!link.assessed);

        // GET returns the same link in Canvas OutcomeLink shape.
        let Json(list) =
            list_group_outcome_links(State(state.clone()), Path(group.id), auth.clone())
                .await
                .expect("list group outcome links");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].outcome.id, outcome_id);
        assert_eq!(list[0].outcome_group.id, group.id);
        assert_eq!(
            list[0].url,
            format!(
                "/api/v1/courses/{course_id}/outcome_groups/{}/outcomes/{outcome_id}",
                group.id
            )
        );

        // The pre-existing course-scoped listing sees the same link.
        let Json(outcomes) = list_group_outcomes(
            State(state.clone()),
            Path((course_id, group.id)),
            auth.clone(),
        )
        .await
        .expect("legacy group outcomes");
        assert!(outcomes.iter().any(|link| link.outcome.id == outcome_id));

        sqlx::query("DELETE FROM learning_outcomes WHERE id = $1")
            .bind(outcome_id)
            .execute(&pool)
            .await
            .expect("cleanup outcome");
        teardown(&pool, course_id, &[teacher_id]).await;
    }

    #[tokio::test]
    async fn group_update_rejects_parent_outside_context_or_cycle() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (course_id, teacher_id) = seed_course_with_teacher(&pool, "cycle").await;
        let (other_course_id, other_teacher_id) =
            seed_course_with_teacher(&pool, "cycle-other").await;
        let auth = AuthUser {
            id: teacher_id,
            role: "teacher".to_string(),
        };
        let state = test_state(&pool);

        let parent = create_group(&state, course_id, &auth, "Parent Group").await;
        let child: i64 = sqlx::query_scalar(
            r#"
            INSERT INTO outcome_groups
                (course_id, context_type, context_id, parent_outcome_group_id, title)
            VALUES ($1, 'Course', $1, $2, 'Child Group')
            RETURNING id
            "#,
        )
        .bind(course_id)
        .bind(parent.id)
        .fetch_one(&pool)
        .await
        .expect("seed child group");

        // A group cannot become a child of its own descendant.
        let err = update_outcome_group(
            State(state.clone()),
            Path(parent.id),
            auth.clone(),
            Some(Json(UpdateOutcomeGroup {
                parent_outcome_group_id: Some(child),
                ..UpdateOutcomeGroup::default()
            })),
        )
        .await
        .expect_err("cycle must be rejected");
        assert!(matches!(err, ApiError::BadRequest(_)));

        // The new parent must live in the same context (course).
        let other_auth = AuthUser {
            id: other_teacher_id,
            role: "teacher".to_string(),
        };
        let other_group =
            create_group(&state, other_course_id, &other_auth, "Other Course Group").await;
        let err = update_outcome_group(
            State(state.clone()),
            Path(parent.id),
            auth.clone(),
            Some(Json(UpdateOutcomeGroup {
                parent_outcome_group_id: Some(other_group.id),
                ..UpdateOutcomeGroup::default()
            })),
        )
        .await
        .expect_err("cross-context parent must be rejected");
        assert!(matches!(err, ApiError::BadRequest(_)));

        teardown(&pool, course_id, &[teacher_id]).await;
        teardown(&pool, other_course_id, &[other_teacher_id]).await;
    }

    // -----------------------------------------------------------------------
    // Phase 3: context-scoped outcome navigation
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn root_outcome_group_is_created_once_and_course_scoped() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (course_id, teacher_id) = seed_course_with_teacher(&pool, "root").await;
        let auth = AuthUser {
            id: teacher_id,
            role: "teacher".to_string(),
        };
        let state = test_state(&pool);

        // The first request lazily creates the root group and redirects to it.
        let response = root_outcome_group(
            State(state.clone()),
            Path(course_id),
            axum::http::HeaderMap::new(),
            auth.clone(),
        )
        .await
        .expect("root outcome group");
        assert_eq!(response.status(), StatusCode::FOUND);
        let location = response
            .headers()
            .get(axum::http::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .expect("location header")
            .to_string();

        let (root_id, root_course_id, root_title): (i64, Option<i64>, String) = sqlx::query_as(
            "SELECT id, course_id, title FROM outcome_groups
             WHERE course_id = $1 AND root_group AND workflow_state = 'active'",
        )
        .bind(course_id)
        .fetch_one(&pool)
        .await
        .expect("root group row");
        assert_eq!(root_course_id, Some(course_id));
        // Rails' `redirect_to` makes the location absolute with the host the
        // request arrived on; the port falls back to "localhost" when the
        // request carries no Host header.
        assert_eq!(
            location,
            format!("http://localhost/api/v1/courses/{course_id}/outcome_groups/{root_id}")
        );

        // Canvas titles the root group after its context.
        let course_name: String = sqlx::query_scalar("SELECT name FROM courses WHERE id = $1")
            .bind(course_id)
            .fetch_one(&pool)
            .await
            .expect("course name");
        assert_eq!(root_title, course_name);

        // A second request reuses the row instead of creating another root.
        let again = root_outcome_group(
            State(state.clone()),
            Path(course_id),
            axum::http::HeaderMap::new(),
            auth.clone(),
        )
        .await
        .expect("root outcome group again");
        assert_eq!(again.status(), StatusCode::FOUND);
        assert_eq!(
            again
                .headers()
                .get(axum::http::header::LOCATION)
                .and_then(|value| value.to_str().ok()),
            Some(location.as_str())
        );
        let root_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM outcome_groups WHERE course_id = $1 AND root_group",
        )
        .bind(course_id)
        .fetch_one(&pool)
        .await
        .expect("root group count");
        assert_eq!(root_count, 1);

        // The course-scoped show route resolves the redirect target.
        let Json(shown) =
            show_course_outcome_group(State(state.clone()), Path((course_id, root_id)), auth)
                .await
                .expect("show root outcome group");
        assert_eq!(shown.id, root_id);
        assert_eq!(
            shown.url,
            format!("/api/v1/courses/{course_id}/outcome_groups/{root_id}")
        );
        assert!(shown.can_edit);

        teardown(&pool, course_id, &[teacher_id]).await;
    }

    #[tokio::test]
    async fn course_outcome_group_show_rejects_other_courses() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (course_id, teacher_id) = seed_course_with_teacher(&pool, "scope").await;
        let (other_course_id, other_teacher_id) =
            seed_course_with_teacher(&pool, "scope-other").await;
        let auth = AuthUser {
            id: teacher_id,
            role: "teacher".to_string(),
        };
        let state = test_state(&pool);

        let group = create_group(&state, course_id, &auth, "Scoped Group").await;
        let Json(shown) =
            show_course_outcome_group(State(state.clone()), Path((course_id, group.id)), auth)
                .await
                .expect("show own group");
        assert_eq!(shown.id, group.id);

        // Admin bypasses enrollment, so the 404 proves the context scoping.
        let admin = AuthUser {
            id: teacher_id,
            role: "admin".to_string(),
        };
        let err = show_course_outcome_group(
            State(state.clone()),
            Path((other_course_id, group.id)),
            admin,
        )
        .await
        .expect_err("group of another course must 404");
        assert!(matches!(err, ApiError::NotFound));

        teardown(&pool, course_id, &[teacher_id]).await;
        teardown(&pool, other_course_id, &[other_teacher_id]).await;
    }

    #[tokio::test]
    async fn course_outcome_group_links_lists_only_course_links() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (course_id, teacher_id) = seed_course_with_teacher(&pool, "link-index").await;
        let (other_course_id, other_teacher_id) =
            seed_course_with_teacher(&pool, "link-index-other").await;
        let auth = AuthUser {
            id: teacher_id,
            role: "teacher".to_string(),
        };
        let other_auth = AuthUser {
            id: other_teacher_id,
            role: "teacher".to_string(),
        };
        let state = test_state(&pool);

        let group = create_group(&state, course_id, &auth, "Course Links").await;
        let other_group =
            create_group(&state, other_course_id, &other_auth, "Other Course Links").await;

        let (_, Json(link)) = link_outcome_by_group_id(
            State(state.clone()),
            Path(group.id),
            auth.clone(),
            ApiJson(LinkOutcome {
                outcome_id: None,
                move_from: None,
                title: Some("Link Index Outcome".to_string()),
                display_name: None,
                description: None,
            }),
        )
        .await
        .expect("link course outcome");
        let outcome_id = link.outcome.id;

        let (_, Json(other_link)) = link_outcome_by_group_id(
            State(state.clone()),
            Path(other_group.id),
            other_auth,
            ApiJson(LinkOutcome {
                outcome_id: None,
                move_from: None,
                title: Some("Other Course Outcome".to_string()),
                display_name: None,
                description: None,
            }),
        )
        .await
        .expect("link other course outcome");
        let other_outcome_id = other_link.outcome.id;

        // Only the links of the requested course are returned.
        let Json(rows) =
            list_course_outcome_group_links(State(state.clone()), Path(course_id), auth.clone())
                .await
                .expect("list course links");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].outcome.id, outcome_id);
        assert_eq!(rows[0].outcome_group.id, group.id);
        assert_eq!(
            rows[0].url,
            format!(
                "/api/v1/courses/{course_id}/outcome_groups/{}/outcomes/{outcome_id}",
                group.id
            )
        );
        assert_eq!(rows[0].can_unlink, Some(true));
        assert!(!rows[0].assessed);

        // Assessing the outcome flips the Canvas `assessed` flag.
        sqlx::query(
            "INSERT INTO learning_outcome_results (outcome_id, user_id, score)
             VALUES ($1, $2, $3)",
        )
        .bind(outcome_id)
        .bind(teacher_id)
        .bind(4.0_f64)
        .execute(&pool)
        .await
        .expect("seed outcome result");
        let Json(rows) =
            list_course_outcome_group_links(State(state.clone()), Path(course_id), auth)
                .await
                .expect("list assessed course links");
        assert!(rows[0].assessed);

        sqlx::query("DELETE FROM learning_outcome_results WHERE outcome_id = ANY($1)")
            .bind(vec![outcome_id, other_outcome_id])
            .execute(&pool)
            .await
            .expect("cleanup results");
        sqlx::query("DELETE FROM learning_outcomes WHERE id = ANY($1)")
            .bind(vec![outcome_id, other_outcome_id])
            .execute(&pool)
            .await
            .expect("cleanup outcomes");
        teardown(&pool, course_id, &[teacher_id]).await;
        teardown(&pool, other_course_id, &[other_teacher_id]).await;
    }

    #[tokio::test]
    async fn account_outcome_groups_require_account_admin() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let prefix = format!(
            "outcomes-account-{}-{}",
            std::process::id(),
            Utc::now().timestamp_millis()
        );
        let account_id: i64 =
            sqlx::query_scalar("INSERT INTO accounts (name) VALUES ($1) RETURNING id")
                .bind(format!("{prefix} account"))
                .fetch_one(&pool)
                .await
                .expect("seed account");
        let account_admin_id: i64 = sqlx::query_scalar(
            "INSERT INTO users (name, email, password_hash) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind("Account Outcomes Admin")
        .bind(format!("{prefix}-admin@test.local"))
        .bind("unused-test-hash")
        .fetch_one(&pool)
        .await
        .expect("seed account admin");
        let outsider_id: i64 = sqlx::query_scalar(
            "INSERT INTO users (name, email, password_hash) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind("Account Outcomes Outsider")
        .bind(format!("{prefix}-outsider@test.local"))
        .bind("unused-test-hash")
        .fetch_one(&pool)
        .await
        .expect("seed outsider");
        sqlx::query(
            "INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'admin')",
        )
        .bind(account_id)
        .bind(account_admin_id)
        .execute(&pool)
        .await
        .expect("grant account admin");

        let active_group_id: i64 = sqlx::query_scalar(
            "INSERT INTO outcome_groups (course_id, context_type, context_id, title)
             VALUES (NULL, 'Account', $1, $2) RETURNING id",
        )
        .bind(account_id)
        .bind(format!("{prefix} active group"))
        .fetch_one(&pool)
        .await
        .expect("seed account group");
        let deleted_group_id: i64 = sqlx::query_scalar(
            "INSERT INTO outcome_groups (course_id, context_type, context_id, title, workflow_state)
             VALUES (NULL, 'Account', $1, $2, 'deleted') RETURNING id",
        )
        .bind(account_id)
        .bind(format!("{prefix} deleted group"))
        .fetch_one(&pool)
        .await
        .expect("seed deleted account group");

        let state = test_state(&pool);
        let account_admin = AuthUser {
            id: account_admin_id,
            role: "student".to_string(),
        };
        let Json(rows) =
            list_account_outcome_groups(State(state.clone()), Path(account_id), account_admin)
                .await
                .expect("account admin lists groups");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, active_group_id);
        assert_eq!(rows[0].context_type.as_deref(), Some("Account"));
        assert_eq!(
            rows[0].url,
            format!("/api/v1/accounts/{account_id}/outcome_groups/{active_group_id}")
        );
        assert!(rows[0].can_edit);

        // Non-admins may not read account outcomes.
        let outsider = AuthUser {
            id: outsider_id,
            role: "student".to_string(),
        };
        let err = list_account_outcome_groups(State(state.clone()), Path(account_id), outsider)
            .await
            .expect_err("non-admin must be forbidden");
        assert!(matches!(err, ApiError::Forbidden));

        // Global admins always may.
        let global_admin = AuthUser {
            id: outsider_id,
            role: "admin".to_string(),
        };
        let Json(rows) =
            list_account_outcome_groups(State(state.clone()), Path(account_id), global_admin)
                .await
                .expect("global admin lists groups");
        assert_eq!(rows.len(), 1);

        sqlx::query("DELETE FROM outcome_groups WHERE id = ANY($1)")
            .bind(vec![active_group_id, deleted_group_id])
            .execute(&pool)
            .await
            .expect("cleanup account groups");
        sqlx::query("DELETE FROM accounts WHERE id = $1")
            .bind(account_id)
            .execute(&pool)
            .await
            .expect("cleanup account");
        sqlx::query("DELETE FROM users WHERE id = ANY($1)")
            .bind(vec![account_admin_id, outsider_id])
            .execute(&pool)
            .await
            .expect("cleanup users");
    }

    #[tokio::test]
    async fn account_group_show_update_subgroups_and_delete() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let prefix = format!(
            "outcomes-deep-{}-{}",
            std::process::id(),
            Utc::now().timestamp_millis()
        );
        let account_id: i64 =
            sqlx::query_scalar("INSERT INTO accounts (name) VALUES ($1) RETURNING id")
                .bind(format!("{prefix} account"))
                .fetch_one(&pool)
                .await
                .expect("seed account");
        let admin_id: i64 = sqlx::query_scalar(
            "INSERT INTO users (name, email, password_hash) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind("Deep Outcomes Admin")
        .bind(format!("{prefix}@test.local"))
        .bind("unused-test-hash")
        .fetch_one(&pool)
        .await
        .expect("seed account admin");
        sqlx::query(
            "INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'admin')",
        )
        .bind(account_id)
        .bind(admin_id)
        .execute(&pool)
        .await
        .expect("grant account admin");

        let group_id: i64 = sqlx::query_scalar(
            "INSERT INTO outcome_groups (course_id, context_type, context_id, title)
             VALUES (NULL, 'Account', $1, $2) RETURNING id",
        )
        .bind(account_id)
        .bind(format!("{prefix} parent"))
        .fetch_one(&pool)
        .await
        .expect("seed account group");
        let child_z: i64 = sqlx::query_scalar(
            "INSERT INTO outcome_groups
                 (course_id, context_type, context_id, parent_outcome_group_id, title)
             VALUES (NULL, 'Account', $1, $2, $3) RETURNING id",
        )
        .bind(account_id)
        .bind(group_id)
        .bind(format!("{prefix} child zeta"))
        .fetch_one(&pool)
        .await
        .expect("seed zeta child");
        let child_a: i64 = sqlx::query_scalar(
            "INSERT INTO outcome_groups
                 (course_id, context_type, context_id, parent_outcome_group_id, title)
             VALUES (NULL, 'Account', $1, $2, $3) RETURNING id",
        )
        .bind(account_id)
        .bind(group_id)
        .bind(format!("{prefix} child alpha"))
        .fetch_one(&pool)
        .await
        .expect("seed alpha child");
        let child_ids = vec![child_z, child_a];

        let state = test_state(&pool);
        let admin = AuthUser {
            id: admin_id,
            role: "student".to_string(),
        };

        let Json(shown) = show_account_outcome_group(
            State(state.clone()),
            Path((account_id, group_id)),
            admin.clone(),
        )
        .await
        .expect("show account group");
        assert_eq!(shown.id, group_id);
        assert!(shown.can_edit);

        // Canvas refuses to update a group WITHOUT a parent — the context's
        // root — with 400 and the body "error", and it answers before the
        // write (`outcome_groups_api_controller.rb:275-278`).
        let err = update_account_outcome_group(
            State(state.clone()),
            Path((account_id, group_id)),
            admin.clone(),
            Some(Json(UpdateOutcomeGroup {
                title: Some(format!("{prefix} renamed")),
                ..Default::default()
            })),
        )
        .await
        .expect_err("the account's root group cannot be renamed");
        assert!(
            matches!(err, ApiError::Canvas { status, .. } if status == StatusCode::BAD_REQUEST),
            "Canvas refuses a root group with 400, got {err:?}"
        );

        // A child has a parent, so Canvas updates it.
        let Json(updated) = update_account_outcome_group(
            State(state.clone()),
            Path((account_id, child_ids[0])),
            admin.clone(),
            Some(Json(UpdateOutcomeGroup {
                title: Some(format!("{prefix} renamed")),
                ..Default::default()
            })),
        )
        .await
        .expect("update account group");
        assert_eq!(updated.title, format!("{prefix} renamed"));

        // Canvas orders subgroups by title.
        let Json(subgroups) = list_account_outcome_subgroups(
            State(state.clone()),
            Path((account_id, group_id)),
            admin.clone(),
        )
        .await
        .expect("list subgroups");
        assert_eq!(subgroups.len(), 2);
        assert_eq!(
            subgroups[0].title,
            format!("{prefix} child alpha"),
            "subgroups are title-ordered"
        );
        assert_eq!(subgroups[1].id, child_ids[0]);

        // Canvas refuses to delete a context's **root** group — the group
        // without a parent (`outcome_groups_api_controller.rb:317-320`) — with
        // 400 and the body "error", and it answers before the destroy, so
        // the group and its links are left alone.
        let err = delete_account_outcome_group(
            State(state.clone()),
            Path((account_id, group_id)),
            admin.clone(),
        )
        .await
        .expect_err("the account's root group cannot be deleted");
        assert!(
            matches!(err, ApiError::Canvas { status, .. } if status == StatusCode::BAD_REQUEST),
            "Canvas refuses a root group with 400, got {err:?}"
        );

        // A child of the root is deletable, and the scoped delete renders the
        // deleted group (Canvas destroy), unlike the legacy unscoped DELETE
        // which returns 204.
        let Json(deleted) = delete_account_outcome_group(
            State(state.clone()),
            Path((account_id, child_ids[0])),
            admin.clone(),
        )
        .await
        .expect("delete account group");
        assert_eq!(deleted.id, child_ids[0]);
        let deleted_state: String =
            sqlx::query_scalar("SELECT workflow_state FROM outcome_groups WHERE id = $1")
                .bind(child_ids[0])
                .fetch_one(&pool)
                .await
                .expect("deleted group state");
        assert_eq!(deleted_state, "deleted");
        let err = show_account_outcome_group(
            State(state.clone()),
            Path((account_id, child_ids[0])),
            admin,
        )
        .await
        .expect_err("deleted group is gone");
        assert!(matches!(err, ApiError::NotFound));

        sqlx::query("DELETE FROM outcome_groups WHERE id = $1")
            .bind(group_id)
            .execute(&pool)
            .await
            .expect("cleanup parent group");
        sqlx::query("DELETE FROM outcome_groups WHERE id = ANY($1)")
            .bind(child_ids)
            .execute(&pool)
            .await
            .expect("cleanup child groups");
        sqlx::query("DELETE FROM accounts WHERE id = $1")
            .bind(account_id)
            .execute(&pool)
            .await
            .expect("cleanup account");
        sqlx::query("DELETE FROM users WHERE id = $1")
            .bind(admin_id)
            .execute(&pool)
            .await
            .expect("cleanup user");
    }

    #[tokio::test]
    async fn account_group_routes_scope_to_account_and_admin() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let prefix = format!(
            "outcomes-deep-scope-{}-{}",
            std::process::id(),
            Utc::now().timestamp_millis()
        );
        let account_id: i64 =
            sqlx::query_scalar("INSERT INTO accounts (name) VALUES ($1) RETURNING id")
                .bind(format!("{prefix} account"))
                .fetch_one(&pool)
                .await
                .expect("seed account");
        let other_account_id: i64 =
            sqlx::query_scalar("INSERT INTO accounts (name) VALUES ($1) RETURNING id")
                .bind(format!("{prefix} other account"))
                .fetch_one(&pool)
                .await
                .expect("seed other account");
        let admin_id: i64 = sqlx::query_scalar(
            "INSERT INTO users (name, email, password_hash) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind("Scoped Outcomes Admin")
        .bind(format!("{prefix}@test.local"))
        .bind("unused-test-hash")
        .fetch_one(&pool)
        .await
        .expect("seed admin");
        let outsider_id: i64 = sqlx::query_scalar(
            "INSERT INTO users (name, email, password_hash) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind("Scoped Outcomes Outsider")
        .bind(format!("{prefix}-outsider@test.local"))
        .bind("unused-test-hash")
        .fetch_one(&pool)
        .await
        .expect("seed outsider");
        sqlx::query(
            "INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'admin')",
        )
        .bind(account_id)
        .bind(admin_id)
        .execute(&pool)
        .await
        .expect("grant account admin");

        let group_id: i64 = sqlx::query_scalar(
            "INSERT INTO outcome_groups (course_id, context_type, context_id, title)
             VALUES (NULL, 'Account', $1, $2) RETURNING id",
        )
        .bind(other_account_id)
        .bind(format!("{prefix} other group"))
        .fetch_one(&pool)
        .await
        .expect("seed other-account group");

        let state = test_state(&pool);
        let admin = AuthUser {
            id: admin_id,
            role: "student".to_string(),
        };

        // A group belonging to another account is 404, not 403.
        let err = show_account_outcome_group(
            State(state.clone()),
            Path((account_id, group_id)),
            admin.clone(),
        )
        .await
        .expect_err("cross-account group must 404");
        assert!(matches!(err, ApiError::NotFound));

        let err = show_account_outcome_group(
            State(state.clone()),
            Path((i64::MAX, group_id)),
            admin.clone(),
        )
        .await
        .expect_err("unknown account must 404");
        assert!(matches!(err, ApiError::NotFound));

        let outsider = AuthUser {
            id: outsider_id,
            role: "student".to_string(),
        };
        let err = show_account_outcome_group(
            State(state.clone()),
            Path((other_account_id, group_id)),
            outsider,
        )
        .await
        .expect_err("non-admin must be forbidden");
        assert!(matches!(err, ApiError::Forbidden));

        sqlx::query("DELETE FROM outcome_groups WHERE id = $1")
            .bind(group_id)
            .execute(&pool)
            .await
            .expect("cleanup group");
        sqlx::query("DELETE FROM accounts WHERE id = ANY($1)")
            .bind(vec![account_id, other_account_id])
            .execute(&pool)
            .await
            .expect("cleanup accounts");
        sqlx::query("DELETE FROM users WHERE id = ANY($1)")
            .bind(vec![admin_id, outsider_id])
            .execute(&pool)
            .await
            .expect("cleanup users");
    }

    #[tokio::test]
    async fn course_scoped_group_update_and_delete_require_context() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (course_id, teacher_id) = seed_course_with_teacher(&pool, "deep-update").await;
        let (other_course_id, other_teacher_id) =
            seed_course_with_teacher(&pool, "deep-update-other").await;
        let state = test_state(&pool);
        let teacher = AuthUser {
            id: teacher_id,
            role: "teacher".to_string(),
        };
        let group = create_group(&state, course_id, &teacher, "original title").await;

        // A teacher of another course cannot reach the group through their URL.
        let other_teacher = AuthUser {
            id: other_teacher_id,
            role: "teacher".to_string(),
        };
        let err = update_course_outcome_group(
            State(state.clone()),
            Path((other_course_id, group.id)),
            other_teacher,
            Some(Json(UpdateOutcomeGroup {
                title: Some("hijacked".into()),
                ..Default::default()
            })),
        )
        .await
        .expect_err("foreign context must 404");
        assert!(matches!(err, ApiError::NotFound));

        let Json(updated) = update_course_outcome_group(
            State(state.clone()),
            Path((course_id, group.id)),
            teacher.clone(),
            Some(Json(UpdateOutcomeGroup {
                title: Some("course scoped title".into()),
                ..Default::default()
            })),
        )
        .await
        .expect("course-scoped update");
        assert_eq!(updated.title, "course scoped title");
        assert!(updated.can_edit);

        // The group the port created is a CHILD of the course's root group:
        // `create_outcome_group` makes the port's own creation Canvas-shaped,
        // because Canvas' `create` only ever builds a child
        // (`outcome_groups_api_controller.rb:654`). The refusal is for a group
        // WITHOUT a parent — the context's root
        // (`outcome_groups_api_controller.rb:313-320`).
        let root_id: Option<i64> =
            sqlx::query_scalar("SELECT parent_outcome_group_id FROM outcome_groups WHERE id = $1")
                .bind(group.id)
                .fetch_one(&pool)
                .await
                .expect("the created group's parent");
        let root_id = root_id.expect("the created group is a child of the course's root");

        let err = delete_course_outcome_group(
            State(state.clone()),
            Path((course_id, root_id)),
            teacher.clone(),
        )
        .await
        .expect_err("the course's root group cannot be deleted");
        assert!(
            matches!(err, ApiError::Canvas { status, .. } if status == StatusCode::BAD_REQUEST),
            "Canvas refuses a root group with 400, got {err:?}"
        );

        // A group with a parent is a child, and a child is deletable: the
        // scoped delete renders the deleted group (Canvas destroy), unlike
        // the legacy unscoped DELETE which returns 204.
        let parent = create_group(&state, course_id, &teacher, "parent title").await;
        let Json(reparented) = update_course_outcome_group(
            State(state.clone()),
            Path((course_id, group.id)),
            teacher.clone(),
            Some(Json(UpdateOutcomeGroup {
                parent_outcome_group_id: Some(parent.id),
                ..Default::default()
            })),
        )
        .await
        .expect("give the group a parent");
        assert_eq!(
            reparented.parent_outcome_group.map(|group| group.id),
            Some(parent.id)
        );

        let Json(deleted) = delete_course_outcome_group(
            State(state.clone()),
            Path((course_id, group.id)),
            teacher.clone(),
        )
        .await
        .expect("course-scoped delete");
        assert_eq!(deleted.id, group.id);
        let deleted_state: String =
            sqlx::query_scalar("SELECT workflow_state FROM outcome_groups WHERE id = $1")
                .bind(group.id)
                .fetch_one(&pool)
                .await
                .expect("deleted group state");
        assert_eq!(deleted_state, "deleted");

        let err =
            delete_course_outcome_group(State(state.clone()), Path((course_id, group.id)), teacher)
                .await
                .expect_err("second delete is 404");
        assert!(matches!(err, ApiError::NotFound));

        sqlx::query("DELETE FROM outcome_groups WHERE id = $1")
            .bind(group.id)
            .execute(&pool)
            .await
            .expect("cleanup group");
        teardown(&pool, course_id, &[teacher_id]).await;
        teardown(&pool, other_course_id, &[other_teacher_id]).await;
    }
}
