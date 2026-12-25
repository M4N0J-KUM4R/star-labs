//! star-groups — Canvas-style groups and group memberships for star-lms.
//!
//! Exposes `pub fn router() -> axum::Router<AppState>`.

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{header, StatusCode},
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use star_auth::AuthUser;
use star_common::{ApiError, ApiJson, AppState};
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------------
// Domain types
// ---------------------------------------------------------------------------

/// The group columns the group endpoints read.
///
/// Canvas renders a group from `lib/api/v1/group.rb:29-32` (the attributes)
/// plus the fields `group_json` merges in (context data, context name,
/// avatar, role, leader, submission flag, concluded flag and the
/// non-collaborative flag). The columns below are the port's mirror of that
/// set; migration 0248 adds the ones the port was missing.
const GROUP_COLUMNS: &str =
    "id, course_id, account_id, name, description, workflow_state, join_level, \
     group_category_id, created_at, updated_at, is_public, max_membership, members_count, \
     storage_quota_mb, context_type, context_name, avatar_url, role, leader, has_submission, \
     concluded, non_collaborative, sis_source_id, sis_batch_id";

/// The group columns with a table alias, for the queries that join the
/// groups table with another one.
fn group_columns(alias: &str) -> String {
    GROUP_COLUMNS
        .split(", ")
        .map(|column| format!("{alias}.{column}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Group record matching Canvas API v1 shape.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Group {
    pub id: i64,
    pub course_id: Option<i64>,
    /// Canvas `groups.account_id` — the account of an account-scoped group.
    pub account_id: Option<i64>,
    pub name: String,
    pub description: Option<String>,
    pub workflow_state: String,
    pub join_level: String,
    pub group_category_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Canvas `groups.is_public`.
    pub is_public: bool,
    /// Canvas `groups.max_membership`.
    pub max_membership: Option<i64>,
    /// Canvas `Group#members_count` — the participating memberships.
    pub members_count: i64,
    /// Canvas `Group#storage_quota_mb`.
    pub storage_quota_mb: Option<i64>,
    /// Canvas `groups.context_type` — "Course" or "Account".
    pub context_type: Option<String>,
    /// Canvas `group.context.name`.
    pub context_name: Option<String>,
    /// Canvas `group.avatar_attachment`, rendered as a thumbnail URL.
    pub avatar_url: Option<String>,
    /// Canvas `group.group_category.role`.
    pub role: Option<String>,
    /// Canvas `group.leader` (`groups.leader_id`).
    pub leader: Option<i64>,
    /// Canvas `Group#submission?`.
    pub has_submission: bool,
    /// Canvas `group.context.concluded?`.
    pub concluded: bool,
    /// Canvas `groups.non_collaborative`.
    pub non_collaborative: bool,
    /// Canvas `groups.sis_source_id` — rendered as `sis_group_id`.
    pub sis_source_id: Option<i64>,
    /// Canvas `groups.sis_batch_id` — rendered as `sis_import_id`.
    pub sis_batch_id: Option<i64>,
}

/// Canvas `group_json` — the key set Canvas returns for a group
/// (`lib/api/v1/group.rb:41-112`). Canvas renders neither the group's
/// `workflow_state` nor its `updated_at`, so neither is in this struct.
#[derive(Debug, Clone, Serialize)]
pub struct GroupResponse {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub is_public: bool,
    pub join_level: String,
    pub group_category_id: Option<i64>,
    pub max_membership: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub members_count: i64,
    pub storage_quota_mb: Option<i64>,
    pub context_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub course_id: Option<i64>,
    /// Canvas `context_data` names the context id after the context type
    /// (`lib/api/v1/context.rb:37-40`), so an account-scoped group carries
    /// `account_id` and no `course_id`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_id: Option<i64>,
    pub context_name: Option<String>,
    pub avatar_url: Option<String>,
    pub role: Option<String>,
    /// Canvas renders the leader with `user_display_json`, or null.
    pub leader: Option<serde_json::Value>,
    /// Canvas `lib/api/v1/group.rb:88-89`: `group.sis_source_id`, present only
    /// when the caller may read SIS data on the group's root account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sis_group_id: Option<serde_json::Value>,
    /// Canvas `lib/api/v1/group.rb:91-92`: `group.sis_batch_id`, present only
    /// when the caller may manage SIS data on the group's root account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sis_import_id: Option<serde_json::Value>,
    pub has_submission: bool,
    pub concluded: bool,
    pub non_collaborative: bool,
}

/// What the caller may see of a group's SIS data
/// (`lib/api/v1/group.rb:88-92`).
#[derive(Debug, Clone, Copy)]
struct GroupSis {
    /// `group.root_account.grants_any_right?(user, :read_sis, :manage_sis)`
    read_sis: bool,
    /// `group.root_account.grants_right?(user, :manage_sis)`
    manage_sis: bool,
}

/// Canvas' `anonymous_id` is the user id in base 36
/// (`lib/api/v1/user.rb:235`: `user.id.to_s(36)`).
fn base36_id(id: i64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut value = id.unsigned_abs();
    let mut out = Vec::new();
    while value > 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// Load the `user_display_json` of every group's leader
/// (`lib/api/v1/group.rb:53` → `lib/api/v1/user.rb:222`).
async fn load_leader_displays(
    pool: &PgPool,
    groups: &[Group],
) -> Result<std::collections::HashMap<i64, serde_json::Value>, ApiError> {
    let leader_ids: Vec<i64> = groups.iter().filter_map(|g| g.leader).collect();
    if leader_ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let rows: Vec<(i64, String, Option<String>)> = sqlx::query_as(
        r#"
        SELECT u.id, COALESCE(u.short_name, u.name) AS display_name, p.avatar_url
        FROM users u
        LEFT JOIN user_profiles p ON p.user_id = u.id
        WHERE u.id = ANY($1)
        "#,
    )
    .bind(&leader_ids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, display_name, avatar_url)| {
            (
                id,
                serde_json::json!({
                    "id": id,
                    "anonymous_id": base36_id(id),
                    "display_name": display_name,
                    "avatar_image_url": avatar_url,
                    "html_url": format!("/users/{id}"),
                    "pronouns": serde_json::Value::Null,
                }),
            )
        })
        .collect())
}

/// Build the Canvas group response for one group.
fn group_response(
    group: Group,
    leaders: &std::collections::HashMap<i64, serde_json::Value>,
    sis: GroupSis,
) -> GroupResponse {
    // Canvas `context_data` (`lib/api/v1/context.rb:37-40`) names the context
    // id after the context type, so only one of the two is rendered.
    let (course_id, account_id) = match group.context_type.as_deref() {
        Some("Account") => (None, group.account_id.or(group.course_id)),
        _ => (group.course_id, None),
    };
    GroupResponse {
        id: group.id,
        name: group.name,
        description: group.description,
        is_public: group.is_public,
        join_level: group.join_level,
        group_category_id: group.group_category_id,
        max_membership: group.max_membership,
        created_at: group.created_at,
        members_count: group.members_count,
        storage_quota_mb: group.storage_quota_mb,
        context_type: group.context_type,
        course_id,
        account_id,
        context_name: group.context_name,
        avatar_url: group.avatar_url,
        role: group.role,
        leader: group.leader.and_then(|id| leaders.get(&id).cloned()),
        sis_group_id: sis
            .read_sis
            .then(|| serde_json::Value::from(group.sis_source_id)),
        sis_import_id: sis
            .manage_sis
            .then(|| serde_json::Value::from(group.sis_batch_id)),
        has_submission: group.has_submission,
        concluded: group.concluded,
        non_collaborative: group.non_collaborative,
    }
}

/// Build the Canvas group responses for a list of groups.
async fn group_responses(
    pool: &PgPool,
    groups: Vec<Group>,
    sis: &HashMap<i64, GroupSis>,
) -> Result<Vec<GroupResponse>, ApiError> {
    let leaders = load_leader_displays(pool, &groups).await?;
    let mut responses = Vec::with_capacity(groups.len());
    for group in groups {
        let visibility = sis.get(&group.id).copied().unwrap_or(GroupSis {
            read_sis: false,
            manage_sis: false,
        });
        responses.push(group_response(group, &leaders, visibility));
    }
    Ok(responses)
}

/// Build the Canvas group response for one group.
async fn group_response_for(
    pool: &PgPool,
    group: Group,
    sis: &HashMap<i64, GroupSis>,
) -> Result<GroupResponse, ApiError> {
    let leaders = load_leader_displays(pool, std::slice::from_ref(&group)).await?;
    let visibility = sis.get(&group.id).copied().unwrap_or(GroupSis {
        read_sis: false,
        manage_sis: false,
    });
    Ok(group_response(group, &leaders, visibility))
}

/// The SIS visibility of each context, keyed by context id.
///
/// Canvas renders `sis_group_id` / `sis_group_category_id` when the caller may
/// read SIS data on the context's root account, and `sis_import_id` when the
/// caller may manage it (`lib/api/v1/group.rb:88-92`,
/// `lib/api/v1/group_category.rb:49-58`).
///
/// Each context is given as its id and the id of the account it belongs to.
async fn sis_visibility(
    pool: &PgPool,
    user_id: i64,
    contexts: &[(i64, Option<i64>)],
) -> Result<HashMap<i64, GroupSis>, ApiError> {
    let mut account_ids: Vec<i64> = Vec::new();
    for (_, account_id) in contexts {
        if let Some(account_id) = account_id {
            if !account_ids.contains(account_id) {
                account_ids.push(*account_id);
            }
        }
    }

    // The root account of each account.
    let mut root_of: HashMap<i64, i64> = HashMap::new();
    if !account_ids.is_empty() {
        let rows: Vec<(i64, Option<i64>)> =
            sqlx::query_as("SELECT id, root_account_id FROM accounts WHERE id = ANY($1)")
                .bind(&account_ids)
                .fetch_all(pool)
                .await?;
        for (id, root_account_id) in rows {
            // Canvas `Account#root_account?` (`app/models/account.rb:854-862`)
            // is `root_account_id.zero?`; `Account#root_account`
            // (`app/models/account.rb:868-872`) then returns the account itself.
            let root = match root_account_id {
                Some(root) if root != 0 => root,
                _ => id,
            };
            root_of.insert(id, root);
        }
    }

    let mut root_cache: HashMap<i64, GroupSis> = HashMap::new();
    let mut out = HashMap::new();
    for (context_id, account_id) in contexts {
        let Some(account_id) = account_id else {
            continue;
        };
        let root = root_of.get(account_id).copied().unwrap_or(*account_id);
        let visibility = match root_cache.get(&root) {
            Some(visibility) => *visibility,
            None => {
                let visibility = GroupSis {
                    read_sis: account_any_permission_enabled(
                        pool,
                        user_id,
                        root,
                        &["read_sis", "manage_sis"],
                    )
                    .await?,
                    manage_sis: account_permission_enabled(pool, user_id, root, "manage_sis")
                        .await?,
                };
                root_cache.insert(root, visibility);
                visibility
            }
        };
        out.insert(*context_id, visibility);
    }
    Ok(out)
}

/// The SIS visibility of every group, keyed by group id.
///
/// The root account of a group is the root account of its context — Canvas
/// `Group#root_account` (`app/models/group.rb:626` sets it from the context's
/// root account).
async fn group_sis_visibility(
    pool: &PgPool,
    user_id: i64,
    groups: &[Group],
) -> Result<HashMap<i64, GroupSis>, ApiError> {
    if groups.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<i64> = groups.iter().map(|g| g.id).collect();
    let contexts: Vec<(i64, Option<i64>)> = sqlx::query_as(
        r#"
        SELECT g.id, COALESCE(c.account_id, g.account_id)
        FROM groups g
        LEFT JOIN courses c ON c.id = g.course_id
        WHERE g.id = ANY($1)
        "#,
    )
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    sis_visibility(pool, user_id, &contexts).await
}

/// The SIS visibility of every group category, keyed by category id.
async fn group_category_sis_visibility(
    pool: &PgPool,
    user_id: i64,
    categories: &[GroupCategoryRow],
) -> Result<HashMap<i64, GroupSis>, ApiError> {
    if categories.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<i64> = categories.iter().map(|c| c.id).collect();
    let contexts: Vec<(i64, Option<i64>)> = sqlx::query_as(
        r#"
        SELECT gc.id, COALESCE(c.account_id, gc.account_id)
        FROM group_categories gc
        LEFT JOIN courses c ON c.id = gc.course_id
        WHERE gc.id = ANY($1)
        "#,
    )
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    sis_visibility(pool, user_id, &contexts).await
}

/// Refresh the group's `members_count` — Canvas counts the participating
/// memberships (`Group#members_count`, app/models/group.rb:935).
async fn sync_members_count(pool: &PgPool, group_id: i64) -> Result<(), ApiError> {
    sqlx::query(
        r#"
        UPDATE groups
        SET members_count = (
            SELECT COUNT(*) FROM group_memberships gm
            WHERE gm.group_id = $1 AND gm.workflow_state = 'accepted'
        )
        WHERE id = $1
        "#,
    )
    .bind(group_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Request to create a group.
#[derive(Debug, Deserialize)]
pub struct CreateGroup {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "default_join_level")]
    pub join_level: String,
    #[serde(default)]
    pub group_category_id: Option<i64>,
}

/// Canvas' `join_level` default (app/models/group.rb:601).
impl Default for CreateGroup {
    fn default() -> Self {
        CreateGroup {
            name: String::new(),
            description: None,
            join_level: default_join_level(),
            group_category_id: None,
        }
    }
}

fn default_join_level() -> String {
    "invitation_only".to_string()
}

/// Canvas derives a new membership's initial state from the group's join level.
fn membership_initial_workflow_state(join_level: &str) -> &'static str {
    match join_level {
        "parent_context_auto_join" => "accepted",
        "parent_context_request" => "requested",
        _ => "invited",
    }
}

/// Request to update a group.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateGroup {
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub join_level: Option<String>,
}

/// Group membership record matching Canvas API v1 shape.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct GroupMembership {
    pub id: i64,
    pub group_id: i64,
    pub user_id: i64,
    pub workflow_state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Full membership with user info for responses (Canvas group_membership_json).
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct MembershipWithUser {
    pub id: i64,
    pub group_id: i64,
    pub user_id: i64,
    pub user_name: String,
    pub user_email: String,
    pub workflow_state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Whether the member has moderator privileges.
    #[serde(default)]
    pub moderator: bool,
}

/// Request to update a membership (accept request, set moderator).
/// Canvas params are snake_case (`@argument workflow_state` /
/// UPDATABLE_MEMBERSHIP_ATTRIBUTES = %w[workflow_state moderator],
/// group_memberships_controller.rb:245,253-256) — no camelCase rename.
#[derive(Debug, Deserialize)]
pub struct UpdateMembership {
    pub workflow_state: Option<String>,
    pub moderator: Option<bool>,
}

/// Request to add a user to a group.
#[derive(Debug, Deserialize)]
pub struct CreateMembership {
    pub user_id: i64,
}

/// Canvas group_membership_json shape returned by POST /groups/{groupId}/users
/// and POST /groups/{groupId}/invite.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct GroupMembershipJson {
    pub id: i64,
    pub group_id: i64,
    pub user_id: i64,
    pub workflow_state: String,
    pub moderator: bool,
    /// Canvas includes this only on create (include=just_created).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub just_created: Option<bool>,
}

/// Request body for POST /groups/{groupId}/invite (Canvas `invitees[]`).
#[derive(Debug, Default, Deserialize)]
pub struct InviteGroupUsers {
    #[serde(default)]
    pub invitees: Vec<String>,
}

/// Request body for DELETE /groups/{groupId}/users (Canvas `user_ids[]`).
#[derive(Debug, Default, Deserialize)]
pub struct BulkRemoveGroupUsers {
    #[serde(default)]
    pub user_ids: Vec<i64>,
}

/// Query params for DELETE /groups/{groupId}/users fallback
/// (`?user_ids=1,2`).
#[derive(Debug, Deserialize)]
pub struct BulkRemoveGroupUsersQuery {
    pub user_ids: Option<String>,
}

/// Query params for GET /groups/{groupId}/users.
#[derive(Debug, Deserialize)]
pub struct ListGroupUsersQuery {
    pub search_term: Option<String>,
}

/// Query params for GET /users/self/groups.
#[derive(Debug, Deserialize)]
pub struct SelfGroupsQuery {
    pub context_type: Option<String>,
}

/// Query params for GET /accounts/{accountId}/groups
#[derive(Debug, Deserialize)]
pub struct AccountGroupsQuery {
    pub filter: Option<String>,
    pub user_id: Option<i64>,
    pub collaboration_state: Option<String>,
    pub search_term: Option<String>,
}

/// Query params for GET /group_categories/{id}/users
#[derive(Debug, Deserialize)]
pub struct CategoryUsersQuery {
    pub search_term: Option<String>,
    pub unassigned: Option<bool>,
    pub include: Option<Vec<String>>,
}

/// Query params for GET /groups/{groupId}/permissions
#[derive(Debug, Deserialize)]
pub struct PermissionsQuery {
    pub permissions: Option<Vec<String>>,
}

/// Canvas `user_json` for the members of a group.
///
/// Canvas renders the attributes `id`, `name` and `created_at`, the methods
/// `sortable_name` and `short_name`
/// (`lib/api/v1/user.rb:26-29`, `API_USER_JSON_OPTS`) and — for a caller who
/// may read SIS data — the pseudonym's `sis_user_id` and `integration_id`
/// (`lib/api/v1/user.rb:74-77`) and the login id (`lib/api/v1/user.rb:83-85`).
/// The membership state and the role are not part of the user JSON.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct GroupUser {
    pub id: i64,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub sortable_name: String,
    /// Canvas `User#short_name` falls back to the name
    /// (`app/models/user.rb:1213-1215`).
    pub short_name: String,
    /// The SIS ids of the user's pseudonym. The port has no SIS import, so
    /// they are null — but the keys are part of the answer.
    pub sis_user_id: Option<i64>,
    pub integration_id: Option<i64>,
    /// The user's unique id, which Canvas takes from the pseudonym
    /// (`lib/api/v1/user.rb:84`). The port keeps the login in `users.email`.
    pub login_id: Option<String>,
}

/// Group-scoped file metadata (Canvas File shape; no upload/storage).
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct GroupFile {
    pub id: i64,
    pub group_id: i64,
    pub folder: String,
    pub filename: String,
    pub display_name: String,
    pub content_type: String,
    pub size: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Group category row as stored in Postgres.
#[derive(Debug, Clone, sqlx::FromRow)]
struct GroupCategoryRow {
    id: i64,
    course_id: Option<i64>,
    account_id: Option<i64>,
    name: String,
    role: Option<String>,
    self_signup: Option<String>,
    self_signup_end_at: Option<DateTime<Utc>>,
    group_limit: Option<i32>,
    auto_leader: Option<String>,
    non_collaborative: bool,
    created_at: DateTime<Utc>,
    /// Canvas `group_categories.sis_source_id` — `sis_group_category_id`.
    sis_source_id: Option<i64>,
    /// Canvas `group_categories.sis_batch_id` — `sis_import_id`.
    sis_batch_id: Option<i64>,
}

/// Group category response matching the Canvas API v1 shape.
///
/// Canvas `group_category_json` (`lib/api/v1/group_category.rb:31-37`) renders
/// the attributes, the context data, the SIS keys and the category data — and
/// nothing else, so `non_collaborative` is not part of the response.
#[derive(Debug, Clone, Serialize)]
pub struct GroupCategory {
    pub id: i64,
    pub name: String,
    pub role: Option<String>,
    pub self_signup: Option<String>,
    pub self_signup_end_at: Option<DateTime<Utc>>,
    pub group_limit: Option<i32>,
    pub auto_leader: Option<String>,
    pub created_at: DateTime<Utc>,
    pub context_type: String,
    /// Canvas `context_data` (`lib/api/v1/context.rb:37-40`) names the context
    /// id after the context type, so only one of the two is rendered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub course_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_id: Option<i64>,
    /// Canvas `lib/api/v1/group_category.rb:52`: present only when the caller
    /// may read SIS data on the category's root account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sis_group_category_id: Option<serde_json::Value>,
    /// Canvas `lib/api/v1/group_category.rb:55`: present only when the caller
    /// may manage SIS data on the category's root account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sis_import_id: Option<serde_json::Value>,
    pub protected: bool,
    pub allows_multiple_memberships: bool,
    pub is_member: bool,
}

/// Request to create a group category.
#[derive(Debug, Default, Deserialize)]
pub struct CreateGroupCategory {
    pub name: String,
    #[serde(default)]
    pub self_signup: Option<String>,
    #[serde(default)]
    pub self_signup_end_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub group_limit: Option<i32>,
    #[serde(default)]
    pub auto_leader: Option<String>,
    #[serde(default)]
    pub non_collaborative: bool,
    /// Canvas creates this many groups inside the new category (Course only).
    #[serde(default)]
    pub create_group_count: Option<i32>,
}

/// Request to update a group category. Absent fields are left unchanged.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateGroupCategory {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub self_signup: Option<String>,
    #[serde(default)]
    pub self_signup_end_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub group_limit: Option<i32>,
    #[serde(default)]
    pub auto_leader: Option<String>,
}

/// Query params for GET /accounts/{accountId}/group_categories. Canvas filters
/// on `collaboration_state` (all | collaborative | non_collaborative, default
/// collaborative).
#[derive(Debug, Deserialize)]
pub struct AccountCategoriesQuery {
    pub collaboration_state: Option<String>,
}

/// One member returned by POST /group_categories/{id}/assign_unassigned_members
/// (Canvas `new_members` entry; sections are not exposed by this service).
#[derive(Debug, Clone, Serialize)]
pub struct AssignedMember {
    pub user_id: i64,
    pub name: String,
    pub display_name: String,
}

/// One group's share of the assignment result (Canvas response array item).
#[derive(Debug, Clone, Serialize)]
pub struct AssignedGroupMembers {
    pub id: i64,
    pub new_members: Vec<AssignedMember>,
}

const GROUP_CATEGORY_COLUMNS: &str = "id, course_id, account_id, name, role, self_signup, \
     self_signup_end_at, group_limit, auto_leader, non_collaborative, created_at, \
     sis_source_id, sis_batch_id";

/// Canvas protects built-in categories with a role other than "imported".
fn is_protected_role(role: Option<&str>) -> bool {
    matches!(role, Some(r) if r != "imported")
}

/// Canvas "communities" and "student_organized" categories allow several memberships.
fn role_allows_multiple_memberships(role: Option<&str>) -> bool {
    matches!(role, Some("communities") | Some("student_organized"))
}

fn normalize_optional(value: Option<String>) -> Option<String> {
    value.and_then(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn validate_group_category_fields(
    name: &str,
    self_signup: Option<&str>,
    auto_leader: Option<&str>,
    group_limit: Option<i32>,
) -> Result<(), ApiError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(name_required_error());
    }
    if name.chars().count() > 255 {
        return Err(ApiError::BadRequest("Enter a shorter category name".into()));
    }
    if let Some(value) = self_signup {
        if value != "enabled" && value != "restricted" {
            return Err(ApiError::BadRequest(
                "Self-signup needs to be one of the following values: null, 'enabled', 'restricted'"
                    .into(),
            ));
        }
    }
    if let Some(value) = auto_leader {
        if value != "first" && value != "random" {
            return Err(ApiError::BadRequest(
                "AutoLeader type needs to be one of the following values: null, 'first', 'random'"
                    .into(),
            ));
        }
    }
    if let Some(value) = group_limit {
        if value <= 1 {
            return Err(ApiError::BadRequest("Must be greater than 1".into()));
        }
    }
    Ok(())
}

/// Canvas' validation error body for a group category without a name.
///
/// Canvas saves the category and renders the model's errors when the save
/// fails (`app/controllers/group_categories_controller.rb:1069-1072`:
///
/// ```ruby
/// render json: @group_category.errors, status: :bad_request
/// ```
///
/// and the model adds the message `Name is required`
/// (`app/models/group_category.rb:59` and `:64`). The body is the model's
/// errors grouped by attribute, each with its attribute, message and type.
fn name_required_error() -> ApiError {
    ApiError::canvas_json(
        axum::http::StatusCode::BAD_REQUEST,
        serde_json::json!({
            "errors": {
                "name": [{
                    "attribute": "name",
                    "message": "Name is required",
                    "type": "Name is required",
                }],
            },
        }),
    )
}

fn group_category_json(row: GroupCategoryRow, is_member: bool, sis: GroupSis) -> GroupCategory {
    let context_type = if row.course_id.is_some() {
        "Course"
    } else {
        "Account"
    };
    // Canvas `context_data` (`lib/api/v1/context.rb:37-40`) names the context
    // id after the context type, so only one of the two is rendered.
    let (course_id, account_id) = match context_type {
        "Course" => (row.course_id, None),
        _ => (None, row.account_id),
    };
    GroupCategory {
        id: row.id,
        name: row.name,
        protected: is_protected_role(row.role.as_deref()),
        allows_multiple_memberships: role_allows_multiple_memberships(row.role.as_deref()),
        role: row.role,
        self_signup: row.self_signup,
        self_signup_end_at: row.self_signup_end_at,
        group_limit: row.group_limit,
        auto_leader: row.auto_leader,
        created_at: row.created_at,
        context_type: context_type.to_string(),
        course_id,
        account_id,
        sis_group_category_id: sis
            .read_sis
            .then(|| serde_json::Value::from(row.sis_source_id)),
        sis_import_id: sis
            .manage_sis
            .then(|| serde_json::Value::from(row.sis_batch_id)),
        is_member,
    }
}

/// The SIS visibility of one group category.
async fn category_sis(
    pool: &PgPool,
    user_id: i64,
    category: &GroupCategoryRow,
) -> Result<GroupSis, ApiError> {
    Ok(
        group_category_sis_visibility(pool, user_id, std::slice::from_ref(category))
            .await?
            .get(&category.id)
            .copied()
            .unwrap_or(GroupSis {
                read_sis: false,
                manage_sis: false,
            }),
    )
}

// ---------------------------------------------------------------------------
// Permission helpers
// ---------------------------------------------------------------------------

fn is_admin(auth: &AuthUser) -> bool {
    auth.role == "admin"
}

fn is_teacher(auth: &AuthUser) -> bool {
    auth.role == "teacher" || auth.role == "admin"
}

/// The built-in `AccountAdmin` role the port seeds
/// (`migration/crates/star-db/migrations/0267_builtin_account_roles.sql`).
const ACCOUNT_ADMIN_ROLE_ID: i64 = 6;

/// Canvas resolves an account-scoped right through the caller's `AccountUser`
/// rows on the account **and its ancestors**.
///
/// Canvas `Account#grants_right?` (`app/models/account.rb:1693-1710`) asks each
/// of the caller's `AccountUser`s whether the role carries the permission, and
/// `Account#account_users_for` (`app/models/account.rb:1618-1650`) collects
/// those rows over the account's `account_chain`, so a right held on an
/// ancestor account is held on the account too. The role that carries the
/// right must be `AccountAdmin` (`app/models/account_user.rb:171-178` asks
/// `RoleOverride.enabled_for?` for that role); the port stores the role name
/// in `account_users.role`.
///
/// This does not use `star_permissions::is_account_admin`: that helper accepts
/// any `account_users` row, while Canvas only grants an account right to the
/// `AccountAdmin` role.
async fn account_permission_enabled(
    pool: &PgPool,
    user_id: i64,
    account_id: i64,
    permission: &str,
) -> Result<bool, ApiError> {
    let holds_role: Option<(i64,)> = sqlx::query_as(
        r#"
        WITH RECURSIVE account_chain AS (
            SELECT id, parent_account_id, 0 AS depth
            FROM accounts
            WHERE id = $1 AND workflow_state <> 'deleted'
            UNION ALL
            SELECT parent.id, parent.parent_account_id, chain.depth + 1
            FROM accounts parent
            JOIN account_chain chain ON parent.id = chain.parent_account_id
            WHERE parent.workflow_state <> 'deleted'
              AND chain.depth < 10
        )
        -- The literal is cast: Postgres would read a bare `1` as INT4 and the
        -- port decodes the id as INT8.
        SELECT 1::BIGINT
        FROM account_users au
        JOIN account_chain chain ON chain.id = au.account_id
        WHERE au.user_id = $2
          AND au.workflow_state = 'active'
          AND au.role = 'admin'
        LIMIT 1
        "#,
    )
    .bind(account_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    if holds_role.is_none() {
        return Ok(false);
    }

    // A role override on the account or an ancestor wins over the default
    // (`star_permissions::resolve_role_override` walks the same chain).
    if let Some(enabled) =
        star_permissions::resolve_role_override(pool, account_id, ACCOUNT_ADMIN_ROLE_ID, permission)
            .await?
    {
        return Ok(enabled);
    }

    // Otherwise the permission's default for the `AccountAdmin` role
    // (`RoleOverride#uncached_permission_for` -> `enabled`).
    Ok(match star_permissions::lookup_permission(permission) {
        Some(spec) => {
            star_permissions::default_grant(spec, star_permissions::RoleKind::AccountAdmin)
        }
        None => false,
    })
}

/// Canvas `authorized_action(context, user, rights)` grants when the actor
/// holds **any** of the rights
/// (`app/controllers/application_controller.rb:1331-1332` calls
/// `grants_any_right?`).
async fn account_any_permission_enabled(
    pool: &PgPool,
    user_id: i64,
    account_id: i64,
    permissions: &[&str],
) -> Result<bool, ApiError> {
    for permission in permissions {
        if account_permission_enabled(pool, user_id, account_id, permission).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Check if user is enrolled as teacher in a course (or is admin).
async fn check_teacher_or_admin_for_course(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }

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

/// Check if user is enrolled as teacher in a course (or is admin).
/// Returns false for non-admin if no teacher enrollment found.
async fn is_teacher_in_group(
    pool: &PgPool,
    user_id: i64,
    group_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }

    // Get the group's course_id first
    let group: Option<(Option<i64>,)> =
        sqlx::query_as("SELECT course_id FROM groups WHERE id = $1")
            .bind(group_id)
            .fetch_optional(pool)
            .await?;

    let Some((course_id,)) = group else {
        return Ok(false);
    };

    if let Some(cid) = course_id {
        check_teacher_or_admin_for_course(pool, user_id, cid, auth).await
    } else {
        // Account-level group — only admin can manage
        Ok(false)
    }
}

/// Fetch the join_level of an existing, non-deleted group.
async fn fetch_active_group_join_level(
    pool: &PgPool,
    group_id: i64,
) -> Result<Option<String>, ApiError> {
    let group: Option<(String,)> = sqlx::query_as(
        "SELECT join_level FROM groups WHERE id = $1 AND workflow_state != 'deleted'",
    )
    .bind(group_id)
    .fetch_optional(pool)
    .await?;
    Ok(group.map(|(join_level,)| join_level))
}

/// Canvas group :read: admins, course teachers, or any active member.
///
/// Canvas' `Group` policy (`app/models/group.rb:662`) grants the group's
/// permissions when the group's *context* grants the user `:read`:
///
/// ```ruby
/// given { |user, session| !non_collaborative? && (context.is_a?(Account) || context&.grants_right?(user, session, :read) || false) }
/// ```
///
/// so a member of the group's course may read the group even without being a
/// group member — and Canvas' course `:read` still holds for a concluded
/// enrollment (`not_inactive_by_date`, `app/models/enrollment.rb:1454`).
async fn can_read_group(
    pool: &PgPool,
    user_id: i64,
    group_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_teacher_in_group(pool, user_id, group_id, auth).await? {
        return Ok(true);
    }

    // The group's course grants the caller `:read`.
    let course_id: Option<(Option<i64>,)> =
        sqlx::query_as("SELECT course_id FROM groups WHERE id = $1")
            .bind(group_id)
            .fetch_optional(pool)
            .await?;
    if let Some((Some(course_id),)) = course_id {
        if check_course_read_access(pool, user_id, course_id, auth).await? {
            return Ok(true);
        }
    }

    let member: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM group_memberships
        WHERE group_id = $1 AND user_id = $2 AND workflow_state != 'deleted'
        LIMIT 1
        "#,
    )
    .bind(group_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;

    Ok(member.is_some())
}

/// Canvas UserList trims invitee identifiers; emails match case-insensitively.
fn normalize_invitee(value: &str) -> String {
    value.trim().to_string()
}

/// Check if the user may read a course's groups/categories (any enrollment).
async fn check_course_read_access(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }

    let row: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM enrollments
             WHERE user_id = $1 AND course_id = $2 AND workflow_state <> 'deleted'
             LIMIT 1",
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;

    Ok(row.is_some())
}

/// Authorization for managing a group category: teacher on its course, or admin.
async fn can_manage_group_category(
    pool: &PgPool,
    user_id: i64,
    category: &GroupCategoryRow,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    match category.course_id {
        Some(course_id) => check_teacher_or_admin_for_course(pool, user_id, course_id, auth).await,
        // Account-level categories: only admin can manage.
        None => Ok(is_admin(auth)),
    }
}

/// Authorization for viewing a group category and its groups.
async fn can_read_group_category(
    pool: &PgPool,
    user_id: i64,
    category: &GroupCategoryRow,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    match category.course_id {
        Some(course_id) => check_course_read_access(pool, user_id, course_id, auth).await,
        None => Ok(is_admin(auth)),
    }
}

async fn fetch_group_category(
    pool: &PgPool,
    category_id: i64,
) -> Result<GroupCategoryRow, ApiError> {
    let sql = format!(
        "SELECT {GROUP_CATEGORY_COLUMNS} FROM group_categories \
         WHERE id = $1 AND workflow_state != 'deleted'"
    );
    let category: Option<GroupCategoryRow> = sqlx::query_as(&sql)
        .bind(category_id)
        .fetch_optional(pool)
        .await?;
    category.ok_or(ApiError::NotFound)
}

/// Canvas validates category names are unique per context (ignoring deleted ones).
async fn category_name_taken(
    pool: &PgPool,
    course_id: i64,
    name: &str,
    exclude_id: Option<i64>,
) -> Result<bool, ApiError> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM group_categories
        WHERE course_id = $1 AND name = $2 AND workflow_state != 'deleted'
          AND ($3::BIGINT IS NULL OR id != $3)
        LIMIT 1
        "#,
    )
    .bind(course_id)
    .bind(name)
    .bind(exclude_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

/// Canvas category "is_member" is true when the user belongs to an active group
/// inside the category.
async fn category_is_member(
    pool: &PgPool,
    category_id: i64,
    user_id: i64,
) -> Result<bool, ApiError> {
    let is_member: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM group_memberships gm
            JOIN groups g ON g.id = gm.group_id
            WHERE g.group_category_id = $1
              AND g.workflow_state != 'deleted'
              AND gm.user_id = $2
              AND gm.workflow_state != 'deleted'
        )
        "#,
    )
    .bind(category_id)
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    Ok(is_member)
}

async fn ensure_account_exists(pool: &PgPool, account_id: i64) -> Result<(), ApiError> {
    let account: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_optional(pool)
        .await?;
    account.map(|_| ()).ok_or(ApiError::NotFound)
}

/// Account-scoped counterpart of `category_name_taken`.
async fn account_category_name_taken(
    pool: &PgPool,
    account_id: i64,
    name: &str,
    exclude_id: Option<i64>,
) -> Result<bool, ApiError> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM group_categories
        WHERE account_id = $1 AND name = $2 AND workflow_state != 'deleted'
          AND ($3::BIGINT IS NULL OR id != $3)
        LIMIT 1
        "#,
    )
    .bind(account_id)
    .bind(name)
    .bind(exclude_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

/// Create the `create_group_count` groups Canvas creates along with a category.
/// Canvas English singularizes the category name; this keeps the raw name.
async fn create_category_groups(
    pool: &PgPool,
    course_id: i64,
    category_id: i64,
    category_name: &str,
    count: i32,
) -> Result<(), ApiError> {
    for index in 1..=count {
        sqlx::query(
            r#"
            INSERT INTO groups (course_id, name, group_category_id, context_type, context_name,
                                role, max_membership, is_public, non_collaborative)
            VALUES ($1, $2, $3, 'Course',
                    (SELECT c.name FROM courses c WHERE c.id = $1),
                    (SELECT gc.role FROM group_categories gc WHERE gc.id = $3),
                    (SELECT gc.group_limit FROM group_categories gc WHERE gc.id = $3),
                    COALESCE((SELECT gc.role FROM group_categories gc WHERE gc.id = $3), '') = 'communities',
                    COALESCE((SELECT gc.non_collaborative FROM group_categories gc WHERE gc.id = $3), false))
            "#,
        )
        .bind(course_id)
        .bind(format!("{category_name} {index}"))
        .bind(category_id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

pub fn router() -> Router<AppState> {
    Router::new()
        // Course-scoped group routes
        // Canvas groups#context_index (GET) and groups#create (POST) share one
        // Canvas path (canvas config/routes.rb:2120,2123) — one axum
        // registration, disjoint methods.
        .route(
            "/courses/{courseId}/groups",
            post(create_group).get(list_groups),
        )
        // Direct group routes — Canvas groups#show/#update/#destroy
        // (canvas config/routes.rb:2120).
        .route(
            "/groups/{id}",
            get(get_group)
                .put(update_group)
                // Canvas' `resources :groups` (config/routes.rb:694) routes
                // PATCH to groups#update as well — but that is the *web* route
                // set. The API route set draws PUT only, and the recorded
                // corpus answers a PATCH to this path with Rails' routing 404.
                .delete(delete_group),
        )
        // Membership routes — Canvas group_memberships#index/#create
        // (canvas config/routes.rb:2137).
        .route(
            "/groups/{groupId}/memberships",
            post(create_membership).get(list_memberships),
        )
        // Canvas group_memberships#show/#update/#destroy
        // (canvas config/routes.rb:2137).
        .route(
            "/groups/{groupId}/memberships/{membershipId}",
            get(get_membership)
                .put(update_membership)
                .delete(delete_membership),
        )
        // Canvas groups#users / group_memberships#create/destroy_bulk
        // (canvas config/routes.rb:2124,2138,2140).
        .route(
            "/groups/{groupId}/users",
            get(list_group_users)
                .post(add_group_user)
                .delete(bulk_remove_group_users),
        )
        // Canvas group_memberships#show/#update/#destroy addressed by user id
        // (canvas config/routes.rb:2138).
        .route(
            "/groups/{groupId}/users/{userId}",
            get(get_membership_by_user)
                .delete(remove_group_user)
                .put(update_membership_by_user),
        )
        // Canvas groups#invite and group file metadata
        .route("/groups/{groupId}/invite", post(invite_group_users))
        // Canvas groups#api_index (GET, canvas config/routes.rb:2143) and
        // groups#create_file (POST, canvas config/routes.rb:2127) share one
        // Canvas path — one axum registration, disjoint methods.
        .route(
            "/groups/{groupId}/files",
            get(list_group_files).post(create_group_file),
        )
        // Canvas groups#index (current user's active groups)
        .route("/users/self/groups", get(list_self_groups))
        // Group category routes
        // Canvas group_categories#create (POST) and #context_index (GET) share
        // one Canvas path (canvas config/routes.rb:2591,2593) — one axum
        // registration, disjoint methods.
        .route(
            "/courses/{courseId}/group_categories",
            post(create_group_category).get(list_group_categories),
        )
        // Canvas group_categories#show/#update/#destroy
        // (canvas config/routes.rb:2589).
        .route(
            "/group_categories/{id}",
            get(get_group_category)
                .put(update_group_category)
                // Canvas' `resources :group_categories`
                // (config/routes.rb:108) routes PATCH to
                // group_categories#update — but that is the *web* route set.
                // The API route set draws PUT only, and the recorded corpus
                // answers a PATCH to this path with Rails' routing 404.
                .delete(delete_group_category),
        )
        // GET (group_categories#groups, canvas config/routes.rb:2595) and
        // POST (groups#create, canvas config/routes.rb:2129) share one Canvas
        // path. They must share one axum registration too: identical path
        // string so the disjoint methods merge — a different param name here
        // (e.g. {groupCategoryId}) panics the router at startup.
        .route(
            "/group_categories/{id}/groups",
            get(list_category_groups).post(create_group_in_category),
        )
        // Canvas group categories in an account context (accounts/group_categories)
        // Canvas group_categories#context_index (GET, canvas
        // config/routes.rb:2590) and #create (POST, canvas
        // config/routes.rb:2592) share one Canvas path — one axum
        // registration, disjoint methods.
        .route(
            "/accounts/{accountId}/group_categories",
            get(list_account_group_categories).post(create_account_group_category),
        )
        // Canvas group_categories#assign_unassigned_members
        .route(
            "/group_categories/{id}/assign_unassigned_members",
            post(assign_unassigned_members),
        )
        // Canvas groups#create without a course route (category context)
        .route("/groups", post(create_group_standalone))
        // Missing routes from brief
        // G1: account-scoped group index (context_index for accounts)
        .route("/accounts/{accountId}/groups", get(list_account_groups))
        // G2: permissions for a group
        .route("/groups/{groupId}/permissions", get(get_group_permissions))
        // G3: file upload stub (create_file) — registered with the
        // GET /groups/{groupId}/files route above.
        // G4: preview html
        .route("/groups/{groupId}/preview_html", post(preview_html))
        // G6/G7: activity stream
        .route("/groups/{groupId}/activity_stream", get(activity_stream))
        .route(
            "/groups/{groupId}/activity_stream/summary",
            get(activity_stream_summary),
        )
        // G8: bulk user tags
        .route(
            "/courses/{courseId}/bulk_user_tags",
            get(list_bulk_user_tags),
        )
        // C1: import users to category
        .route(
            "/group_categories/{groupCategoryId}/import",
            post(import_category_users),
        )
        // C2: list users in category
        .route(
            "/group_categories/{groupCategoryId}/users",
            get(list_category_users),
        )
        // C3: export category users as CSV
        .route(
            "/group_categories/{groupCategoryId}/export",
            get(export_category_users),
        )
        // C4/C5/C6: course-scoped differentiation-tag routes
        // C4: bulk manage differentiation tags (create/update/delete groups)
        .route(
            "/courses/{courseId}/group_categories/bulk_manage_differentiation_tag",
            post(bulk_manage_differentiation_tag),
        )
        // C5: import tags (CSV upload → progress)
        .route(
            "/courses/{courseId}/group_categories/import_tags",
            post(import_tags),
        )
        // C6: export tags (CSV download)
        .route(
            "/courses/{courseId}/group_categories/export_tags",
            get(export_tags),
        )
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// POST /courses/{courseId}/groups — create a group (teacher/admin only)
async fn create_group(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<CreateGroup>,
) -> Result<(StatusCode, Json<GroupResponse>), ApiError> {
    if !is_teacher(&auth) {
        return Err(ApiError::Forbidden);
    }

    // Verify course exists
    let course_exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM courses WHERE id = $1")
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;

    if course_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    // Check teacher or admin permission on the course
    if !check_teacher_or_admin_for_course(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    if payload.name.trim().is_empty() {
        return Err(ApiError::Validation("name is required".into()));
    }

    let join_level = if [
        "invitation_only",
        "parent_context_auto_join",
        "parent_context_request",
    ]
    .contains(&payload.join_level.as_str())
    {
        payload.join_level.clone()
    } else {
        "invitation_only".to_string()
    };

    // Canvas derives the group's context, role and membership limits from
    // its context and its group category (`app/models/group.rb:600-605`,
    // `app/models/group_category.rb:641-645`): the context type and name
    // from the course, the role and the member limit from the category, a
    // group is public only in a "communities" category, and it inherits the
    // category's `non_collaborative` flag.
    let sql = format!(
        r#"
        INSERT INTO groups (course_id, name, description, join_level, group_category_id,
                            context_type, context_name, role, max_membership, is_public,
                            non_collaborative)
        VALUES ($1, $2, $3, $4, $5,
                'Course',
                (SELECT c.name FROM courses c WHERE c.id = $1),
                (SELECT gc.role FROM group_categories gc WHERE gc.id = $5),
                (SELECT gc.group_limit FROM group_categories gc WHERE gc.id = $5),
                COALESCE((SELECT gc.role FROM group_categories gc WHERE gc.id = $5), '') = 'communities',
                COALESCE((SELECT gc.non_collaborative FROM group_categories gc WHERE gc.id = $5), false))
        RETURNING {GROUP_COLUMNS}
        "#
    );
    let group: Group = sqlx::query_as(&sql)
        .bind(course_id)
        .bind(&payload.name)
        .bind(&payload.description)
        .bind(&join_level)
        .bind(payload.group_category_id)
        .fetch_one(&state.db)
        .await?;

    let sis = group_sis_visibility(&state.db, auth.id, std::slice::from_ref(&group)).await?;
    Ok((
        StatusCode::CREATED,
        Json(group_response_for(&state.db, group, &sis).await?),
    ))
}

/// GET /courses/{courseId}/groups — list groups for a course (enrolled users)
/// Excludes deleted groups.
async fn list_groups(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<GroupResponse>>, ApiError> {
    // Verify course exists
    let course_exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM courses WHERE id = $1")
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;

    if course_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    // Non-admin must be enrolled in the course
    if !is_admin(&auth) {
        let enrolled: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM enrollments
             WHERE user_id = $1 AND course_id = $2 AND workflow_state <> 'deleted'
             LIMIT 1",
        )
        .bind(auth.id)
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;

        if enrolled.is_none() {
            return Err(ApiError::Forbidden);
        }
    }

    let sql = format!(
        r#"
        SELECT {GROUP_COLUMNS}
        FROM groups
        WHERE course_id = $1 AND workflow_state != 'deleted'
        ORDER BY created_at DESC
        "#
    );
    let groups: Vec<Group> = sqlx::query_as(&sql)
        .bind(course_id)
        .fetch_all(&state.db)
        .await?;

    let sis = group_sis_visibility(&state.db, auth.id, &groups).await?;
    Ok(Json(group_responses(&state.db, groups, &sis).await?))
}

/// GET /groups/{id} — get a single group by ID.
async fn get_group(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<GroupResponse>, ApiError> {
    let sql = format!(
        r#"
        SELECT {GROUP_COLUMNS}
        FROM groups WHERE id = $1
        "#
    );
    let group: Option<Group> = sqlx::query_as(&sql)
        .bind(group_id)
        .fetch_optional(&state.db)
        .await?;

    let group = group.ok_or(ApiError::NotFound)?;

    // Check access: if the group belongs to a course, user must be enrolled or admin
    if let Some(course_id) = group.course_id {
        if !is_admin(&auth) {
            let enrolled: Option<(i32,)> = sqlx::query_as(
                "SELECT 1 FROM enrollments
                 WHERE user_id = $1 AND course_id = $2 AND workflow_state <> 'deleted'
                 LIMIT 1",
            )
            .bind(auth.id)
            .bind(course_id)
            .fetch_optional(&state.db)
            .await?;

            if enrolled.is_none() {
                return Err(ApiError::Forbidden);
            }
        }
    } else {
        // Account-level group — only admin can view
        if !is_admin(&auth) {
            return Err(ApiError::Forbidden);
        }
    }

    let sis = group_sis_visibility(&state.db, auth.id, std::slice::from_ref(&group)).await?;
    Ok(Json(group_response_for(&state.db, group, &sis).await?))
}

/// PUT/PATCH /groups/{id} — update a group (teacher/admin only)
async fn update_group(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<UpdateGroup>,
) -> Result<Json<GroupResponse>, ApiError> {
    // Fetch existing group
    let sql = format!(
        r#"
        SELECT {GROUP_COLUMNS}
        FROM groups WHERE id = $1
        "#
    );
    let existing: Option<Group> = sqlx::query_as(&sql)
        .bind(group_id)
        .fetch_optional(&state.db)
        .await?;

    let existing = existing.ok_or(ApiError::NotFound)?;

    if !is_teacher_in_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas validates only the attributes the request carries
    // (`app/controllers/groups_controller.rb:795-820` takes the attributes
    // from `params[:group]`); a group whose stored `join_level` is outside the
    // list Canvas offers is not a validation error when the request leaves it
    // alone.
    if let Some(requested) = payload.join_level.as_deref() {
        if ![
            "invitation_only",
            "parent_context_auto_join",
            "parent_context_request",
        ]
        .contains(&requested)
        {
            return Err(ApiError::Validation(
                "join_level must be 'invitation_only', 'parent_context_auto_join', or 'parent_context_request'".into(),
            ));
        }
    }

    let name = payload.name.unwrap_or(existing.name);
    let description = payload.description.or(existing.description);
    let join_level = payload.join_level.unwrap_or(existing.join_level);

    let sql = format!(
        r#"
        UPDATE groups
        SET name = $2, description = $3, join_level = $4, updated_at = now()
        WHERE id = $1
        RETURNING {GROUP_COLUMNS}
        "#
    );
    let updated: Group = sqlx::query_as(&sql)
        .bind(group_id)
        .bind(&name)
        .bind(&description)
        .bind(&join_level)
        .fetch_one(&state.db)
        .await?;

    let sis = group_sis_visibility(&state.db, auth.id, std::slice::from_ref(&updated)).await?;
    Ok(Json(group_response_for(&state.db, updated, &sis).await?))
}

/// DELETE /groups/{id} — soft-delete a group (teacher/admin only)
async fn delete_group(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    // Verify group exists
    let existing: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM groups WHERE id = $1")
        .bind(group_id)
        .fetch_optional(&state.db)
        .await?;

    if existing.is_none() {
        return Err(ApiError::NotFound);
    }

    // Canvas `groups#destroy` asks the group's `:delete` right
    // (`app/controllers/groups_controller.rb`), and the Group policy grants
    // it through the context's `manage_groups_delete`
    // (`app/models/group.rb:750`). The permission layer reads the role
    // overrides, so an account that has turned the granular delete right
    // off answers the same 403 Canvas answers — the recorded corpus's
    // account has exactly that locked override.
    star_permissions::check::require(
        &state.db,
        auth.id,
        &star_permissions::PermissionContext::Group { group_id },
        "manage_groups_delete",
    )
    .await?;

    let result = sqlx::query(
        "UPDATE groups SET workflow_state = 'deleted', updated_at = now() WHERE id = $1",
    )
    .bind(group_id)
    .execute(&state.db)
    .await?;

    if result.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }

    Ok(StatusCode::NO_CONTENT)
}

/// POST /groups/{groupId}/memberships — add a user to a group (teacher/admin only)
async fn create_membership(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<CreateMembership>,
) -> Result<(StatusCode, Json<MembershipWithUser>), ApiError> {
    // Verify group exists and is not deleted
    let group: Option<(String,)> = sqlx::query_as(
        "SELECT join_level FROM groups WHERE id = $1 AND workflow_state != 'deleted'",
    )
    .bind(group_id)
    .fetch_optional(&state.db)
    .await?;

    let Some((join_level,)) = group else {
        return Err(ApiError::NotFound);
    };

    if !is_teacher_in_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Verify user exists
    let user_exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM users WHERE id = $1")
        .bind(payload.user_id)
        .fetch_optional(&state.db)
        .await?;

    if user_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    // Try insert; UNIQUE constraint triggers 23505 -> 409 Conflict
    let result = sqlx::query(
        r#"
        INSERT INTO group_memberships (group_id, user_id, workflow_state)
        VALUES ($1, $2, $3)
        "#,
    )
    .bind(group_id)
    .bind(payload.user_id)
    .bind(membership_initial_workflow_state(&join_level))
    .execute(&state.db)
    .await;

    match result {
        Ok(_) => {}
        Err(sqlx::Error::Database(db_err)) if db_err.code().as_deref() == Some("23505") => {
            return Err(ApiError::Conflict(format!(
                "user {} is already a member of group {}",
                payload.user_id, group_id
            )));
        }
        Err(e) => return Err(ApiError::Db(e.to_string())),
    }

    sync_members_count(&state.db, group_id).await?;

    // Fetch the created membership with user info
    let membership: MembershipWithUser = sqlx::query_as(
        r#"
        SELECT gm.id, gm.group_id, gm.user_id, u.name as user_name, u.email as user_email,
               gm.workflow_state, gm.created_at, gm.updated_at,
               COALESCE(gm.moderator, false) AS moderator
        FROM group_memberships gm
        JOIN users u ON u.id = gm.user_id
        WHERE gm.group_id = $1 AND gm.user_id = $2
        "#,
    )
    .bind(group_id)
    .bind(payload.user_id)
    .fetch_one(&state.db)
    .await?;

    Ok((StatusCode::CREATED, Json(membership)))
}

/// GET /groups/{groupId}/memberships — list memberships (teacher/admin only)
/// Excludes deleted memberships.
async fn list_memberships(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<MembershipWithUser>>, ApiError> {
    // Verify group exists
    let group_exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM groups WHERE id = $1")
        .bind(group_id)
        .fetch_optional(&state.db)
        .await?;

    if group_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    if !is_teacher_in_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let memberships: Vec<MembershipWithUser> = sqlx::query_as(
        r#"
        SELECT gm.id, gm.group_id, gm.user_id, u.name as user_name, u.email as user_email,
               gm.workflow_state, gm.created_at, gm.updated_at,
               COALESCE(gm.moderator, false) AS moderator
        FROM group_memberships gm
        JOIN users u ON u.id = gm.user_id
        WHERE gm.group_id = $1 AND gm.workflow_state != 'deleted'
        ORDER BY gm.created_at DESC
        "#,
    )
    .bind(group_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(memberships))
}

/// DELETE /groups/{groupId}/memberships/{membershipId} — soft-delete a membership (teacher/admin only)
async fn delete_membership(
    State(state): State<AppState>,
    Path((group_id, membership_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    // Verify group exists
    let group_exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM groups WHERE id = $1")
        .bind(group_id)
        .fetch_optional(&state.db)
        .await?;

    if group_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    if !is_teacher_in_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Verify membership exists and belongs to this group
    let membership_exists: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM group_memberships WHERE id = $1 AND group_id = $2")
            .bind(membership_id)
            .bind(group_id)
            .fetch_optional(&state.db)
            .await?;

    if membership_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    let result = sqlx::query(
        "UPDATE group_memberships SET workflow_state = 'deleted', updated_at = now() WHERE id = $1",
    )
    .bind(membership_id)
    .execute(&state.db)
    .await?;

    if result.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }

    sync_members_count(&state.db, group_id).await?;

    Ok(StatusCode::NO_CONTENT)
}

/// GET /groups/{groupId}/memberships/{membershipId} — get a single membership
/// (Canvas group_memberships#show).
async fn get_membership(
    State(state): State<AppState>,
    Path((group_id, membership_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<MembershipWithUser>, ApiError> {
    // Verify group exists
    if fetch_active_group_join_level(&state.db, group_id)
        .await?
        .is_none()
    {
        return Err(ApiError::NotFound);
    }

    // Auth: :read on membership — requires teacher/admin OR membership itself
    let membership: Option<MembershipWithUser> = sqlx::query_as(
        r#"
        SELECT gm.id, gm.group_id, gm.user_id, u.name as user_name, u.email as user_email,
               gm.workflow_state, gm.created_at, gm.updated_at,
               COALESCE(gm.moderator, false) AS moderator
        FROM group_memberships gm
        JOIN users u ON u.id = gm.user_id
        WHERE gm.id = $1 AND gm.group_id = $2 AND gm.workflow_state != 'deleted'
        "#,
    )
    .bind(membership_id)
    .bind(group_id)
    .fetch_optional(&state.db)
    .await?;

    let membership = membership.ok_or(ApiError::NotFound)?;

    // Members can read their own membership; teachers/admins can read all
    if membership.user_id != auth.id
        && !is_teacher_in_group(&state.db, auth.id, group_id, &auth).await?
    {
        return Err(ApiError::Forbidden);
    }

    Ok(Json(membership))
}

/// PUT /groups/{groupId}/memberships/{membershipId} — update a membership
/// (accept a request, set moderator). (Canvas group_memberships#update)
async fn update_membership(
    State(state): State<AppState>,
    Path((group_id, membership_id)): Path<(i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<UpdateMembership>,
) -> Result<Json<MembershipWithUser>, ApiError> {
    apply_membership_update(&state, group_id, membership_id, payload, &auth).await
}

/// PATCH/PUT /groups/{groupId}/users/{userId} — the same membership update,
/// addressed by the member's user id.
///
/// Canvas routes `resources :users, path: "groups/:group_id/users"` to
/// `group_memberships#update`, and `find_membership` resolves the membership
/// through `params[:user_id]`, so the path segment is a user id.
async fn update_membership_by_user(
    State(state): State<AppState>,
    Path((group_id, user_id)): Path<(i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<UpdateMembership>,
) -> Result<Json<MembershipWithUser>, ApiError> {
    let membership: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM group_memberships \
         WHERE group_id = $1 AND user_id = $2 AND workflow_state != 'deleted'",
    )
    .bind(group_id)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((membership_id,)) = membership else {
        return Err(ApiError::NotFound);
    };
    apply_membership_update(&state, group_id, membership_id, payload, &auth).await
}

/// The shared body of Canvas `group_memberships#update`.
async fn apply_membership_update(
    state: &AppState,
    group_id: i64,
    membership_id: i64,
    payload: UpdateMembership,
    auth: &AuthUser,
) -> Result<Json<MembershipWithUser>, ApiError> {
    if fetch_active_group_join_level(&state.db, group_id)
        .await?
        .is_none()
    {
        return Err(ApiError::NotFound);
    }

    // Fetch existing membership
    let existing: Option<(i64, String)> = sqlx::query_as(
        "SELECT user_id, workflow_state FROM group_memberships \
         WHERE id = $1 AND group_id = $2 AND workflow_state != 'deleted'",
    )
    .bind(membership_id)
    .bind(group_id)
    .fetch_optional(&state.db)
    .await?;

    let (user_id, _old_state) = existing.ok_or(ApiError::NotFound)?;

    // Auth: :update on membership — teacher/admin or the member themselves
    if user_id != auth.id && !is_teacher_in_group(&state.db, auth.id, group_id, auth).await? {
        return Err(ApiError::Forbidden);
    }

    // workflow_state may only be set to "accepted" (accept a request)
    let new_state = if let Some(ws) = &payload.workflow_state {
        if ws != "accepted" {
            return Err(ApiError::BadRequest(
                "workflow_state can only be set to 'accepted'".into(),
            ));
        }
        ws.clone()
    } else {
        // No state change; keep existing
        sqlx::query_scalar("SELECT workflow_state FROM group_memberships WHERE id = $1")
            .bind(membership_id)
            .fetch_one(&state.db)
            .await?
    };

    let updated: MembershipWithUser = sqlx::query_as(
        r#"
        UPDATE group_memberships
        SET workflow_state = $2,
            moderator = COALESCE($3, moderator),
            updated_at = now()
        WHERE id = $1
        RETURNING id, group_id, user_id,
                  (SELECT name FROM users WHERE id = (SELECT user_id FROM group_memberships WHERE id = $1)) AS user_name,
                  (SELECT email FROM users WHERE id = (SELECT user_id FROM group_memberships WHERE id = $1)) AS user_email,
                  workflow_state, created_at, updated_at,
                  COALESCE(moderator, false) AS moderator
        "#,
    )
    .bind(membership_id)
    .bind(&new_state)
    .bind(payload.moderator)
    .fetch_one(&state.db)
    .await?;

    sync_members_count(&state.db, group_id).await?;

    Ok(Json(updated))
}

/// GET /groups/{groupId}/users/{userId} — get a membership by user id
/// (Canvas group_memberships#show, `userId` variant).
async fn get_membership_by_user(
    State(state): State<AppState>,
    Path((group_id, user_ref)): Path<(i64, String)>,
    auth: AuthUser,
) -> Result<Json<MembershipWithUser>, ApiError> {
    if fetch_active_group_join_level(&state.db, group_id)
        .await?
        .is_none()
    {
        return Err(ApiError::NotFound);
    }

    let user_id = if user_ref == "self" {
        auth.id
    } else {
        user_ref
            .parse::<i64>()
            .map_err(|_| ApiError::BadRequest("user id must be an integer or 'self'".into()))?
    };

    let membership: Option<MembershipWithUser> = sqlx::query_as(
        r#"
        SELECT gm.id, gm.group_id, gm.user_id, u.name as user_name, u.email as user_email,
               gm.workflow_state, gm.created_at, gm.updated_at,
               COALESCE(gm.moderator, false) AS moderator
        FROM group_memberships gm
        JOIN users u ON u.id = gm.user_id
        WHERE gm.group_id = $1 AND gm.user_id = $2 AND gm.workflow_state != 'deleted'
        "#,
    )
    .bind(group_id)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?;

    let membership = membership.ok_or(ApiError::NotFound)?;

    // Same auth rules as get_membership
    if membership.user_id != auth.id
        && !is_teacher_in_group(&state.db, auth.id, group_id, &auth).await?
    {
        return Err(ApiError::Forbidden);
    }

    Ok(Json(membership))
}

// ---------------------------------------------------------------------------
// Canvas group users / invitations / files handlers
// ---------------------------------------------------------------------------

/// GET /groups/{groupId}/users — list the users in a group (Canvas groups#users).
/// Includes invited/requested memberships; excludes soft-deleted ones.
async fn list_group_users(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    Query(query): Query<ListGroupUsersQuery>,
    auth: AuthUser,
) -> Result<Json<Vec<GroupUser>>, ApiError> {
    if fetch_active_group_join_level(&state.db, group_id)
        .await?
        .is_none()
    {
        return Err(ApiError::NotFound);
    }

    if !can_read_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let search_term = query.search_term.and_then(|term| {
        let term = term.trim().to_string();
        if term.is_empty() {
            None
        } else {
            Some(term)
        }
    });
    if let Some(term) = search_term.as_deref() {
        if term.chars().count() < 2 {
            return Err(ApiError::BadRequest(
                "search_term must be at least 2 characters".into(),
            ));
        }
    }

    let users: Vec<GroupUser> = sqlx::query_as(
        r#"
        SELECT u.id, u.name, u.created_at,
               COALESCE(u.sortable_name, u.name) AS sortable_name,
               COALESCE(u.short_name, u.name) AS short_name,
               NULL::BIGINT AS sis_user_id,
               NULL::BIGINT AS integration_id,
               u.email AS login_id
        FROM group_memberships gm
        JOIN users u ON u.id = gm.user_id
        WHERE gm.group_id = $1
          AND gm.workflow_state != 'deleted'
          AND (
              $2::TEXT IS NULL
              OR u.name ILIKE '%' || $2 || '%'
              OR u.email ILIKE '%' || $2 || '%'
          )
        ORDER BY u.sortable_name ASC
        "#,
    )
    .bind(group_id)
    .bind(search_term)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(users))
}

/// POST /groups/{groupId}/users — add a user to a group
/// (Canvas group_memberships#create). Existing memberships are returned as-is.
async fn add_group_user(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<CreateMembership>,
) -> Result<Json<GroupMembershipJson>, ApiError> {
    let Some(join_level) = fetch_active_group_join_level(&state.db, group_id).await? else {
        return Err(ApiError::NotFound);
    };

    if !is_teacher_in_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let user_exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM users WHERE id = $1")
        .bind(payload.user_id)
        .fetch_optional(&state.db)
        .await?;
    if user_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    // `xmax = 0` distinguishes a fresh insert from a conflict update, which
    // drives Canvas' `just_created` flag. Deleted memberships are revived.
    let membership: GroupMembershipJson = sqlx::query_as(
        r#"
        INSERT INTO group_memberships (group_id, user_id, workflow_state)
        VALUES ($1, $2, $3)
        ON CONFLICT (group_id, user_id) DO UPDATE
          SET workflow_state = CASE
                WHEN group_memberships.workflow_state = 'deleted'
                  THEN EXCLUDED.workflow_state
                ELSE group_memberships.workflow_state
              END,
              updated_at = now()
        RETURNING id, group_id, user_id, workflow_state, moderator,
                  (xmax = 0) AS just_created
        "#,
    )
    .bind(group_id)
    .bind(payload.user_id)
    .bind(membership_initial_workflow_state(&join_level))
    .fetch_one(&state.db)
    .await?;

    sync_members_count(&state.db, group_id).await?;

    Ok(Json(membership))
}

/// DELETE /groups/{groupId}/users/{userId} — leave/remove a membership
/// (Canvas group_memberships#destroy). `userId` may be "self".
async fn remove_group_user(
    State(state): State<AppState>,
    Path((group_id, user_ref)): Path<(i64, String)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    if fetch_active_group_join_level(&state.db, group_id)
        .await?
        .is_none()
    {
        return Err(ApiError::NotFound);
    }

    let user_id = if user_ref == "self" {
        auth.id
    } else {
        user_ref
            .parse::<i64>()
            .map_err(|_| ApiError::BadRequest("user id must be an integer or 'self'".into()))?
    };

    let membership: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM group_memberships \
         WHERE group_id = $1 AND user_id = $2 AND workflow_state != 'deleted'",
    )
    .bind(group_id)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?;

    let Some((membership_id,)) = membership else {
        return Err(ApiError::NotFound);
    };

    // Members may leave on their own; managing others needs group manage.
    if user_id != auth.id && !is_teacher_in_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    sqlx::query(
        "UPDATE group_memberships SET workflow_state = 'deleted', updated_at = now() WHERE id = $1",
    )
    .bind(membership_id)
    .execute(&state.db)
    .await?;

    sync_members_count(&state.db, group_id).await?;

    Ok(Json(serde_json::json!({ "ok": true })))
}

/// DELETE /groups/{groupId}/users — bulk remove memberships
/// (Canvas group_memberships#destroy_bulk, `user_ids[]`).
async fn bulk_remove_group_users(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    Query(query): Query<BulkRemoveGroupUsersQuery>,
    auth: AuthUser,
    body: Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    if fetch_active_group_join_level(&state.db, group_id)
        .await?
        .is_none()
    {
        return Err(ApiError::NotFound);
    }

    if !is_teacher_in_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let payload: BulkRemoveGroupUsers = if body.is_empty() {
        BulkRemoveGroupUsers::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::BadRequest("invalid JSON body".into()))?
    };

    let mut user_ids = payload.user_ids;
    if user_ids.is_empty() {
        if let Some(list) = query.user_ids {
            user_ids = list
                .split(',')
                .filter_map(|value| value.trim().parse::<i64>().ok())
                .collect();
        }
    }
    if user_ids.is_empty() {
        return Err(ApiError::BadRequest("user_ids is required".into()));
    }

    let deleted_user_ids: Vec<i64> = sqlx::query_scalar(
        r#"
        UPDATE group_memberships
        SET workflow_state = 'deleted', updated_at = now()
        WHERE group_id = $1 AND user_id = ANY($2) AND workflow_state != 'deleted'
        RETURNING user_id
        "#,
    )
    .bind(group_id)
    .bind(&user_ids)
    .fetch_all(&state.db)
    .await?;

    sync_members_count(&state.db, group_id).await?;

    // Canvas reports memberships the caller could not remove; here that is
    // any requested user id that had no active membership in the group.
    let unauthorized_user_ids: Vec<i64> = user_ids
        .into_iter()
        .filter(|user_id| !deleted_user_ids.contains(user_id))
        .collect();

    Ok(Json(serde_json::json!({
        "message": "Bulk delete completed",
        "deleted_user_ids": deleted_user_ids,
        "unauthorized_user_ids": unauthorized_user_ids,
    })))
}

/// POST /groups/{groupId}/invite — invite users by email or user id
/// (Canvas groups#invite, `invitees[]`). Matches existing users; unknown
/// emails are recorded in group_invitations.
async fn invite_group_users(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<InviteGroupUsers>,
) -> Result<Json<Vec<GroupMembershipJson>>, ApiError> {
    if fetch_active_group_join_level(&state.db, group_id)
        .await?
        .is_none()
    {
        return Err(ApiError::NotFound);
    }

    if !is_teacher_in_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let invitees: Vec<String> = payload
        .invitees
        .into_iter()
        .map(|invitee| normalize_invitee(&invitee))
        .filter(|invitee| !invitee.is_empty())
        .collect();
    // Canvas builds the membership list from the invitees and renders it
    // (`app/controllers/groups_controller.rb:884-895`); with no invitees the
    // list is empty and the answer is `200 []`, not a 400.
    if invitees.is_empty() {
        return Ok(Json(Vec::new()));
    }

    let mut memberships = Vec::new();
    for invitee in invitees {
        // Canvas UserList resolves user ids and email addresses.
        let user: Option<(i64, String)> = if let Ok(user_id) = invitee.parse::<i64>() {
            sqlx::query_as("SELECT id, email FROM users WHERE id = $1")
                .bind(user_id)
                .fetch_optional(&state.db)
                .await?
        } else {
            sqlx::query_as("SELECT id, email FROM users WHERE lower(email) = lower($1)")
                .bind(&invitee)
                .fetch_optional(&state.db)
                .await?
        };

        let email = match &user {
            Some((_, email)) => email.clone(),
            None => invitee.to_lowercase(),
        };
        sqlx::query(
            r#"
            INSERT INTO group_invitations (group_id, email, user_id, invited_by_id)
            VALUES ($1, $2, $3, $4)
            "#,
        )
        .bind(group_id)
        .bind(&email)
        .bind(user.as_ref().map(|(user_id, _)| *user_id))
        .bind(auth.id)
        .execute(&state.db)
        .await?;

        let Some((user_id, _)) = user else {
            continue;
        };

        // Canvas invite_user: invite pending memberships; active ones stay put.
        let membership: GroupMembershipJson = sqlx::query_as(
            r#"
            INSERT INTO group_memberships (group_id, user_id, workflow_state)
            VALUES ($1, $2, 'invited')
            ON CONFLICT (group_id, user_id) DO UPDATE
              SET workflow_state = CASE
                    WHEN group_memberships.workflow_state = 'deleted' THEN 'invited'
                    ELSE group_memberships.workflow_state
                  END,
                  updated_at = now()
            RETURNING id, group_id, user_id, workflow_state, moderator,
                      NULL::BOOLEAN AS just_created
            "#,
        )
        .bind(group_id)
        .bind(user_id)
        .fetch_one(&state.db)
        .await?;
        memberships.push(membership);
    }

    sync_members_count(&state.db, group_id).await?;

    Ok(Json(memberships))
}

/// GET /groups/{groupId}/files — group file metadata (Canvas files#api_index).
async fn list_group_files(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<GroupFile>>, ApiError> {
    if fetch_active_group_join_level(&state.db, group_id)
        .await?
        .is_none()
    {
        return Err(ApiError::NotFound);
    }

    if !can_read_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let files: Vec<GroupFile> = sqlx::query_as(
        r#"
        SELECT id, group_id, folder, filename,
               COALESCE(display_name, filename) AS display_name,
               content_type, size, created_at, updated_at
        FROM group_files
        WHERE group_id = $1
        ORDER BY display_name
        "#,
    )
    .bind(group_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(files))
}

/// GET /users/self/groups — the caller's active groups (Canvas groups#index).
async fn list_self_groups(
    State(state): State<AppState>,
    Query(query): Query<SelfGroupsQuery>,
    auth: AuthUser,
) -> Result<Json<Vec<GroupResponse>>, ApiError> {
    let context_type = match query.context_type.as_deref() {
        None | Some("") => None,
        Some("Course") => Some("Course"),
        Some("Account") => Some("Account"),
        Some(_) => {
            return Err(ApiError::BadRequest(
                "context_type must be 'Course' or 'Account'".into(),
            ))
        }
    };

    let sql = format!(
        r#"
        SELECT {}
        FROM groups g
        JOIN group_memberships gm ON gm.group_id = g.id
        WHERE gm.user_id = $1
          AND gm.workflow_state != 'deleted'
          AND g.workflow_state != 'deleted'
          AND (
              $2::TEXT IS NULL
              OR ($2 = 'Course' AND g.course_id IS NOT NULL)
              OR ($2 = 'Account' AND g.course_id IS NULL)
          )
        ORDER BY g.name
        "#,
        group_columns("g"),
    );
    let groups: Vec<Group> = sqlx::query_as(&sql)
        .bind(auth.id)
        .bind(context_type)
        .fetch_all(&state.db)
        .await?;

    let sis = group_sis_visibility(&state.db, auth.id, &groups).await?;
    Ok(Json(group_responses(&state.db, groups, &sis).await?))
}

// ---------------------------------------------------------------------------
// Group category handlers
// ---------------------------------------------------------------------------

/// POST /courses/{courseId}/group_categories — create a category (teacher/admin only)
async fn create_group_category(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<CreateGroupCategory>,
) -> Result<Json<GroupCategory>, ApiError> {
    let course_exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM courses WHERE id = $1")
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;
    if course_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    if !check_teacher_or_admin_for_course(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let name = payload.name.trim().to_string();
    let self_signup = normalize_optional(payload.self_signup);
    let auto_leader = normalize_optional(payload.auto_leader);
    validate_group_category_fields(
        &name,
        self_signup.as_deref(),
        auto_leader.as_deref(),
        payload.group_limit,
    )?;

    if category_name_taken(&state.db, course_id, &name, None).await? {
        return Err(ApiError::BadRequest(format!("{name} is already in use.")));
    }

    // Canvas only honors self_signup_end_at when self signup is enabled.
    let self_signup_end_at = if self_signup.as_deref() == Some("enabled") {
        payload.self_signup_end_at
    } else {
        None
    };

    let sql = format!(
        r#"
        INSERT INTO group_categories
            (course_id, name, self_signup, self_signup_end_at, group_limit,
             auto_leader, non_collaborative)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING {GROUP_CATEGORY_COLUMNS}
        "#
    );
    let category: GroupCategoryRow = sqlx::query_as(&sql)
        .bind(course_id)
        .bind(&name)
        .bind(&self_signup)
        .bind(self_signup_end_at)
        .bind(payload.group_limit)
        .bind(&auto_leader)
        .bind(payload.non_collaborative)
        .fetch_one(&state.db)
        .await?;

    // Canvas creates create_group_count groups inline when self signup is off.
    if self_signup.is_none() {
        if let Some(count) = payload.create_group_count {
            if count > 0 {
                create_category_groups(&state.db, course_id, category.id, &name, count).await?;
            }
        }
    }

    let sis = category_sis(&state.db, auth.id, &category).await?;
    Ok(Json(group_category_json(category, false, sis)))
}

/// GET /courses/{courseId}/group_categories — list categories (teacher/admin only)
/// Excludes deleted categories.
async fn list_group_categories(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<GroupCategory>>, ApiError> {
    let course_exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM courses WHERE id = $1")
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;
    if course_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    if !check_teacher_or_admin_for_course(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let sql = format!(
        "SELECT {GROUP_CATEGORY_COLUMNS} FROM group_categories \
         WHERE course_id = $1 AND workflow_state != 'deleted' ORDER BY id"
    );
    let categories: Vec<GroupCategoryRow> = sqlx::query_as(&sql)
        .bind(course_id)
        .fetch_all(&state.db)
        .await?;

    let member_category_ids: Vec<i64> = sqlx::query_scalar(
        r#"
        SELECT DISTINCT g.group_category_id
        FROM group_memberships gm
        JOIN groups g ON g.id = gm.group_id
        WHERE gm.user_id = $1
          AND gm.workflow_state != 'deleted'
          AND g.workflow_state != 'deleted'
          AND g.course_id = $2
          AND g.group_category_id IS NOT NULL
        "#,
    )
    .bind(auth.id)
    .bind(course_id)
    .fetch_all(&state.db)
    .await?;
    let member_ids: HashSet<i64> = member_category_ids.into_iter().collect();

    let sis = group_category_sis_visibility(&state.db, auth.id, &categories).await?;
    let mut response = Vec::with_capacity(categories.len());
    for category in categories {
        let is_member = member_ids.contains(&category.id);
        let visibility = sis.get(&category.id).copied().unwrap_or(GroupSis {
            read_sis: false,
            manage_sis: false,
        });
        response.push(group_category_json(category, is_member, visibility));
    }
    Ok(Json(response))
}

/// GET /group_categories/{id} — get a single category (enrolled/admin)
async fn get_group_category(
    State(state): State<AppState>,
    Path(category_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<GroupCategory>, ApiError> {
    let category = fetch_group_category(&state.db, category_id).await?;

    if !can_read_group_category(&state.db, auth.id, &category, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let is_member = category_is_member(&state.db, category.id, auth.id).await?;
    let sis = category_sis(&state.db, auth.id, &category).await?;
    Ok(Json(group_category_json(category, is_member, sis)))
}

/// PUT /group_categories/{id} — update a category (teacher/admin only)
async fn update_group_category(
    State(state): State<AppState>,
    Path(category_id): Path<i64>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<UpdateGroupCategory>,
) -> Result<Json<GroupCategory>, ApiError> {
    let existing = fetch_group_category(&state.db, category_id).await?;

    if !can_manage_group_category(&state.db, auth.id, &existing, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let name = payload
        .name
        .map(|name| name.trim().to_string())
        .unwrap_or_else(|| existing.name.clone());
    let self_signup = match payload.self_signup {
        Some(value) => normalize_optional(Some(value)),
        None => existing.self_signup.clone(),
    };
    let auto_leader = match payload.auto_leader {
        Some(value) => normalize_optional(Some(value)),
        None => existing.auto_leader.clone(),
    };
    let group_limit = payload.group_limit.or(existing.group_limit);

    validate_group_category_fields(
        &name,
        self_signup.as_deref(),
        auto_leader.as_deref(),
        group_limit,
    )?;

    if let Some(course_id) = existing.course_id {
        if category_name_taken(&state.db, course_id, &name, Some(category_id)).await? {
            return Err(ApiError::BadRequest(format!("{name} is already in use.")));
        }
    }

    // Canvas clears the deadline unless self signup remains enabled.
    let self_signup_end_at = if self_signup.as_deref() == Some("enabled") {
        payload.self_signup_end_at.or(existing.self_signup_end_at)
    } else {
        None
    };

    let sql = format!(
        r#"
        UPDATE group_categories
        SET name = $2, self_signup = $3, self_signup_end_at = $4,
            group_limit = $5, auto_leader = $6, updated_at = now()
        WHERE id = $1
        RETURNING {GROUP_CATEGORY_COLUMNS}
        "#
    );
    let category: GroupCategoryRow = sqlx::query_as(&sql)
        .bind(category_id)
        .bind(&name)
        .bind(&self_signup)
        .bind(self_signup_end_at)
        .bind(group_limit)
        .bind(&auto_leader)
        .fetch_one(&state.db)
        .await?;

    let is_member = category_is_member(&state.db, category.id, auth.id).await?;
    let sis = category_sis(&state.db, auth.id, &category).await?;
    Ok(Json(group_category_json(category, is_member, sis)))
}

/// DELETE /group_categories/{id} — soft-delete a category and its groups
/// (teacher/admin only). Canvas responds 200 with the deleted category body;
/// protected categories respond 401.
async fn delete_group_category(
    State(state): State<AppState>,
    Path(category_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<GroupCategory>, ApiError> {
    let existing = fetch_group_category(&state.db, category_id).await?;

    // Canvas `group_categories#destroy` checks the group's delete right
    // before it looks the category up
    // (`app/controllers/group_categories_controller.rb:649-658`), and that
    // right is `manage_groups_delete` on the course the category belongs to.
    // The permission layer reads the role overrides, so a course whose
    // account has turned the right off answers the same way Canvas does.
    match existing.course_id {
        Some(course_id) => {
            star_permissions::check::require(
                &state.db,
                auth.id,
                &star_permissions::PermissionContext::Course { course_id },
                "manage_groups_delete",
            )
            .await?;
        }
        // Account-level categories: only an admin can manage them.
        None => {
            if !is_admin(&auth) {
                return Err(ApiError::Forbidden);
            }
        }
    }

    // Canvas refuses to delete protected categories with 401 "unauthorized".
    if is_protected_role(existing.role.as_deref()) {
        return Err(ApiError::Unauthorized);
    }

    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE groups SET workflow_state = 'deleted', updated_at = now() \
         WHERE group_category_id = $1 AND workflow_state != 'deleted'",
    )
    .bind(category_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE group_categories SET workflow_state = 'deleted', updated_at = now() WHERE id = $1",
    )
    .bind(category_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let sis = category_sis(&state.db, auth.id, &existing).await?;
    Ok(Json(group_category_json(existing, false, sis)))
}

/// GET /group_categories/{id}/groups — list active groups in a category
/// (enrolled/admin), ordered by name like Canvas.
async fn list_category_groups(
    State(state): State<AppState>,
    Path(category_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<GroupResponse>>, ApiError> {
    let category = fetch_group_category(&state.db, category_id).await?;

    if !can_read_group_category(&state.db, auth.id, &category, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let sql = format!(
        r#"
        SELECT {GROUP_COLUMNS}
        FROM groups
        WHERE group_category_id = $1 AND workflow_state != 'deleted'
        ORDER BY name
        "#
    );
    let groups: Vec<Group> = sqlx::query_as(&sql)
        .bind(category_id)
        .fetch_all(&state.db)
        .await?;

    let sis = group_sis_visibility(&state.db, auth.id, &groups).await?;
    Ok(Json(group_responses(&state.db, groups, &sis).await?))
}

// ---------------------------------------------------------------------------
// Account group categories / standalone group / assignment handlers
// ---------------------------------------------------------------------------

/// GET /accounts/{accountId}/group_categories — account-scoped categories
/// (Canvas group_categories#index, `collaboration_state` filter).
///
/// Canvas `group_categories#index` authorizes the read with the granular
/// group and tag permissions of the account
/// (`app/controllers/group_categories_controller.rb:134`):
///
/// ```ruby
/// if authorized_action(@context, @current_user, RoleOverride::GRANULAR_MANAGE_GROUPS_PERMISSIONS + RoleOverride::GRANULAR_MANAGE_TAGS_PERMISSIONS)
/// ```
///
/// The two sets are `app/models/role_override.rb:82` and
/// `app/models/role_override.rb:107`; `authorized_action` grants when the
/// actor holds any of them
/// (`app/controllers/application_controller.rb:1331-1332`).
async fn list_account_group_categories(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    Query(query): Query<AccountCategoriesQuery>,
    auth: AuthUser,
) -> Result<Json<Vec<GroupCategory>>, ApiError> {
    ensure_account_exists(&state.db, account_id).await?;
    if !account_any_permission_enabled(
        &state.db,
        auth.id,
        account_id,
        &[
            "manage_groups_add",
            "manage_groups_manage",
            "manage_groups_delete",
            "manage_tags_add",
            "manage_tags_manage",
            "manage_tags_delete",
        ],
    )
    .await?
    {
        return Err(ApiError::Forbidden);
    }

    let collaboration_state = query
        .collaboration_state
        .map(|value| value.trim().to_lowercase())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "collaborative".to_string());

    // None means "all"; Some(false) is the Canvas default.
    let non_collaborative = match collaboration_state.as_str() {
        "collaborative" => Some(false),
        "non_collaborative" => Some(true),
        "all" => None,
        _ => {
            return Err(ApiError::BadRequest(
                "Invalid collaboration_state parameter".into(),
            ))
        }
    };

    let sql = format!(
        r#"
        SELECT {GROUP_CATEGORY_COLUMNS} FROM group_categories
        WHERE context_type = 'Account'
          AND context_id = $1
          AND workflow_state != 'deleted'
          AND ($2::BOOLEAN IS NULL OR non_collaborative = $2)
        ORDER BY id
        "#
    );
    let categories: Vec<GroupCategoryRow> = sqlx::query_as(&sql)
        .bind(account_id)
        .bind(non_collaborative)
        .fetch_all(&state.db)
        .await?;

    let sis = group_category_sis_visibility(&state.db, auth.id, &categories).await?;
    let mut response = Vec::with_capacity(categories.len());
    for category in categories {
        let is_member = category_is_member(&state.db, category.id, auth.id).await?;
        let visibility = sis.get(&category.id).copied().unwrap_or(GroupSis {
            read_sis: false,
            manage_sis: false,
        });
        response.push(group_category_json(category, is_member, visibility));
    }
    Ok(Json(response))
}

/// POST /accounts/{accountId}/group_categories — create an account category
/// (Canvas group_categories#create; admin only). Course-only flags
/// (`self_signup`, `group_limit`, `auto_leader`) are ignored, like Canvas.
async fn create_account_group_category(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<CreateGroupCategory>,
) -> Result<Json<GroupCategory>, ApiError> {
    ensure_account_exists(&state.db, account_id).await?;
    // Canvas `check_group_authorization` with `action_category: :add`
    // (`app/helpers/group_permission_helper.rb:22-34` and `:83-91`) asks the
    // account for `:manage_groups_add`.
    if !account_permission_enabled(&state.db, auth.id, account_id, "manage_groups_add").await? {
        return Err(ApiError::Forbidden);
    }

    let name = payload.name.trim().to_string();
    validate_group_category_fields(&name, None, None, None)?;

    if account_category_name_taken(&state.db, account_id, &name, None).await? {
        return Err(ApiError::BadRequest(format!("{name} is already in use.")));
    }

    let sql = format!(
        r#"
        INSERT INTO group_categories
            (account_id, name, non_collaborative, context_type, context_id)
        VALUES ($1, $2, $3, 'Account', $1)
        RETURNING {GROUP_CATEGORY_COLUMNS}
        "#
    );
    let category: GroupCategoryRow = sqlx::query_as(&sql)
        .bind(account_id)
        .bind(&name)
        .bind(payload.non_collaborative)
        .fetch_one(&state.db)
        .await?;

    let sis = category_sis(&state.db, auth.id, &category).await?;
    Ok(Json(group_category_json(category, false, sis)))
}

/// POST /groups — create a group from its category's context (Canvas
/// groups#create). Course categories need a teacher/admin; account categories
/// and categories-less creates need an admin.
/// Canvas names a group after a random uuid when the request names none
/// (app/models/group.rb:598).
/// The domain root account — Canvas' `@domain_root_account`.
async fn domain_root_account_id(db: &PgPool) -> Result<Option<i64>, ApiError> {
    let id: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM accounts WHERE parent_account_id IS NULL AND workflow_state <> 'deleted' ORDER BY id LIMIT 1",
    )
    .fetch_optional(db)
    .await?;
    Ok(id)
}

/// Canvas' `GroupCategory.communities_for(account)` — the account's
/// "Communities" category, used when a group is created without one.
async fn communities_group_category(
    db: &PgPool,
    account_id: Option<i64>,
) -> Result<Option<i64>, ApiError> {
    let Some(account_id) = account_id else {
        return Ok(None);
    };
    let id: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM group_categories
         WHERE account_id = $1 AND name = 'Communities' AND workflow_state <> 'deleted'
         ORDER BY id LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(db)
    .await?;
    Ok(id)
}

async fn generate_group_name(db: &PgPool) -> Result<String, ApiError> {
    let generated: Option<String> = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_optional(db)
        .await?;
    Ok(generated.unwrap_or_else(|| "New Group".to_string()))
}

async fn create_group_standalone(
    State(state): State<AppState>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<CreateGroup>,
) -> Result<Json<GroupResponse>, ApiError> {
    // Canvas names a group after a random uuid when the request names none
    // (app/models/group.rb:598 — `self.name ||= CanvasSlug.generate_securish_uuid`).
    let name = if payload.name.trim().is_empty() {
        generate_group_name(&state.db).await?
    } else {
        payload.name.trim().to_string()
    };

    let (course_id, account_id, group_category_id) = match payload.group_category_id {
        Some(category_id) => {
            let category = fetch_group_category(&state.db, category_id).await?;
            if !can_manage_group_category(&state.db, auth.id, &category, &auth).await? {
                return Err(ApiError::Forbidden);
            }
            (category.course_id, category.account_id, Some(category_id))
        }
        // Without a group category Canvas falls back to the domain root
        // account's communities category and runs **no** permission check in
        // that branch (`app/controllers/groups_controller.rb:656`).
        None => {
            let root_account = domain_root_account_id(&state.db).await?;
            let communities = communities_group_category(&state.db, root_account).await?;
            (None, root_account, communities)
        }
    };

    let join_level = if [
        "invitation_only",
        "parent_context_auto_join",
        "parent_context_request",
    ]
    .contains(&payload.join_level.as_str())
    {
        payload.join_level.clone()
    } else {
        "invitation_only".to_string()
    };

    // Canvas derives the group's context, role and membership limits from
    // its context and its group category (`app/models/group.rb:600-605`).
    let sql = format!(
        r#"
        INSERT INTO groups
            (course_id, account_id, name, description, join_level, group_category_id,
             context_type, context_name, role, max_membership, is_public, non_collaborative)
        VALUES ($1, $2, $3, $4, $5, $6,
                CASE WHEN $1::BIGINT IS NOT NULL THEN 'Course' ELSE 'Account' END,
                COALESCE((SELECT c.name FROM courses c WHERE c.id = $1),
                         (SELECT a.name FROM accounts a WHERE a.id = $2)),
                (SELECT gc.role FROM group_categories gc WHERE gc.id = $6),
                (SELECT gc.group_limit FROM group_categories gc WHERE gc.id = $6),
                COALESCE((SELECT gc.role FROM group_categories gc WHERE gc.id = $6), '') = 'communities',
                COALESCE((SELECT gc.non_collaborative FROM group_categories gc WHERE gc.id = $6), false))
        RETURNING {GROUP_COLUMNS}
        "#
    );
    let group: Group = sqlx::query_as(&sql)
        .bind(course_id)
        .bind(account_id)
        .bind(&name)
        .bind(&payload.description)
        .bind(&join_level)
        .bind(group_category_id)
        .fetch_one(&state.db)
        .await?;

    let sis = group_sis_visibility(&state.db, auth.id, std::slice::from_ref(&group)).await?;
    Ok(Json(group_response_for(&state.db, group, &sis).await?))
}

/// POST /group_categories/{id}/assign_unassigned_members — distribute course
/// students without a group in this category evenly across its active groups
/// (Canvas group_categories#assign_unassigned_members).
///
/// Deviation: Canvas runs asynchronously and returns a Progress unless
/// `sync=true`; this service always assigns synchronously and returns the
/// membership summary, and ignores `group_by_section`.
async fn assign_unassigned_members(
    State(state): State<AppState>,
    Path(category_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<AssignedGroupMembers>>, ApiError> {
    let category = fetch_group_category(&state.db, category_id).await?;

    if !can_manage_group_category(&state.db, auth.id, &category, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    if category.role.as_deref() == Some("student_organized") {
        return Err(ApiError::BadRequest(
            "student organized categories cannot assign members".into(),
        ));
    }
    let Some(course_id) = category.course_id else {
        return Err(ApiError::BadRequest(
            "group category must belong to a course".into(),
        ));
    };
    if category.self_signup.as_deref() == Some("restricted") {
        return Err(ApiError::BadRequest(
            "restricted self signup categories cannot assign members".into(),
        ));
    }

    let group_ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM groups \
         WHERE group_category_id = $1 AND workflow_state != 'deleted' ORDER BY id",
    )
    .bind(category_id)
    .fetch_all(&state.db)
    .await?;
    if group_ids.is_empty() {
        return Ok(Json(Vec::new()));
    }

    let unassigned: Vec<(i64, String)> = sqlx::query_as(
        r#"
        SELECT u.id, u.name
        FROM users u
        JOIN enrollments e ON e.user_id = u.id
        WHERE e.course_id = $1 AND e.role = 'student'
          AND NOT EXISTS (
              SELECT 1
              FROM group_memberships gm
              JOIN groups g ON g.id = gm.group_id
              WHERE g.group_category_id = $2
                AND g.workflow_state != 'deleted'
                AND gm.user_id = u.id
                AND gm.workflow_state != 'deleted'
          )
        GROUP BY u.id, u.name
        ORDER BY u.id
        "#,
    )
    .bind(course_id)
    .bind(category_id)
    .fetch_all(&state.db)
    .await?;

    // Round-robin over the active groups keeps the split balanced.
    let mut assignment: Vec<AssignedGroupMembers> = group_ids
        .iter()
        .map(|id| AssignedGroupMembers {
            id: *id,
            new_members: Vec::new(),
        })
        .collect();

    for (index, (user_id, name)) in unassigned.into_iter().enumerate() {
        let slot = index % group_ids.len();
        sqlx::query(
            r#"
            INSERT INTO group_memberships (group_id, user_id, workflow_state)
            VALUES ($1, $2, 'accepted')
            ON CONFLICT (group_id, user_id) DO NOTHING
            "#,
        )
        .bind(group_ids[slot])
        .bind(user_id)
        .execute(&state.db)
        .await?;

        assignment[slot].new_members.push(AssignedMember {
            user_id,
            name: name.clone(),
            display_name: name,
        });
    }

    for group_id in group_ids {
        sync_members_count(&state.db, group_id).await?;
    }

    Ok(Json(
        assignment
            .into_iter()
            .filter(|group| !group.new_members.is_empty())
            .collect(),
    ))
}

// ---------------------------------------------------------------------
// Missing handlers (14 routes from brief)
// ---------------------------------------------------------------------

/// GET /accounts/{accountId}/groups — list groups in an account context
///
/// Canvas `groups#context_index` authorizes the read with the account's
/// `:read_roster` right (`app/controllers/groups_controller.rb:298`):
///
/// ```ruby
/// return unless authorized_action(@context, @current_user, :read_roster)
/// ```
///
/// The right is the account's, not a site-wide one: it is held by the
/// `AccountAdmin` role (`config/initializers/permissions_registry.rb:1765`
/// lists `AccountAdmin` in `true_for`), which the caller holds on the account
/// or on one of its ancestors.
async fn list_account_groups(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    Query(params): Query<AccountGroupsQuery>,
    auth: AuthUser,
) -> Result<Json<Vec<GroupResponse>>, ApiError> {
    ensure_account_exists(&state.db, account_id).await?;
    if !account_permission_enabled(&state.db, auth.id, account_id, "read_roster").await? {
        return Err(ApiError::Forbidden);
    }

    let search_term = params
        .search_term
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());

    let sql = format!(
        r#"
        SELECT {GROUP_COLUMNS}
        FROM groups
        WHERE context_type = 'Account'
          AND context_id = $1
          AND workflow_state != 'deleted'
          AND non_collaborative = false
          AND ($2::TEXT IS NULL OR name ILIKE '%' || $2 || '%')
        ORDER BY name ASC
        "#
    );
    let groups: Vec<Group> = sqlx::query_as(&sql)
        .bind(account_id)
        .bind(search_term)
        .fetch_all(&state.db)
        .await?;

    let sis = group_sis_visibility(&state.db, auth.id, &groups).await?;
    Ok(Json(group_responses(&state.db, groups, &sis).await?))
}

// ---------------------------------------------------------------------------
// Group permissions — Canvas `Group`'s policy
// ---------------------------------------------------------------------------

/// The rights Canvas' `Group` policy declares, in the order
/// `available_rights` yields them.
///
/// Canvas `Group`'s `set_policy` block (`app/models/group.rb:632-789`)
/// declares the rights in this order, and `AdheresToPolicy::Policy#can`
/// fills `available_rights` (a `Set`) in declaration order
/// (`gems/adheres_to_policy/lib/adheres_to_policy/policy.rb:53-61`), so
/// `rights_status` renders them in this order
/// (`gems/adheres_to_policy/lib/adheres_to_policy/instance_methods.rb:44-49`).
const GROUP_POLICY_RIGHTS: [&str; 37] = [
    "participate",
    "manage_calendar",
    "manage_course_content_add",
    "manage_course_content_edit",
    "manage_course_content_delete",
    "manage_files_add",
    "manage_files_edit",
    "manage_files_delete",
    "manage_wiki_create",
    "manage_wiki_delete",
    "manage_wiki_update",
    "post_to_forum",
    "create_collaborations",
    "create_forum",
    "read_forum",
    "read",
    "read_announcements",
    "read_roster",
    "view_unpublished_items",
    "read_files",
    "send_messages",
    "send_messages_all",
    "moderate_forum",
    "delete",
    "manage",
    "allow_course_admin_actions",
    "manage_students",
    "update",
    "create",
    "participate_as_student",
    "join",
    "leave",
    "create_conferences",
    "read_as_admin",
    "read_sis",
    "view_user_logins",
    "read_email_addresses",
];

/// The body of `GET /groups/{groupId}/permissions`.
///
/// Canvas renders the group's rights with `rights_status`
/// (`app/controllers/groups_controller.rb:1139-1145`): the group's
/// available rights and whether the caller holds each one.
///
/// The replay compares bodies as TEXT, so Canvas' key order is part of the
/// contract (`docs/knowledge/traps/serde-json-sorts-keys.md`) and
/// `serde_json::Map` is a `BTreeMap` that would sort the keys. The order is
/// therefore written out by hand, from `GROUP_POLICY_RIGHTS`.
#[derive(Debug, Clone)]
pub struct GroupPermissions(Vec<(String, bool)>);

impl Serialize for GroupPermissions {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (name, held) in &self.0 {
            map.serialize_entry(name, held)?;
        }
        map.end()
    }
}

/// What Canvas' `Group` policy needs to know about one group and one caller.
///
/// The fields are the ones the policy block reads
/// (`app/models/group.rb:632-789`) and the group model's own predicates
/// (`app/models/group.rb:171-186`, `:256-273`, `:890-903`, `:1003-1008`).
struct GroupPolicyFacts {
    /// The group's own id.
    group_id: i64,
    /// The group's course context, when it has one.
    course_id: Option<i64>,
    /// The group's account context, when it has one.
    account_id: Option<i64>,
    /// Canvas `groups.non_collaborative` (`app/models/group.rb:34`).
    non_collaborative: bool,
    /// Canvas `groups.leader_id` — the group's leader, if it has one.
    leader_id: Option<i64>,
    /// Canvas `groups.join_level`.
    join_level: String,
    /// The group category's role: "communities" or "student_organized".
    category_role: Option<String>,
    /// The group category's `self_signup` setting.
    category_self_signup: Option<String>,
    /// The caller holds an accepted membership of the group.
    has_member: bool,
    /// The caller holds an accepted membership of the group as a moderator.
    has_moderator: bool,
    /// The caller may participate in the group's context.
    can_participate: bool,
}

impl GroupPolicyFacts {
    /// Canvas `GroupCategory#communities?` (`app/models/group_category.rb:180`).
    fn communities(&self) -> bool {
        self.category_role.as_deref() == Some("communities")
    }

    /// Canvas `GroupCategory#allows_multiple_memberships?`
    /// (`app/models/group_category.rb:196-198`).
    fn allows_multiple_memberships(&self) -> bool {
        matches!(
            self.category_role.as_deref(),
            Some("communities") | Some("student_organized")
        )
    }

    /// Canvas `Group#free_association?` (`app/models/group.rb:212-214`).
    ///
    /// `auto_accept?` and `allow_join_request?` both require a category
    /// that allows multiple memberships (`app/models/group.rb:171-179`).
    fn free_association(&self, allow_self_signup: bool) -> bool {
        let auto_or_request = self.allows_multiple_memberships()
            && matches!(
                self.join_level.as_str(),
                "parent_context_auto_join" | "parent_context_request"
            );
        auto_or_request || allow_self_signup
    }
}

/// The columns `load_group_policy_facts` reads off one group.
type GroupPolicyRow = (
    Option<i64>,
    Option<i64>,
    bool,
    Option<i64>,
    String,
    Option<String>,
    Option<String>,
    bool,
    bool,
);

/// Load the facts Canvas' group policy needs about one group and one caller.
async fn load_group_policy_facts(
    pool: &PgPool,
    group_id: i64,
    user_id: i64,
) -> Result<GroupPolicyFacts, ApiError> {
    let row: Option<GroupPolicyRow> = sqlx::query_as(
        r#"
        SELECT g.course_id,
               g.account_id,
               g.non_collaborative,
               g.leader,
               g.join_level,
               gc.role,
               gc.self_signup,
               EXISTS (
                   SELECT 1 FROM group_memberships gm
                   WHERE gm.group_id = g.id AND gm.user_id = $2
                     AND gm.workflow_state = 'accepted'
               ),
               EXISTS (
                   SELECT 1 FROM group_memberships gm
                   WHERE gm.group_id = g.id AND gm.user_id = $2
                     AND gm.workflow_state = 'accepted' AND gm.moderator
               )
        FROM groups g
        LEFT JOIN group_categories gc ON gc.id = g.group_category_id
        WHERE g.id = $1 AND g.workflow_state <> 'deleted'
        "#,
    )
    .bind(group_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    let Some((
        course_id,
        account_id,
        non_collaborative,
        leader_id,
        join_level,
        role,
        self_signup,
        has_member,
        has_moderator,
    )) = row
    else {
        return Err(ApiError::NotFound);
    };

    // Canvas `Group#can_participate?` (`app/models/group.rb:890-903`): a
    // communities group lets anybody participate, otherwise the caller has
    // to be enrolled in the course, or a member of the account.
    let can_participate = if role.as_deref() == Some("communities") {
        true
    } else if let Some(course_id) = course_id {
        let enrolled: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM enrollments WHERE user_id = $1 AND course_id = $2 \
             AND workflow_state = 'active' LIMIT 1",
        )
        .bind(user_id)
        .bind(course_id)
        .fetch_optional(pool)
        .await?;
        enrolled.is_some()
    } else if let Some(account_id) = account_id {
        let member: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM account_users WHERE user_id = $1 AND account_id = $2 \
             AND workflow_state <> 'deleted' LIMIT 1",
        )
        .bind(user_id)
        .bind(account_id)
        .fetch_optional(pool)
        .await?;
        member.is_some()
    } else {
        false
    };

    Ok(GroupPolicyFacts {
        group_id,
        course_id,
        account_id,
        non_collaborative,
        leader_id,
        join_level,
        category_role: role,
        category_self_signup: self_signup,
        has_member,
        has_moderator,
        can_participate,
    })
}

/// Does the group's context grant `permission` to the caller?
///
/// Canvas asks the group's CONTEXT, not the group
/// (`app/models/group.rb:662-787`): `context.grants_right?(user, session,
/// :permission)`. The context is the group's course or account.
async fn group_context_grants(
    pool: &PgPool,
    facts: &GroupPolicyFacts,
    user_id: i64,
    permission: &str,
) -> Result<bool, ApiError> {
    let granted = match (facts.course_id, facts.account_id) {
        (Some(course_id), _) => match permission {
            // The course policy's own rights are not in the permission
            // registry the port carries (`permissions_registry.rb` has no
            // `read`, `read_as_admin` or `participate_as_student`), so they
            // are resolved from the enrollment, the way the port resolves
            // the course permissions today (`star-courses/src/lib.rs:3404`).
            "read" => course_right_read(pool, user_id, course_id).await?,
            "read_as_admin" => course_right_read_as_admin(pool, user_id, course_id).await?,
            "participate_as_student" => {
                course_right_participate_as_student(pool, user_id, course_id).await?
            }
            _ => {
                star_permissions::check::can(
                    pool,
                    user_id,
                    &star_permissions::PermissionContext::Course { course_id },
                    permission,
                )
                .await?
            }
        },
        (None, Some(account_id)) => {
            star_permissions::check::can(
                pool,
                user_id,
                &star_permissions::PermissionContext::Account { account_id },
                permission,
            )
            .await?
        }
        _ => false,
    };
    Ok(granted)
}

/// Canvas' course policy grants `read` to anybody enrolled in the course
/// (`app/models/course.rb:2160-2196`: the active-admin block, the student
/// block and the prior-users block all grant it).
async fn course_right_read(pool: &PgPool, user_id: i64, course_id: i64) -> Result<bool, ApiError> {
    let enrolled: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM enrollments WHERE user_id = $1 AND course_id = $2 \
         AND workflow_state IN ('active', 'completed') LIMIT 1",
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;
    Ok(enrolled.is_some())
}

/// Canvas' course policy grants `read_as_admin` to an active admin of the
/// course — a teacher, TA or designer (`app/models/course.rb:2139-2153`).
async fn course_right_read_as_admin(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
) -> Result<bool, ApiError> {
    let admin: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM enrollments WHERE user_id = $1 AND course_id = $2 \
         AND role IN ('teacher', 'ta', 'designer') \
         AND workflow_state = 'active' LIMIT 1",
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;
    Ok(admin.is_some())
}

/// Canvas' course policy grants `participate_as_student` to a student
/// (`app/models/course.rb:2183-2187`: the student-view block).
async fn course_right_participate_as_student(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
) -> Result<bool, ApiError> {
    let student: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM enrollments WHERE user_id = $1 AND course_id = $2 \
         AND role = 'student' AND workflow_state = 'active' LIMIT 1",
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;
    Ok(student.is_some())
}

/// The rights the caller holds on the group.
///
/// This is the port's reading of Canvas' `Group` policy block
/// (`app/models/group.rb:632-789`), right for right. The order of the
/// conditions below follows the policy, and each right is the OR of every
/// condition that grants it.
async fn group_policy_rights(
    pool: &PgPool,
    facts: &GroupPolicyFacts,
    user_id: i64,
) -> Result<HashMap<&'static str, bool>, ApiError> {
    let mut rights: HashMap<&'static str, bool> = HashMap::new();
    let mut set = |name: &'static str, held: bool| {
        let entry = rights.entry(name).or_insert(false);
        *entry = *entry || held;
    };

    // The base block (`app/models/group.rb:639-654`): a member of a
    // collaborative group who may participate holds these.
    let base = !facts.non_collaborative && facts.has_member && facts.can_participate;
    for name in [
        "participate",
        "manage_calendar",
        "manage_course_content_add",
        "manage_course_content_edit",
        "manage_course_content_delete",
        "manage_files_add",
        "manage_files_edit",
        "manage_files_delete",
        "manage_wiki_create",
        "manage_wiki_delete",
        "manage_wiki_update",
        "post_to_forum",
        "create_collaborations",
        "create_forum",
    ] {
        set(name, base);
    }

    // The additional block (`app/models/group.rb:662-787`) only applies
    // when the group is collaborative and its context can be read.
    let account_context = facts.course_id.is_none() && facts.account_id.is_some();
    let context_read = group_context_grants(pool, facts, user_id, "read").await?;
    let additional = !facts.non_collaborative && (account_context || context_read);

    // `manage_groups_add`, `manage_groups_manage` and `manage_groups_delete`
    // are the context's rights (`app/models/group.rb:710-740`).
    let manage_groups_add =
        additional && group_context_grants(pool, facts, user_id, "manage_groups_add").await?;
    let manage_groups_manage =
        additional && group_context_grants(pool, facts, user_id, "manage_groups_manage").await?;
    let manage_groups_delete =
        additional && group_context_grants(pool, facts, user_id, "manage_groups_delete").await?;

    // A member of a collaborative group may read the group's own content
    // (`app/models/group.rb:665-671`).
    let member_reads = additional && facts.has_member;
    set("read_forum", member_reads);
    set("read", member_reads);
    set("read_announcements", member_reads);
    set("read_roster", member_reads);
    set("view_unpublished_items", member_reads);
    set("read_files", member_reads);

    // Messages (`app/models/group.rb:672-687`): in an account context a
    // member may send them, otherwise the context must grant them.
    let may_message = additional
        && (if account_context {
            facts.has_member
        } else {
            group_context_grants(pool, facts, user_id, "send_messages").await?
                || group_context_grants(pool, facts, user_id, "send_messages_all").await?
        });
    set("send_messages", may_message);
    set("send_messages_all", may_message);

    // Moderating the forum needs the context's right too
    // (`app/models/group.rb:688-690`).
    set(
        "moderate_forum",
        additional
            && facts.has_member
            && group_context_grants(pool, facts, user_id, "moderate_forum").await?,
    );

    // A moderator holds the group's own management rights
    // (`app/models/group.rb:691-696`).
    let moderator = additional && facts.has_moderator;
    set("delete", moderator);
    set("manage", moderator);
    set("allow_course_admin_actions", moderator);
    set("manage_students", moderator);
    set("update", moderator);

    // The leader may update the group (`app/models/group.rb:697-700`).
    set("update", additional && facts.leader_id == Some(user_id));

    // `manage_groups_manage` is the context's right to manage the group
    // (`app/models/group.rb:716-740`).
    for name in [
        "read",
        "update",
        "create_collaborations",
        "manage",
        "allow_course_admin_actions",
        "manage_calendar",
        "manage_course_content_add",
        "manage_course_content_edit",
        "manage_course_content_delete",
        "manage_files_add",
        "manage_files_edit",
        "manage_files_delete",
        "manage_students",
        "manage_wiki_create",
        "manage_wiki_delete",
        "manage_wiki_update",
        "moderate_forum",
        "post_to_forum",
        "create_forum",
        "read_forum",
        "read_announcements",
        "read_roster",
        "send_messages",
        "send_messages_all",
        "view_unpublished_items",
        "read_files",
    ] {
        set(name, manage_groups_manage);
    }

    // `manage_groups_add` (`app/models/group.rb:710-714`) and
    // `manage_groups_delete` (`app/models/group.rb:741-743`).
    set("read", manage_groups_add);
    set("read_files", manage_groups_add);
    set("create", manage_groups_add);
    set("read", manage_groups_delete);
    set("read_files", manage_groups_delete);
    set("delete", manage_groups_delete);

    // `read_as_admin` in the context lets the caller post and open forums
    // (`app/models/group.rb:745-750`).
    let read_as_admin =
        additional && group_context_grants(pool, facts, user_id, "read_as_admin").await?;
    set(
        "post_to_forum",
        additional
            && read_as_admin
            && group_context_grants(pool, facts, user_id, "post_to_forum").await?,
    );
    set(
        "create_forum",
        additional
            && read_as_admin
            && group_context_grants(pool, facts, user_id, "create_forum").await?,
    );

    // `view_group_pages` (`app/models/group.rb:751-752`).
    let view_group_pages =
        additional && group_context_grants(pool, facts, user_id, "view_group_pages").await?;
    set("read", view_group_pages);
    set("read_forum", view_group_pages);
    set("read_announcements", view_group_pages);
    set("read_roster", view_group_pages);
    set("read_files", view_group_pages);

    // A communities group may always be created into
    // (`app/models/group.rb:701-702`).
    set("create", additional && facts.communities());

    // The context's `participate_as_student` right
    // (`app/models/group.rb:703-709`). The course setting
    // `allow_student_organized_groups` is not carried by the port, so the
    // second half of that condition stays denied.
    let participate_as_student =
        additional && group_context_grants(pool, facts, user_id, "participate_as_student").await?;
    set("participate_as_student", participate_as_student);

    // Joining needs the group to let the caller in freely
    // (`app/models/group.rb:753-755`).
    let allow_self_signup = allow_self_signup_for(pool, facts, user_id).await?;
    set(
        "join",
        additional && facts.can_participate && facts.free_association(allow_self_signup),
    );
    set(
        "read_roster",
        additional && facts.can_participate && facts.free_association(allow_self_signup),
    );

    // Leaving (`app/models/group.rb:756-758`).
    set(
        "leave",
        additional && (facts.allows_multiple_memberships() || allow_self_signup),
    );

    // Conferences need the group to manage course content and the context to
    // allow conferences (`app/models/group.rb:759-765`).
    set(
        "create_conferences",
        additional
            && (base || manage_groups_manage)
            && group_context_grants(pool, facts, user_id, "create_conferences").await?,
    );

    // The remaining context rights (`app/models/group.rb:766-787`).
    set("read_as_admin", read_as_admin);
    set(
        "read_sis",
        additional && group_context_grants(pool, facts, user_id, "read_sis").await?,
    );
    set(
        "view_user_logins",
        additional && group_context_grants(pool, facts, user_id, "view_user_logins").await?,
    );
    set(
        "read_email_addresses",
        additional && group_context_grants(pool, facts, user_id, "read_email_addresses").await?,
    );

    drop(set);
    Ok(rights)
}

/// Canvas `Group#allow_self_signup?` (`app/models/group.rb:181-186`).
///
/// The category must allow it: either openly, or — for a restricted
/// category — the caller shares a course section with the group.
async fn allow_self_signup_for(
    pool: &PgPool,
    facts: &GroupPolicyFacts,
    user_id: i64,
) -> Result<bool, ApiError> {
    let Some(self_signup) = facts.category_self_signup.as_deref() else {
        return Ok(false);
    };
    if self_signup.is_empty() {
        return Ok(false);
    }
    if self_signup != "restricted" {
        // `unrestricted_self_signup?` (`app/models/group_category.rb:213-215`).
        return Ok(true);
    }
    // `restricted_self_signup?` needs a common course section
    // (`app/models/group.rb:1003-1008`).
    let Some(course_id) = facts.course_id else {
        return Ok(false);
    };
    let shared: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1
        FROM enrollments mine
        JOIN enrollments theirs ON theirs.course_section_id = mine.course_section_id
        JOIN group_memberships gm ON gm.user_id = theirs.user_id AND gm.group_id = $3
        WHERE mine.user_id = $1 AND mine.course_id = $2
          AND mine.workflow_state IN ('active', 'invited')
          AND theirs.workflow_state IN ('active', 'invited')
          AND gm.workflow_state = 'accepted'
        LIMIT 1
        "#,
    )
    .bind(user_id)
    .bind(course_id)
    .bind(facts.group_id)
    .fetch_optional(pool)
    .await?;
    Ok(shared.is_some())
}

/// GET /groups/{groupId}/permissions — the rights the caller holds on the
/// group.
///
/// Canvas `GroupsController#permissions`
/// (`app/controllers/groups_controller.rb:1139-1145`) renders the group's
/// `rights_status`, and authorizes the read with the group's own `:read`
/// right.
async fn get_group_permissions(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    Query(params): Query<PermissionsQuery>,
    auth: AuthUser,
) -> Result<Json<GroupPermissions>, ApiError> {
    let facts = load_group_policy_facts(&state.db, group_id, auth.id).await?;
    let rights = group_policy_rights(&state.db, &facts, auth.id).await?;

    // Canvas refuses the read with the group's own `:read` right
    // (`app/controllers/groups_controller.rb:1141`).
    if !rights.get("read").copied().unwrap_or(false) {
        return Err(ApiError::Forbidden);
    }

    // Canvas answers only the rights the caller asked for
    // (`Array(params[:permissions])`, `groups_controller.rb:1143`), in the
    // order it was asked for; with no parameter it answers every right the
    // group's policy declares.
    let asked: Vec<&str> = match params.permissions.as_ref() {
        Some(asked) if !asked.is_empty() => asked.iter().map(|name| name.as_str()).collect(),
        _ => GROUP_POLICY_RIGHTS.to_vec(),
    };
    let body = asked
        .into_iter()
        .map(|name| {
            let held = rights.get(name).copied().unwrap_or(false);
            (name.to_string(), held)
        })
        .collect();

    Ok(Json(GroupPermissions(body)))
}

/// POST /groups/{groupId}/files — stub for file creation (creates empty file record)
async fn create_group_file(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
    body: Bytes,
) -> Result<(StatusCode, Json<GroupFile>), ApiError> {
    let exists: Option<i64> =
        sqlx::query_scalar("SELECT id FROM groups WHERE id = $1 AND workflow_state != 'deleted'")
            .bind(group_id)
            .fetch_optional(&state.db)
            .await?;
    if exists.is_none() {
        return Err(ApiError::NotFound);
    }

    if !is_teacher_in_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Parse multipart body minimally — Canvas sends file upload in this slot.
    let body_str = String::from_utf8_lossy(&body);
    let filename = body_str
        .lines()
        .find(|l| l.starts_with("filename="))
        .map(|l| l.trim_start_matches("filename=").trim_matches('"'))
        .unwrap_or("uploadedfile");
    let content_type = body_str
        .lines()
        .find(|l| l.starts_with("Content-Type:"))
        .map(|l| l.trim_start_matches("Content-Type:").trim())
        .unwrap_or("application/octet-stream")
        .to_string();

    let file: GroupFile = sqlx::query_as(
        r#"
        INSERT INTO group_files (group_id, folder, filename, display_name, content_type, size, created_at, updated_at)
        VALUES ($1, 'Uploads', $2, $2, $3, $4, NOW(), NOW())
        RETURNING id, group_id, folder, filename, display_name, content_type, size, created_at, updated_at
        "#,
    )
    .bind(group_id)
    .bind(filename)
    .bind(&content_type)
    .bind(body.len() as i64)
    .fetch_one(&state.db)
    .await?;

    Ok((StatusCode::CREATED, Json(file)))
}

/// POST /groups/{groupId}/preview_html — render HTML preview (stub)
async fn preview_html(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
    ApiJson(body): ApiJson<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let exists: Option<i64> =
        sqlx::query_scalar("SELECT id FROM groups WHERE id = $1 AND workflow_state != 'deleted'")
            .bind(group_id)
            .fetch_optional(&state.db)
            .await?;
    if exists.is_none() {
        return Err(ApiError::NotFound);
    }
    if !can_read_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    Ok(Json(serde_json::json!({
        "html": body.get("html").and_then(|v| v.as_str()).unwrap_or("")
    })))
}

// POST /group_categories/{id}/groups — create a group inside a category
// (Canvas groups#create, config/routes.rb:2129). Registered on the same path
// as the GET list handler; see the router note above.
async fn create_group_in_category(
    State(state): State<AppState>,
    Path(category_id): Path<i64>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<CreateGroup>,
) -> Result<(StatusCode, Json<GroupResponse>), ApiError> {
    let category = fetch_group_category(&state.db, category_id).await?;
    if !can_manage_group_category(&state.db, auth.id, &category, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let name = payload.name.trim();
    if name.is_empty() {
        return Err(ApiError::Validation("Name is required".into()));
    }

    let course_id = category
        .course_id
        .ok_or_else(|| ApiError::BadRequest("category must belong to a course".into()))?;

    let sql = format!(
        r#"
        INSERT INTO groups (course_id, name, description, join_level, group_category_id,
                            context_type, context_name, role, max_membership, is_public,
                            non_collaborative)
        VALUES ($1, $2, $3, $4, $5,
                'Course',
                (SELECT c.name FROM courses c WHERE c.id = $1),
                (SELECT gc.role FROM group_categories gc WHERE gc.id = $5),
                (SELECT gc.group_limit FROM group_categories gc WHERE gc.id = $5),
                COALESCE((SELECT gc.role FROM group_categories gc WHERE gc.id = $5), '') = 'communities',
                COALESCE((SELECT gc.non_collaborative FROM group_categories gc WHERE gc.id = $5), false))
        RETURNING {GROUP_COLUMNS}
        "#
    );
    let group: Group = sqlx::query_as(&sql)
        .bind(course_id)
        .bind(name)
        .bind(&payload.description)
        .bind(&payload.join_level)
        .bind(category_id)
        .fetch_one(&state.db)
        .await?;

    let sis = group_sis_visibility(&state.db, auth.id, std::slice::from_ref(&group)).await?;
    Ok((
        StatusCode::CREATED,
        Json(group_response_for(&state.db, group, &sis).await?),
    ))
}

/// GET /groups/{groupId}/activity_stream — paginated stream of group events
async fn activity_stream(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    if !can_read_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Return empty stream aligned with Canvas shape
    Ok(Json(Vec::new()))
}

/// GET /groups/{groupId}/activity_stream/summary — summarized stream.
///
/// Canvas renders the summary as an **array**
/// (`Api::V1::StreamItem#api_render_stream_summary`, `lib/api/v1/stream_item.rb:187-190`:
/// `render json: items`), and the group has no stream items of its own, so the
/// answer is an empty array — not an object with `entries`.
async fn activity_stream_summary(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !can_read_group(&state.db, auth.id, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    Ok(Json(serde_json::json!([])))
}

/// GET /courses/{courseId}/bulk_user_tags — list all user tags for a course.
///
/// Canvas builds a hash of `user_id => [group_id, …]`
/// (`app/controllers/groups_controller.rb:495-508`) and renders it, so the
/// answer is an **object**, not an array.
async fn list_bulk_user_tags(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !check_course_read_access(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    Ok(Json(serde_json::json!({})))
}

/// POST /group_categories/{groupCategoryId}/import — CSV import of users into category groups
async fn import_category_users(
    State(state): State<AppState>,
    Path(category_id): Path<i64>,
    auth: AuthUser,
    body: Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    let category = fetch_group_category(&state.db, category_id).await?;
    if !can_manage_group_category(&state.db, auth.id, &category, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas `group_categories#import` (`group_categories_controller.rb:548`)
    // refuses a protected category that is not the student-organized one
    // with 401 and the plain `"status"` body — `protected?` is any present
    // role besides "imported" (`app/models/group_category.rb:188`), and
    // `student_organized?` is `role == "student_organized"`. The recorded
    // corpus's category 1 carries `role = "StudentEnrollment"`, so it is
    // protected and not student-organized: the import is refused.
    if let Some(role) = category.role.as_deref() {
        if role != "imported" && role != "student_organized" {
            return Err(ApiError::canvas_json(
                axum::http::StatusCode::UNAUTHORIZED,
                serde_json::json!({ "status": "unauthorized" }),
            ));
        }
    }

    let csv_str = String::from_utf8_lossy(&body);
    let lines = csv_str.lines().skip(1); // skip header
    let mut added = 0;
    let mut touched_groups: std::collections::HashSet<i64> = std::collections::HashSet::new();

    for line in lines {
        let parts: Vec<&str> = line.split(',').collect();
        if parts.len() >= 2 {
            let user_id: i64 = parts[0].trim().parse().unwrap_or(0);
            let group_id: i64 = parts[1].trim().parse().unwrap_or(0);
            if user_id > 0 && group_id > 0 {
                sqlx::query(
                    "INSERT INTO group_memberships (group_id, user_id, workflow_state) VALUES ($1, $2, 'accepted') ON CONFLICT DO NOTHING"
                )
                .bind(group_id)
                .bind(user_id)
                .execute(&state.db)
                .await?;
                added += 1;
                touched_groups.insert(group_id);
            }
        }
    }

    for group_id in touched_groups {
        sync_members_count(&state.db, group_id).await?;
    }

    Ok(Json(serde_json::json!({ "added": added })))
}

/// GET /group_categories/{groupCategoryId}/users — list users in a category's groups
async fn list_category_users(
    State(state): State<AppState>,
    Path(category_id): Path<i64>,
    Query(params): Query<CategoryUsersQuery>,
    auth: AuthUser,
) -> Result<Json<Vec<GroupUser>>, ApiError> {
    let category = fetch_group_category(&state.db, category_id).await?;
    if !can_read_group_category(&state.db, auth.id, &category, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let search = params
        .search_term
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());

    // Canvas searches the category's users in the *course* with
    // `enrollment_type: "student"`
    // (`app/controllers/group_categories_controller.rb:903-905`), so only the
    // students of the course are listed — not the teacher.
    let users: Vec<GroupUser> = sqlx::query_as(
        r#"
        SELECT u.id, u.name, u.created_at,
               COALESCE(u.sortable_name, u.name) AS sortable_name,
               COALESCE(u.short_name, u.name) AS short_name,
               NULL::BIGINT AS sis_user_id,
               NULL::BIGINT AS integration_id,
               u.email AS login_id
        FROM users u
        JOIN group_memberships gm ON gm.user_id = u.id
        JOIN groups g ON g.id = gm.group_id
        WHERE g.group_category_id = $1
          AND g.workflow_state != 'deleted'
          AND gm.workflow_state != 'deleted'
          AND ($3::BIGINT IS NULL OR EXISTS (
                SELECT 1 FROM enrollments e
                WHERE e.user_id = u.id
                  AND e.course_id = $3
                  AND e.role = 'student'
                  AND e.workflow_state != 'deleted'
          ))
          AND ($2::TEXT IS NULL OR u.name ILIKE '%' || $2 || '%' OR u.email ILIKE '%' || $2 || '%')
        ORDER BY u.sortable_name ASC
        "#,
    )
    .bind(category_id)
    .bind(search)
    .bind(category.course_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(users))
}

/// GET /group_categories/{groupCategoryId}/export — CSV export of category users
/// GET /group_categories/{groupCategoryId}/export — CSV of the category's users.
///
/// Canvas `group_categories#export`
/// (`app/controllers/group_categories_controller.rb:706-737`) writes the
/// headers `name`, `canvas_user_id`, `user_id`, `login_id`, `sections`,
/// `group_name`, `canvas_group_id` and `group_id`
/// (`app/controllers/group_categories_controller.rb:812-825`) and one row per
/// participating student of the context
/// (`app/controllers/group_categories_controller.rb:792-810`).
///
/// The SIS columns are only written when the caller may read SIS data on the
/// context (`app/controllers/group_categories_controller.rb:713`); the port has
/// no SIS import, so the SIS ids are empty.
async fn export_category_users(
    State(state): State<AppState>,
    Path(category_id): Path<i64>,
    auth: AuthUser,
) -> Result<(StatusCode, axum::response::Response), ApiError> {
    let category = fetch_group_category(&state.db, category_id).await?;
    if !can_read_group_category(&state.db, auth.id, &category, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let include_sis_id = match category.course_id {
        Some(course_id) => {
            star_permissions::check::can(
                &state.db,
                auth.id,
                &star_permissions::check::PermissionContext::Course { course_id },
                "read_sis",
            )
            .await?
                || star_permissions::check::can(
                    &state.db,
                    auth.id,
                    &star_permissions::check::PermissionContext::Course { course_id },
                    "manage_sis",
                )
                .await?
        }
        None => false,
    };

    // The participating students of the context.
    let students: Vec<(i64, String)> = match category.course_id {
        Some(course_id) => {
            sqlx::query_as(
                r#"
            SELECT u.id, COALESCE(u.sortable_name, u.name)
            FROM users u
            JOIN enrollments e ON e.user_id = u.id
            WHERE e.course_id = $1
              AND e.role = 'student'
              AND e.workflow_state = 'active'
            ORDER BY COALESCE(u.sortable_name, u.name) ASC
            "#,
            )
            .bind(course_id)
            .fetch_all(&state.db)
            .await?
        }
        None => Vec::new(),
    };

    // The membership of each user in the category's groups.
    let memberships: Vec<(i64, String, i64)> = sqlx::query_as(
        r#"
        SELECT gm.user_id, g.name, g.id
        FROM group_memberships gm
        JOIN groups g ON g.id = gm.group_id
        WHERE g.group_category_id = $1
          AND g.workflow_state != 'deleted'
          AND gm.workflow_state != 'deleted'
        "#,
    )
    .bind(category_id)
    .fetch_all(&state.db)
    .await?;
    let mut membership_by_user: std::collections::HashMap<i64, (String, i64)> =
        std::collections::HashMap::new();
    for (user_id, group_name, group_id) in memberships {
        membership_by_user.insert(user_id, (group_name, group_id));
    }

    // The sections of each student.
    let mut sections_by_user: std::collections::HashMap<i64, Vec<String>> =
        std::collections::HashMap::new();
    if let Some(course_id) = category.course_id {
        let sections: Vec<(i64, String)> = sqlx::query_as(
            r#"
            SELECT e.user_id, cs.name
            FROM enrollments e
            JOIN course_sections cs ON cs.id = e.course_section_id
            WHERE e.course_id = $1
              AND e.workflow_state = 'active'
              AND cs.workflow_state = 'active'
            ORDER BY cs.id ASC
            "#,
        )
        .bind(course_id)
        .fetch_all(&state.db)
        .await?;
        for (user_id, name) in sections {
            sections_by_user.entry(user_id).or_default().push(name);
        }
    }

    let mut csv = String::new();
    let mut headers = vec!["name".to_string(), "canvas_user_id".to_string()];
    if include_sis_id {
        headers.push("user_id".to_string());
    }
    headers.push("login_id".to_string());
    headers.push("sections".to_string());
    headers.push("group_name".to_string());
    // Canvas only writes the group columns when the category has groups
    // (`app/controllers/group_categories_controller.rb:820-823`).
    let groups_exist = !membership_by_user.is_empty();
    if groups_exist {
        headers.push("canvas_group_id".to_string());
        if include_sis_id {
            headers.push("group_id".to_string());
        }
    }
    csv.push_str(&headers.join(","));
    csv.push('\n');

    for (user_id, sortable_name) in students {
        let membership = membership_by_user.get(&user_id);
        let mut row = vec![sortable_name.clone(), user_id.to_string()];
        if include_sis_id {
            row.push(String::new());
        }
        row.push(String::new());
        row.push(to_sentence(
            sections_by_user
                .get(&user_id)
                .map(Vec::as_slice)
                .unwrap_or(&[]),
        ));
        row.push(membership.map(|(name, _)| name.clone()).unwrap_or_default());
        if groups_exist {
            row.push(
                membership
                    .map(|(_, group_id)| group_id.to_string())
                    .unwrap_or_default(),
            );
            if include_sis_id {
                row.push(String::new());
            }
        }
        csv.push_str(
            &row.iter()
                .map(|field| csv_field(field))
                .collect::<Vec<_>>()
                .join(","),
        );
        csv.push('\n');
    }

    let mut resp = csv.into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/csv"),
    );
    // Rails' `send_data` answers a CSV with `Content-Transfer-Encoding:
    // binary` (the recorded response carries it).
    resp.headers_mut().insert(
        header::HeaderName::from_static("content-transfer-encoding"),
        header::HeaderValue::from_static("binary"),
    );
    let filename = format!("{}.csv", category.name);
    let disposition = format!(
        "attachment; filename=\"{filename}\"; filename*=UTF-8''{}",
        percent_encode(&filename)
    );
    if let Ok(value) = header::HeaderValue::from_str(&disposition) {
        resp.headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    Ok((StatusCode::OK, resp))
}

/// One CSV field, quoted the way Ruby's CSV quotes it.
fn csv_field(field: &str) -> String {
    if field.contains(',') || field.contains('"') || field.contains('\n') || field.contains('\r') {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

/// Ruby's `Array#to_sentence` — the list Canvas writes in the `sections`
/// column (`app/controllers/group_categories_controller.rb:803`).
fn to_sentence(items: &[String]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        2 => format!("{} and {}", items[0], items[1]),
        _ => {
            let head = items[..items.len() - 1].join(", ");
            format!("{head}, and {}", items[items.len() - 1])
        }
    }
}

/// The percent encoding of a `Content-Disposition` filename*.
fn percent_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// POST /courses/{courseId}/group_categories/bulk_manage_differentiation_tag
/// Create/update/delete groups within a non-collaborative group category (diff tag).
/// MAX_BULK_ACTIONS=50, per-operation-kind auth (create=add, update=manage, delete=delete).
async fn bulk_manage_differentiation_tag(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    const MAX_BULK_ACTIONS: usize = 50;

    // Canvas `params.require(:operations)` raises ParameterMissing, which the
    // generic handler renders as `{"errors":[{"message":"operations is
    // missing"}]}` (app/controllers/application_controller.rb:2321).
    let ops = payload
        .get("operations")
        .and_then(|v| v.as_object())
        .ok_or_else(|| ApiError::BadRequest("operations is missing".into()))?;

    let create_ops: Vec<&serde_json::Value> = ops
        .get("create")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    let update_ops: Vec<&serde_json::Value> = ops
        .get("update")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    let delete_ops: Vec<&serde_json::Value> = ops
        .get("delete")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().collect())
        .unwrap_or_default();

    if create_ops.len() + update_ops.len() + delete_ops.len() > MAX_BULK_ACTIONS {
        return Err(ApiError::BadRequest(
            "You can only perform a maximum of 50 operations at a time.".into(),
        ));
    }

    let gc_params = payload
        .get("group_category")
        .and_then(|v| v.as_object())
        .ok_or_else(|| ApiError::BadRequest("group_category is missing".into()))?;

    let course_exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM courses WHERE id = $1")
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;
    if course_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    let group_category_id: Option<i64> = gc_params.get("id").and_then(|v| v.as_i64());

    // Auth: per operation kind, in order create → update → delete.
    if !create_ops.is_empty()
        && !check_teacher_or_admin_for_course(&state.db, auth.id, course_id, &auth).await?
    {
        return Err(ApiError::Forbidden);
    }
    if !update_ops.is_empty()
        && !check_teacher_or_admin_for_course(&state.db, auth.id, course_id, &auth).await?
    {
        return Err(ApiError::Forbidden);
    }
    if !delete_ops.is_empty()
        && !check_teacher_or_admin_for_course(&state.db, auth.id, course_id, &auth).await?
    {
        return Err(ApiError::Forbidden);
    }

    let mut created = Vec::new();
    let mut updated = Vec::new();
    let mut deleted = Vec::new();

    if let Some(id) = group_category_id {
        // Load existing category and validate it's a non-collaborative diff tag in this course.
        let category: Option<GroupCategoryRow> = sqlx::query_as(
            "SELECT gc.* FROM group_categories gc WHERE gc.id = $1 AND gc.workflow_state != 'deleted'"
        )
        .bind(id)
        .fetch_optional(&state.db)
        .await?;
        let category = category.ok_or(ApiError::NotFound)?;
        if !category.non_collaborative {
            return Err(ApiError::BadRequest(
                "This endpoint only works for Differentiation Tags".into(),
            ));
        }
        if category.course_id != Some(course_id) {
            return Err(ApiError::BadRequest(
                "GroupCategory not part of the course".into(),
            ));
        }

        // Optionally rename.
        if let Some(name) = gc_params.get("name").and_then(|v| v.as_str()) {
            if !name.is_empty() && name != category.name {
                sqlx::query(
                    "UPDATE group_categories SET name = $1, updated_at = NOW() WHERE id = $2",
                )
                .bind(name)
                .bind(id)
                .execute(&state.db)
                .await?;
            }
        }
    }

    // Process deletes (delete groups by id).
    for op in &delete_ops {
        if let Some(id) = op.get("id").and_then(|v| v.as_i64()) {
            sqlx::query("UPDATE groups SET workflow_state = 'deleted' WHERE id = $1 AND group_category_id = $2")
                .bind(id)
                .bind(group_category_id)
                .execute(&state.db)
                .await?;
            deleted.push(serde_json::json!({ "id": id }));
        }
    }

    // Process creates (create groups with name only).
    for op in &create_ops {
        if let Some(name) = op.get("name").and_then(|v| v.as_str()) {
            if !name.trim().is_empty() {
                let row: (i64,) = sqlx::query_as(
                    r#"
                    INSERT INTO groups (course_id, group_category_id, name, context_type,
                                        context_name, role, max_membership, is_public,
                                        non_collaborative)
                    VALUES ($1, $2, $3, 'Course',
                            (SELECT c.name FROM courses c WHERE c.id = $1),
                            (SELECT gc.role FROM group_categories gc WHERE gc.id = $2),
                            (SELECT gc.group_limit FROM group_categories gc WHERE gc.id = $2),
                            COALESCE((SELECT gc.role FROM group_categories gc WHERE gc.id = $2), '') = 'communities',
                            COALESCE((SELECT gc.non_collaborative FROM group_categories gc WHERE gc.id = $2), false))
                    RETURNING id
                    "#,
                )
                .bind(course_id)
                .bind(group_category_id)
                .bind(name)
                .fetch_one(&state.db)
                .await?;
                created.push(serde_json::json!({ "id": row.0, "name": name }));
            }
        }
    }

    // Process updates (rename groups by id).
    for op in &update_ops {
        let id = op.get("id").and_then(|v| v.as_i64());
        let name = op.get("name").and_then(|v| v.as_str());
        if let (Some(id), Some(name)) = (id, name) {
            if !name.trim().is_empty() {
                sqlx::query("UPDATE groups SET name = $1, updated_at = NOW() WHERE id = $2")
                    .bind(name)
                    .bind(id)
                    .execute(&state.db)
                    .await?;
                updated.push(serde_json::json!({ "id": id, "name": name }));
            }
        }
    }

    // Reload category if it was created.
    let gc_result = if let Some(id) = group_category_id {
        sqlx::query_as::<_, GroupCategoryRow>(
            "SELECT gc.* FROM group_categories gc WHERE gc.id = $1",
        )
        .bind(id)
        .fetch_one(&state.db)
        .await?
    } else {
        // Created above via the creates.
        sqlx::query_as::<_, GroupCategoryRow>(
            "SELECT gc.* FROM group_categories gc WHERE gc.course_id = $1 AND gc.non_collaborative = true AND gc.workflow_state != 'deleted' ORDER BY gc.id DESC LIMIT 1"
        )
        .bind(course_id)
        .fetch_one(&state.db)
        .await?
    };

    Ok(Json(serde_json::json!({
        "created": created,
        "updated": updated,
        "deleted": deleted,
        "group_category": {
            "id": gc_result.id,
            "name": gc_result.name,
            "course_id": gc_result.course_id,
            "non_collaborative": gc_result.non_collaborative
        }
    })))
}

/// POST /courses/{courseId}/group_categories/import_tags
/// CSV import → returns a progress object.
///
/// Canvas `group_categories#import_tags`
/// (`app/controllers/group_categories_controller.rb:473`): the context
/// (404), then the tag-add right (403 — the account must *unlock* the
/// differentiation-tags family), then the account setting itself — a course
/// whose account has not *enabled* `allow_assign_to_differentiation_tags`
/// answers 401 `{"status":"unauthorized"}` even for a holder of the right,
/// which is the answer the recorded corpus carries.
async fn import_tags(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    // Canvas `require_context` runs first (`before_action`), so a missing
    // course is 404 before any permission is consulted.
    let course_exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM courses WHERE id = $1")
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;
    if course_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    // `check_group_authorization(:add, non_collaborative: true)` → the
    // registry's `manage_tags_add`, whose `account_allows` is the setting's
    // *unlocked* half — the permission layer resolves it.
    star_permissions::check::require(
        &state.db,
        auth.id,
        &star_permissions::PermissionContext::Course { course_id },
        "manage_tags_add",
    )
    .await?;

    // The enabled half of the setting: Canvas renders 401 with the plain
    // `"status"` body for a disabled family
    // (`group_categories_controller.rb:478-480`).
    let (value, _locked) = star_permissions::check::allow_assign_to_differentiation_tags(
        &state.db,
        &star_permissions::PermissionContext::Course { course_id },
    )
    .await?;
    if !value {
        return Err(ApiError::canvas_json(
            axum::http::StatusCode::UNAUTHORIZED,
            serde_json::json!({ "status": "unauthorized" }),
        ));
    }

    // Return a minimal progress object (same shape as Canvas).
    let progress_id: i64 = sqlx::query_scalar(
        "INSERT INTO progress (tag, workflow_state, context_type, context_id) VALUES ('course_tag_import', 'running', 'Course', $1) RETURNING id"
    )
    .bind(course_id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(serde_json::json!({
        "completion": 0,
        "context_id": course_id,
        "context_type": "Course",
        "created_at": chrono::Utc::now().to_rfc3339(),
        "id": progress_id,
        "message": null,
        "tag": "course_tag_import",
        "updated_at": chrono::Utc::now().to_rfc3339(),
        "user_id": auth.id,
        "workflow_state": "running",
        "url": format!("http://localhost:3000/api/v1/progress/{}", progress_id)
    })))
}

/// GET /courses/{courseId}/group_categories/export_tags
/// CSV export of differentiation tags. Column order per export_tags_headers.
fn export_tags_headers(include_sis_id: bool) -> Vec<&'static str> {
    let mut h = vec!["name", "canvas_user_id"];
    if include_sis_id {
        h.push("user_id");
    }
    h.push("login_id");
    h.push("tag_name");
    h.push("canvas_tag_id");
    if include_sis_id {
        h.push("tag_id");
    }
    h.push("tag_set_name");
    h.push("canvas_tag_set_id");
    if include_sis_id {
        h.push("tag_set_id");
    }
    h
}

use axum::response::{IntoResponse, Response};

/// GET /courses/{courseId}/group_categories/export_tags — CSV export of diff tags.
async fn export_tags(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    // Canvas `export_tags` (`group_categories_controller.rb:751`) mirrors
    // `import_tags`: the context (404), then the tag-manage right (403),
    // then the account setting — a disabled family answers 401 with the
    // plain `"status"` body, which is what the recorded corpus carries.
    let course_exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM courses WHERE id = $1")
        .bind(course_id)
        .fetch_optional(&state.db)
        .await?;
    if course_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    // `check_group_authorization(:manage, non_collaborative: true)` →
    // `manage_tags_manage` (the permission layer resolves its
    // `account_allows` — the setting's *unlocked* half).
    star_permissions::check::require(
        &state.db,
        auth.id,
        &star_permissions::PermissionContext::Course { course_id },
        "manage_tags_manage",
    )
    .await?;

    let (value, _locked) = star_permissions::check::allow_assign_to_differentiation_tags(
        &state.db,
        &star_permissions::PermissionContext::Course { course_id },
    )
    .await?;
    if !value {
        return Err(ApiError::canvas_json(
            axum::http::StatusCode::UNAUTHORIZED,
            serde_json::json!({ "status": "unauthorized" }),
        ));
    }

    // include_sis_id from params (not implemented in this stub — default false).
    let include_sis_id = params
        .get("include_sis_id")
        .and_then(|v| v.parse::<bool>().ok())
        .unwrap_or(false);
    let headers = export_tags_headers(include_sis_id);

    // Fetch participating students.
    let students: Vec<(String, i64)> = sqlx::query_as(
        "SELECT u.name, u.id FROM users u \
         JOIN enrollments e ON e.user_id = u.id \
         WHERE e.course_id = $1 AND e.role = 'student' \
         GROUP BY u.id, u.name ORDER BY u.name",
    )
    .bind(course_id)
    .fetch_all(&state.db)
    .await?;

    let mut rows: Vec<Vec<String>> = Vec::new();
    for (name, user_id) in students {
        let mut row: Vec<String> = vec![name.clone(), user_id.to_string()];
        if include_sis_id {
            row.push(String::new());
        } // user_id (sis)
        row.push(String::new()); // login_id
        row.push(String::new()); // tag_name
        row.push(String::new()); // canvas_tag_id
        if include_sis_id {
            row.push(String::new());
        } // tag_id
        row.push(String::new()); // tag_set_name
        row.push(String::new()); // canvas_tag_set_id
        if include_sis_id {
            row.push(String::new());
        } // tag_set_id
        rows.push(row);
    }

    let mut csv_body = headers.join(",") + "\n";
    for row in rows {
        csv_body.push_str(&row.join(","));
        csv_body.push('\n');
    }

    let course_name: String = sqlx::query_scalar("SELECT name FROM courses WHERE id = $1")
        .bind(course_id)
        .fetch_one(&state.db)
        .await
        .unwrap_or_else(|_| "Tags".to_string());

    Ok(csv_response(&format!("{course_name} Tags.csv"), csv_body))
}

fn csv_response(filename: &str, body: String) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
        ],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn membership_state_follows_group_join_level() {
        assert_eq!(
            membership_initial_workflow_state("invitation_only"),
            "invited"
        );
        assert_eq!(
            membership_initial_workflow_state("parent_context_request"),
            "requested"
        );
        assert_eq!(
            membership_initial_workflow_state("parent_context_auto_join"),
            "accepted"
        );
    }

    #[test]
    fn group_category_flags_follow_role() {
        // Canvas protected?: role present and not "imported".
        assert!(!is_protected_role(None));
        assert!(!is_protected_role(Some("imported")));
        assert!(is_protected_role(Some("communities")));
        assert!(is_protected_role(Some("student_organized")));

        // Canvas allows_multiple_memberships?: communities/student_organized.
        assert!(role_allows_multiple_memberships(Some("communities")));
        assert!(role_allows_multiple_memberships(Some("student_organized")));
        assert!(!role_allows_multiple_memberships(Some("imported")));
        assert!(!role_allows_multiple_memberships(None));

        let row = GroupCategoryRow {
            id: 7,
            course_id: Some(3),
            account_id: None,
            name: "Project Groups".to_string(),
            role: Some("communities".to_string()),
            self_signup: None,
            self_signup_end_at: None,
            group_limit: None,
            auto_leader: None,
            non_collaborative: false,
            created_at: Utc::now(),
            sis_source_id: None,
            sis_batch_id: None,
        };
        let json = group_category_json(
            row,
            true,
            GroupSis {
                read_sis: false,
                manage_sis: false,
            },
        );
        assert_eq!(json.context_type, "Course");
        assert_eq!(json.course_id, Some(3));
        assert!(json.protected);
        assert!(json.allows_multiple_memberships);
        assert!(json.is_member);
    }

    #[test]
    fn group_category_validation_rejects_invalid_values() {
        assert!(validate_group_category_fields("Groups", None, None, None).is_ok());
        assert!(validate_group_category_fields("  ", None, None, None).is_err());
        assert!(validate_group_category_fields("Groups", Some("sometimes"), None, None).is_err());
        assert!(
            validate_group_category_fields("Groups", None, Some("alphabetical"), None).is_err()
        );
        assert!(
            validate_group_category_fields("Groups", Some("enabled"), Some("random"), None).is_ok()
        );
        assert!(validate_group_category_fields("Groups", None, None, Some(1)).is_err());
        assert!(validate_group_category_fields("Groups", Some("enabled"), None, Some(2)).is_ok());
    }

    #[test]
    fn invitee_identifiers_are_trimmed() {
        assert_eq!(
            normalize_invitee("  leonard@example.com "),
            "leonard@example.com"
        );
        assert_eq!(normalize_invitee("42"), "42");
        assert_eq!(normalize_invitee("   "), "");
    }

    #[test]
    fn membership_json_omits_just_created_when_absent() {
        let membership = GroupMembershipJson {
            id: 9,
            group_id: 3,
            user_id: 7,
            workflow_state: "invited".to_string(),
            moderator: false,
            just_created: None,
        };
        let value = serde_json::to_value(&membership).expect("serialize membership");
        assert!(value.get("just_created").is_none());
        assert_eq!(value["workflow_state"], "invited");
        assert_eq!(value["moderator"], false);

        let created = GroupMembershipJson {
            just_created: Some(true),
            ..membership
        };
        let value = serde_json::to_value(&created).expect("serialize membership");
        assert_eq!(value["just_created"], true);
    }
}
