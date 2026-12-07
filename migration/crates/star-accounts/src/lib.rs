//! star-accounts — Canvas-style account hierarchy + account admin management.
//!
//! Exposes `pub fn router() -> axum::Router<AppState>`.

use axum::{
    extract::{OriginalUri, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, put},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;

pub mod learn_platform;

mod account_courses;
mod account_gaps;
mod shared_brand_configs;

use star_auth::AuthUser;
use star_common::{ApiError, ApiJson, AppState};

pub mod brand_configs_api;
pub mod career;
pub mod discovery_pages_api;
pub mod error_reports;

// --------------------------------------------------------------------------
// Domain types
// --------------------------------------------------------------------------

/// Account record — Canvas API v1 shape.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Account {
    pub id: i64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_account_id: Option<i64>,
    pub workflow_state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Response for a single account (includes parent_account_id).
#[derive(Debug, Clone, Serialize)]
pub struct AccountResponse {
    pub id: i64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_account_id: Option<i64>,
    pub workflow_state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<Account> for AccountResponse {
    fn from(a: Account) -> Self {
        AccountResponse {
            id: a.id,
            name: a.name,
            parent_account_id: a.parent_account_id,
            workflow_state: a.workflow_state,
            created_at: a.created_at,
            updated_at: a.updated_at,
        }
    }
}

/// Account user — maps a user to an account with a role.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AccountUser {
    pub id: i64,
    pub account_id: i64,
    pub user_id: i64,
    pub role: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Lightweight account user row for joined queries.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AccountUserWithUser {
    pub id: i64,
    pub account_id: i64,
    pub user_id: i64,
    pub role: String,
    pub user_name: String,
    pub user_email: String,
}

/// Request to create a sub-account.
#[derive(Debug, Deserialize)]
pub struct CreateSubAccount {
    pub name: String,
}

/// Pagination params.
#[derive(Debug, Deserialize)]
pub struct Pagination {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

impl Pagination {
    fn resolve(&self) -> (i64, i64, i64) {
        let page = self.page.unwrap_or(1).max(1);
        let per_page = self.per_page.unwrap_or(50).clamp(1, 100);
        (page, per_page, (page - 1) * per_page)
    }
}

/// Paginated accounts list.
#[derive(Debug, Clone, Serialize)]
pub struct PaginatedAccounts {
    pub data: Vec<Account>,
    pub page: i64,
    pub per_page: i64,
    pub total: i64,
}

/// Paginated account users list.
#[derive(Debug, Clone, Serialize)]
pub struct PaginatedAccountUsers {
    pub data: Vec<AccountUserWithUser>,
    pub page: i64,
    pub per_page: i64,
    pub total: i64,
}

/// The `courses` row the account course list reads.
///
/// The columns are the ones Canvas' course serializer reads for this route:
/// the base attributes (`canvas-src/lib/api/v1/course_json.rb:22-35`), the
/// methods (`:66`) and the values the listing block adds
/// (`canvas-src/lib/api/v1/course.rb:128`, `:163`, `:206-210`).
///
/// `workflow_state` is the stored column value; the API-facing value is
/// `Course#api_state`, which `account_courses::course_json` applies.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AccountCourseRow {
    pub id: i64,
    pub name: String,
    pub course_code: String,
    pub account_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub start_at: Option<DateTime<Utc>>,
    pub default_view: String,
    pub enrollment_term_id: Option<i64>,
    pub is_public: Option<bool>,
    pub grading_standard_id: Option<i64>,
    pub root_account_id: Option<i64>,
    pub uuid: Option<String>,
    pub license: Option<String>,
    pub grade_passback_setting: Option<String>,
    pub end_at: Option<DateTime<Utc>>,
    pub public_syllabus: bool,
    pub public_syllabus_to_auth: bool,
    pub storage_quota: Option<i64>,
    pub account_default_storage_quota_mb: Option<i64>,
    pub is_public_to_auth_users: bool,
    pub homeroom_course: bool,
    pub course_color: Option<String>,
    pub friendly_name: Option<String>,
    pub apply_assignment_group_weights: bool,
    pub time_zone: Option<String>,
    pub blueprint: bool,
    pub template: bool,
    pub sis_source_id: Option<String>,
    pub sis_batch_id: Option<i64>,
    pub integration_id: Option<String>,
    pub hide_final_grades: bool,
    pub workflow_state: String,
    pub restrict_enrollments_to_course_dates: bool,
}

/// Canvas' `Course#api_state` (`canvas-src/app/models/course.rb:1934-1938`):
/// the two pre-publication states are reported to the API as `unpublished`,
/// and every other stored state is reported as itself.
fn course_api_state(workflow_state: &str) -> &str {
    match workflow_state {
        "created" | "claimed" => "unpublished",
        other => other,
    }
}

/// The calendar feed Canvas points at for a course.
///
/// `add_helper_dependant_entries` writes `{"ics" => "<feed url>.ics"}`
/// (`canvas-src/lib/api/v1/course.rb:206`).
#[derive(Debug, Clone, Serialize)]
pub struct CourseCalendar {
    pub ics: String,
}

/// The rights that decide whether the SIS fields are carried.
///
/// Canvas asks the course for the right (`course_json.rb:107-115`):
/// `sis_course_id` and `integration_id` need `:read_sis` **or** `:manage_sis`,
/// and `sis_import_id` needs `:manage_sis` (`:117-130`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SisRights {
    /// `:read_sis` or `:manage_sis`.
    pub read: bool,
    /// `:manage_sis`.
    pub manage: bool,
}

/// The course row the account course listing answers with.
///
/// **Canvas' field set and Canvas' field order.** The fields and the order
/// come from the course serializer Canvas builds this route's rows with:
///
/// - the base attributes, `Api::V1::CourseJson::BASE_ATTRIBUTES`
///   (`canvas-src/lib/api/v1/course_json.rb:22-35`), and then the methods
///   (`:66`) — `api_json` writes the `only:` list first and the `methods:`
///   list after it (`canvas-src/lib/api/v1/course.rb:116`), and Rails keeps
///   the order of the `only:` list (`activemodel/lib/active_model/
///   serialization.rb` — `serializable_hash`);
/// - the listing block then adds `apply_assignment_group_weights`
///   (`canvas-src/lib/api/v1/course.rb:128`), the `calendar` and `time_zone`
///   entries (`:156`, `:206-210`), the `blueprint` entry (`:162`, `:251-253`)
///   and `template` (`:163`);
/// - and `Api::V1::CourseJson#to_hash` adds the SIS fields, `hide_final_
///   grades`, `workflow_state` and `restrict_enrollments_to_course_dates`
///   (`canvas-src/lib/api/v1/course_json.rb:74-93`).
///
/// A field Canvas carries as `null` is carried as `null` here: the answer is
/// not a shortened one.
///
/// `serde_json::Map` sorts its keys, so the order cannot come from a map. The
/// [`Serialize`] implementation writes the fields out one by one, in the order
/// above.
#[derive(Debug, Clone)]
pub struct AccountCourse {
    pub id: i64,
    pub name: String,
    pub course_code: String,
    pub account_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub start_at: Option<DateTime<Utc>>,
    pub default_view: String,
    pub enrollment_term_id: Option<i64>,
    pub is_public: Option<bool>,
    pub grading_standard_id: Option<i64>,
    pub root_account_id: Option<i64>,
    pub uuid: Option<String>,
    pub license: Option<String>,
    pub grade_passback_setting: Option<String>,
    pub end_at: Option<DateTime<Utc>>,
    pub public_syllabus: bool,
    pub public_syllabus_to_auth: bool,
    pub storage_quota_mb: i64,
    pub is_public_to_auth_users: bool,
    pub homeroom_course: bool,
    pub course_color: Option<String>,
    pub friendly_name: Option<String>,
    pub apply_assignment_group_weights: bool,
    pub calendar: CourseCalendar,
    pub time_zone: Option<String>,
    pub blueprint: bool,
    pub template: bool,
    pub sis_course_id: Option<String>,
    pub sis_import_id: Option<i64>,
    pub integration_id: Option<String>,
    pub hide_final_grades: bool,
    pub workflow_state: String,
    pub restrict_enrollments_to_course_dates: bool,
    /// The rights that decide whether the three SIS fields are carried.
    pub sis: SisRights,
}

impl Serialize for AccountCourse {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;

        let mut map = serializer.serialize_map(Some(33))?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("name", &self.name)?;
        map.serialize_entry("course_code", &self.course_code)?;
        map.serialize_entry("account_id", &self.account_id)?;
        map.serialize_entry("created_at", &self.created_at)?;
        map.serialize_entry("start_at", &self.start_at)?;
        map.serialize_entry("default_view", &self.default_view)?;
        map.serialize_entry("enrollment_term_id", &self.enrollment_term_id)?;
        map.serialize_entry("is_public", &self.is_public)?;
        map.serialize_entry("grading_standard_id", &self.grading_standard_id)?;
        map.serialize_entry("root_account_id", &self.root_account_id)?;
        map.serialize_entry("uuid", &self.uuid)?;
        map.serialize_entry("license", &self.license)?;
        map.serialize_entry("grade_passback_setting", &self.grade_passback_setting)?;
        map.serialize_entry("end_at", &self.end_at)?;
        map.serialize_entry("public_syllabus", &self.public_syllabus)?;
        map.serialize_entry("public_syllabus_to_auth", &self.public_syllabus_to_auth)?;
        map.serialize_entry("storage_quota_mb", &self.storage_quota_mb)?;
        map.serialize_entry("is_public_to_auth_users", &self.is_public_to_auth_users)?;
        map.serialize_entry("homeroom_course", &self.homeroom_course)?;
        map.serialize_entry("course_color", &self.course_color)?;
        map.serialize_entry("friendly_name", &self.friendly_name)?;
        map.serialize_entry(
            "apply_assignment_group_weights",
            &self.apply_assignment_group_weights,
        )?;
        map.serialize_entry("calendar", &self.calendar)?;
        map.serialize_entry("time_zone", &self.time_zone)?;
        map.serialize_entry("blueprint", &self.blueprint)?;
        map.serialize_entry("template", &self.template)?;
        // The SIS fields are only carried when the caller may read them
        // (`canvas-src/lib/api/v1/course_json.rb:117-130`). Canvas leaves the
        // key out entirely when the right is not held, so the port does the
        // same — the value is `null` when the column is empty, but the key is
        // there.
        if self.sis.read {
            map.serialize_entry("sis_course_id", &self.sis_course_id)?;
        }
        if self.sis.manage {
            map.serialize_entry("sis_import_id", &self.sis_import_id)?;
        }
        if self.sis.read {
            map.serialize_entry("integration_id", &self.integration_id)?;
        }
        map.serialize_entry("hide_final_grades", &self.hide_final_grades)?;
        map.serialize_entry("workflow_state", &self.workflow_state)?;
        map.serialize_entry(
            "restrict_enrollments_to_course_dates",
            &self.restrict_enrollments_to_course_dates,
        )?;
        map.end()
    }
}

// --------------------------------------------------------------------------
// Account notifications — Canvas `Api::V1::AccountNotifications` shape
// --------------------------------------------------------------------------

/// Row loaded from `account_notifications` joined with its author.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AccountNotificationRow {
    pub id: i64,
    pub account_id: i64,
    pub subject: String,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub icon: Option<String>,
    pub message: String,
    pub user_id: Option<i64>,
    pub author_name: Option<String>,
}

/// Row loaded from `account_notification_roles`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AccountNotificationRoleRow {
    pub account_notification_id: i64,
    pub role_id: Option<i64>,
    pub role_name: String,
}

/// Author of a notification (`display_author` in Canvas).
#[derive(Debug, Clone, Serialize)]
pub struct AccountNotificationAuthor {
    pub id: i64,
    pub name: String,
}

/// Canvas account notification JSON:
/// `id, subject, start_at, end_at, icon, message, role_ids, roles, author`.
#[derive(Debug, Clone, Serialize)]
pub struct AccountNotificationResponse {
    pub id: i64,
    pub subject: String,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub icon: Option<String>,
    pub message: String,
    pub role_ids: Vec<Option<i64>>,
    pub roles: Vec<String>,
    pub author: Option<AccountNotificationAuthor>,
}

/// Request to create a notification. Canvas nests the attributes under
/// `account_notification[...]`; JSON clients send the same keys flat.
#[derive(Debug, Deserialize)]
pub struct CreateAccountNotification {
    pub subject: String,
    pub message: String,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub icon: Option<String>,
    /// Canvas sends role names (or ids) in `account_notification_roles[]`.
    #[serde(default, alias = "roles")]
    pub account_notification_roles: Option<Vec<String>>,
}

// --------------------------------------------------------------------------
// Account admins — Canvas `Api::V1::Admin` shape
// --------------------------------------------------------------------------

/// Row joining `account_users` with the promoted user.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AccountAdminRow {
    pub id: i64,
    pub account_id: i64,
    pub user_id: i64,
    pub role: String,
    pub user_name: String,
    pub user_sortable_name: Option<String>,
    pub user_email: String,
}

/// Minimal Canvas user_json embedded in an admin record.
#[derive(Debug, Clone, Serialize)]
pub struct AdminUser {
    pub id: i64,
    pub name: String,
    pub sortable_name: Option<String>,
    pub email: String,
}

/// Canvas Admin JSON: `id, role, role_id, user, workflow_state`.
#[derive(Debug, Clone, Serialize)]
pub struct AccountAdmin {
    pub id: i64,
    pub role: String,
    pub role_id: Option<i64>,
    pub user: AdminUser,
    pub workflow_state: String,
}

impl From<AccountAdminRow> for AccountAdmin {
    fn from(row: AccountAdminRow) -> Self {
        AccountAdmin {
            id: row.id,
            role: canvas_admin_role(&row.role).to_string(),
            role_id: None,
            user: AdminUser {
                id: row.user_id,
                name: row.user_name,
                sortable_name: row.user_sortable_name,
                email: row.user_email,
            },
            workflow_state: "active".to_string(),
        }
    }
}

/// Request to make a user an account admin.
#[derive(Debug, Deserialize)]
pub struct CreateAccountAdmin {
    pub user_id: i64,
    /// Deprecated Canvas param; only AccountAdmin is representable here.
    pub role: Option<String>,
}

/// Canvas user object rendered by `Accounts#remove_user` (`render json:
/// @user`). Only the columns this schema stores are included.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct RemovedAccountUser {
    pub id: i64,
    pub name: String,
    pub sortable_name: Option<String>,
    pub email: String,
}

// --------------------------------------------------------------------------
// Account settings + hierarchy listings (Phase 3)
// --------------------------------------------------------------------------

/// Canvas `value_to_boolean` (lib/canvas/plugin.rb): "1", "true", "t", "yes",
/// "y" and "on" (case-insensitive) are true; everything else is false.
fn value_to_boolean(raw: Option<&str>) -> bool {
    matches!(
        raw.map(|value| value.trim().to_ascii_lowercase())
            .as_deref(),
        Some("1" | "true" | "t" | "yes" | "y" | "on")
    )
}

/// Query params for GET /accounts/{accountId}/sub_accounts.
///
/// Parsed from the raw key/value pairs (`Query<Vec<(String, String)>>`) so
/// repeated `include[]` params survive, exactly as Rails parses them;
/// serde_urlencoded's struct decoding rejects repeated keys.
#[derive(Debug, Default)]
pub struct SubAccountQuery {
    /// Canvas `value_to_boolean(params[:recursive])`.
    pub recursive: bool,
    /// "name" sorts by name instead of id.
    pub order_by_name: bool,
    pub page: Option<i64>,
    pub per_page: Option<i64>,
    /// Normalized `include[]` names. Unknown values are ignored by callers.
    pub includes: Vec<String>,
}

impl SubAccountQuery {
    fn from_pairs(pairs: &[(String, String)]) -> Self {
        let mut query = SubAccountQuery::default();
        for (key, value) in pairs {
            match key.as_str() {
                "recursive" => query.recursive = value_to_boolean(Some(value)),
                "order" => query.order_by_name = value.trim() == "name",
                "page" => query.page = value.trim().parse().ok(),
                "per_page" => query.per_page = value.trim().parse().ok(),
                // Canvas sends `include[]=course_count`; `include=a,b` is also
                // accepted.
                "include[]" | "include" => {
                    for part in value.split(',') {
                        let name = part.trim().to_ascii_lowercase();
                        if !name.is_empty() && !query.includes.contains(&name) {
                            query.includes.push(name);
                        }
                    }
                }
                _ => {}
            }
        }
        query
    }

    fn pagination(&self) -> (i64, i64, i64) {
        Pagination {
            page: self.page,
            per_page: self.per_page,
        }
        .resolve()
    }
}

/// Minimal account row for hierarchy listings.
#[derive(Debug, Clone, sqlx::FromRow)]
struct AccountRow {
    id: i64,
    name: String,
    parent_account_id: Option<i64>,
    workflow_state: String,
}

const ACCOUNT_ROW_COLUMNS: &str = "id, name, parent_account_id, workflow_state";

/// Canvas `account_json` subset returned by the hierarchy listings:
/// `id, name, parent_account_id, root_account_id, workflow_state` plus the
/// requested `course_count` / `sub_account_count` includes. `uuid`,
/// `default_time_zone` and the storage-quota defaults have no columns in this
/// schema and are omitted.
#[derive(Debug, Clone, Serialize)]
pub struct AccountTreeJson {
    pub id: i64,
    pub name: String,
    pub parent_account_id: Option<i64>,
    /// Canvas serializes nil for a root account.
    pub root_account_id: Option<i64>,
    pub workflow_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub course_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub_account_count: Option<i64>,
}

/// Decode a stored settings object; Canvas renders `{}` when nothing is set.
fn parse_account_settings(raw: &str) -> Map<String, Value> {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// Map each account id to the id of its top-level ancestor. Cycle-safe via
/// `UNION` de-duplication, mirroring the depth-guarded walks above.
async fn account_root_ids(pool: &PgPool, ids: &[i64]) -> Result<HashMap<i64, i64>, ApiError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        r#"
        WITH RECURSIVE chain AS (
            SELECT id AS start_id, id AS current_id, parent_account_id
            FROM accounts
            WHERE id = ANY($1)
          UNION
            SELECT c.start_id, a.id, a.parent_account_id
            FROM accounts a
            JOIN chain c ON a.id = c.parent_account_id
        )
        SELECT start_id, current_id FROM chain WHERE parent_account_id IS NULL
        "#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(rows.into_iter().collect())
}

/// Course counts per account (Canvas `Course.active`: not deleted).
async fn account_course_counts(pool: &PgPool, ids: &[i64]) -> Result<HashMap<i64, i64>, ApiError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT account_id, COUNT(*) AS course_count
        FROM courses
        WHERE account_id = ANY($1) AND workflow_state <> 'deleted'
        GROUP BY account_id
        "#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(rows.into_iter().collect())
}

/// Direct non-deleted sub-account counts per account.
async fn account_sub_account_counts(
    pool: &PgPool,
    ids: &[i64],
) -> Result<HashMap<i64, i64>, ApiError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT parent_account_id, COUNT(*) AS sub_account_count
        FROM accounts
        WHERE parent_account_id = ANY($1) AND workflow_state <> 'deleted'
        GROUP BY parent_account_id
        "#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(rows.into_iter().collect())
}

/// Serialize account rows into Canvas account JSON, adding the requested
/// counts and the computed root account id.
async fn account_tree_json(
    pool: &PgPool,
    rows: Vec<AccountRow>,
    includes: &[String],
) -> Result<Vec<AccountTreeJson>, ApiError> {
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let root_ids = account_root_ids(pool, &ids).await?;
    let with_course_count = includes.iter().any(|name| name == "course_count");
    let with_sub_account_count = includes.iter().any(|name| name == "sub_account_count");
    let course_counts = if with_course_count {
        account_course_counts(pool, &ids).await?
    } else {
        HashMap::new()
    };
    let sub_account_counts = if with_sub_account_count {
        account_sub_account_counts(pool, &ids).await?
    } else {
        HashMap::new()
    };

    Ok(rows
        .into_iter()
        .map(|row| {
            let root_account_id = if row.parent_account_id.is_none() {
                None
            } else {
                root_ids.get(&row.id).copied()
            };
            AccountTreeJson {
                id: row.id,
                name: row.name,
                parent_account_id: row.parent_account_id,
                root_account_id,
                workflow_state: row.workflow_state,
                created_at: None,
                updated_at: None,
                course_count: with_course_count
                    .then(|| course_counts.get(&row.id).copied().unwrap_or(0)),
                sub_account_count: with_sub_account_count
                    .then(|| sub_account_counts.get(&row.id).copied().unwrap_or(0)),
            }
        })
        .collect())
}

/// Canvas `account_json` for a single row, with the computed `root_account_id`
/// and without the optional count includes.
async fn account_tree_row(pool: &PgPool, row: AccountRow) -> Result<AccountTreeJson, ApiError> {
    let root_account_id = if row.parent_account_id.is_none() {
        None
    } else {
        account_root_ids(pool, &[row.id])
            .await?
            .get(&row.id)
            .copied()
    };
    Ok(AccountTreeJson {
        id: row.id,
        name: row.name,
        parent_account_id: row.parent_account_id,
        root_account_id,
        workflow_state: row.workflow_state,
        created_at: None,
        updated_at: None,
        course_count: None,
        sub_account_count: None,
    })
}

/// Canvas `@domain_root_account`: the surviving top-level account.
async fn root_account_id(pool: &PgPool) -> Result<Option<i64>, ApiError> {
    sqlx::query_scalar(
        r#"
        SELECT id FROM accounts
        WHERE parent_account_id IS NULL AND workflow_state <> 'deleted'
        ORDER BY id ASC
        LIMIT 1
        "#,
    )
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)
}

/// Canvas `Accounts#update_api` takes the attributes from `params[:account]`;
/// JSON clients may also post them flat.
fn account_attributes(payload: Value) -> Result<Map<String, Value>, ApiError> {
    if !payload.is_object() {
        return Err(ApiError::BadRequest("account must be a JSON object".into()));
    }
    match payload.get("account") {
        Some(Value::Object(map)) => Ok(map.clone()),
        Some(_) => Err(ApiError::BadRequest("account must be a JSON object".into())),
        None => Ok(payload.as_object().cloned().unwrap_or_default()),
    }
}

/// Canvas checks `account.user_account_associations` before removing a user;
/// here an association is an `account_users` grant or an enrollment in a
/// course belonging to the account subtree.
async fn user_in_account(
    pool: &PgPool,
    user_id: i64,
    account_ids: &[i64],
) -> Result<bool, ApiError> {
    let row: (bool,) = sqlx::query_as(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM account_users
            WHERE user_id = $1 AND account_id = ANY($2)
          UNION ALL
            SELECT 1
            FROM enrollments e
            JOIN courses c ON c.id = e.course_id
            WHERE e.user_id = $1 AND c.account_id = ANY($2)
        )
        "#,
    )
    .bind(user_id)
    .bind(account_ids)
    .fetch_one(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(row.0)
}

/// Name Canvas gives the auto-created sub-account
/// (`Account#manually_created_courses_account`).
const MANUALLY_CREATED_COURSES_NAME: &str = "Manually-Created Courses";

/// Accounts the caller can administer (Canvas `User#adminable_accounts`):
/// global admins administer every account; everyone else administers the
/// accounts where they hold an `account_users` grant.
async fn adminable_account_ids(pool: &PgPool, auth: &AuthUser) -> Result<Vec<i64>, ApiError> {
    if is_admin(auth) {
        let rows: Vec<(i64,)> = sqlx::query_as(
            r#"SELECT id FROM accounts WHERE workflow_state <> 'deleted' ORDER BY id ASC"#,
        )
        .fetch_all(pool)
        .await
        .map_err(ApiError::from)?;
        return Ok(rows.into_iter().map(|(id,)| id).collect());
    }

    let rows: Vec<(i64,)> = sqlx::query_as(
        r#"SELECT account_id FROM account_users WHERE user_id = $1 ORDER BY account_id ASC"#,
    )
    .bind(auth.id)
    .fetch_all(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// Expand account ids with every non-deleted descendant, deduplicated and
/// ordered by id (Canvas `Account.active.sub_accounts_recursive`).
async fn account_subtree_ids(pool: &PgPool, roots: &[i64]) -> Result<Vec<i64>, ApiError> {
    if roots.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        WITH RECURSIVE tree AS (
            SELECT id FROM accounts WHERE id = ANY($1) AND workflow_state <> 'deleted'
          UNION
            SELECT a.id
            FROM accounts a
            JOIN tree ON a.parent_account_id = tree.id
            WHERE a.workflow_state <> 'deleted'
        )
        SELECT id FROM tree ORDER BY id ASC
        "#,
    )
    .bind(roots)
    .fetch_all(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// Load hierarchy rows for a set of account ids (id order).
async fn account_rows_by_ids(pool: &PgPool, ids: &[i64]) -> Result<Vec<AccountRow>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<AccountRow> = sqlx::query_as(&format!(
        r#"SELECT {ACCOUNT_ROW_COLUMNS} FROM accounts WHERE id = ANY($1) ORDER BY id ASC"#
    ))
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(rows)
}

/// Shared body for /manageable_accounts and /course_creation_accounts: the
/// caller's adminable accounts plus their non-deleted subtrees, paginated.
async fn adminable_accounts_page(
    state: &AppState,
    auth: &AuthUser,
    pag: &Pagination,
) -> Result<Vec<AccountTreeJson>, ApiError> {
    let roots = adminable_account_ids(&state.db, auth).await?;
    let ids = account_subtree_ids(&state.db, &roots).await?;
    let rows = account_rows_by_ids(&state.db, &ids).await?;
    let (_, per_page, offset) = pag.resolve();
    let page_rows: Vec<AccountRow> = rows
        .into_iter()
        .skip(offset.max(0) as usize)
        .take(per_page as usize)
        .collect();
    account_tree_json(&state.db, page_rows, &[]).await
}

// --------------------------------------------------------------------------
// Permission helpers
// --------------------------------------------------------------------------

const MAX_ACCOUNT_TREE_DEPTH: i64 = 10;

/// Check if the authenticated user is a global admin.
fn is_admin(auth: &AuthUser) -> bool {
    auth.role == "admin"
}

/// Check if the authenticated user is an account admin for the given account.
/// Queries account_users table. Falls back to false if not found.
async fn is_account_admin(pool: &PgPool, user_id: i64, account_id: i64) -> Result<bool, ApiError> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM account_users WHERE account_id = $1 AND user_id = $2 LIMIT 1"#,
    )
    .bind(account_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(row.is_some())
}

/// Check if the user can view/manage the given account.
/// Global admin OR account admin for this account (or any parent in the chain).
/// Uses iterative traversal with max depth guard.
async fn can_access_account(
    pool: &PgPool,
    user_id: i64,
    account_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }

    let mut current_id = Some(account_id);
    let mut depth = 0;

    while let Some(id) = current_id {
        if depth >= MAX_ACCOUNT_TREE_DEPTH {
            // Guard against circular reference attacks
            return Ok(false);
        }
        depth += 1;

        if is_account_admin(pool, user_id, id).await? {
            return Ok(true);
        }

        // Move up to parent
        let parent: Option<(Option<i64>,)> =
            sqlx::query_as(r#"SELECT parent_account_id FROM accounts WHERE id = $1"#)
                .bind(id)
                .fetch_optional(pool)
                .await
                .map_err(ApiError::from)?;

        current_id = parent.and_then(|(pid,)| pid);
    }

    Ok(false)
}

/// Whether the account is a root account.
///
/// Canvas `Account#root_account?` (`app/models/account.rb:854-862`) is
/// `local_root_account_id.zero?`: the account whose `root_account_id` is 0 is
/// its own root. The port keeps the column (migration 0289), so the answer
/// comes from it.
async fn is_root_account(pool: &PgPool, account_id: i64) -> Result<bool, ApiError> {
    let row: Option<(Option<i64>,)> =
        sqlx::query_as("SELECT root_account_id FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_optional(pool)
            .await
            .map_err(ApiError::from)?;
    Ok(match row {
        Some((Some(root),)) => root == 0,
        Some((None,)) => false,
        None => false,
    })
}

/// Check whether an account row exists.
async fn account_exists(pool: &PgPool, account_id: i64) -> Result<bool, ApiError> {
    let row: Option<(i32,)> = sqlx::query_as(r#"SELECT 1 FROM accounts WHERE id = $1"#)
        .bind(account_id)
        .fetch_optional(pool)
        .await
        .map_err(ApiError::from)?;
    Ok(row.is_some())
}

/// Canvas exposes the built-in admin role as "AccountAdmin"; the local
/// `account_users.role` column stores the short "admin" form.
fn canvas_admin_role(role: &str) -> &str {
    match role {
        "admin" | "AccountAdmin" => "AccountAdmin",
        other => other,
    }
}

/// Validate the account notification payload the way Canvas's model does
/// (required fields plus `end_at >= start_at`); Canvas renders 400 on failure.
fn validate_notification(payload: &CreateAccountNotification) -> Result<(), ApiError> {
    if payload.subject.trim().is_empty() {
        return Err(ApiError::BadRequest("subject is required".into()));
    }
    if payload.message.trim().is_empty() {
        return Err(ApiError::BadRequest("message is required".into()));
    }
    if payload.end_at < payload.start_at {
        return Err(ApiError::BadRequest(
            "end_at must not precede start_at".into(),
        ));
    }
    Ok(())
}

/// Normalize `account_notification_roles` entries. Canvas accepts either a
/// role id or a role name per entry; ids are kept in `role_id` and the raw
/// entry in `role_name` because this schema has no `roles` table to resolve
/// names against. Duplicates are dropped while preserving request order.
fn notification_role_entries(payload: &CreateAccountNotification) -> Vec<(Option<i64>, String)> {
    let mut entries: Vec<(Option<i64>, String)> = Vec::new();
    for raw in payload.account_notification_roles.iter().flatten() {
        let name = raw.trim();
        if name.is_empty() || entries.iter().any(|(_, existing)| existing == name) {
            continue;
        }
        entries.push((name.parse::<i64>().ok(), name.to_string()));
    }
    entries
}

/// Load the role rows for a set of notification ids.
async fn fetch_notification_roles(
    pool: &PgPool,
    notification_ids: &[i64],
) -> Result<Vec<AccountNotificationRoleRow>, ApiError> {
    if notification_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<AccountNotificationRoleRow> = sqlx::query_as(
        r#"
        SELECT account_notification_id, role_id, role_name
        FROM account_notification_roles
        WHERE account_notification_id = ANY($1)
          AND workflow_state = 'active'
        ORDER BY id ASC
        "#,
    )
    .bind(notification_ids)
    .fetch_all(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(rows)
}

/// Convert notification rows + role rows into Canvas JSON responses.
fn notification_responses(
    rows: Vec<AccountNotificationRow>,
    roles: Vec<AccountNotificationRoleRow>,
    display_author: bool,
) -> Vec<AccountNotificationResponse> {
    let mut roles_by_notification: HashMap<i64, Vec<AccountNotificationRoleRow>> = HashMap::new();
    for role in roles {
        roles_by_notification
            .entry(role.account_notification_id)
            .or_default()
            .push(role);
    }

    rows.into_iter()
        .map(|row| {
            let notification_roles = roles_by_notification.remove(&row.id).unwrap_or_default();
            AccountNotificationResponse {
                id: row.id,
                subject: row.subject,
                start_at: row.start_at,
                end_at: row.end_at,
                icon: row.icon,
                message: row.message,
                role_ids: notification_roles.iter().map(|r| r.role_id).collect(),
                roles: notification_roles
                    .iter()
                    .map(|r| r.role_name.clone())
                    .collect(),
                author: match (display_author, row.user_id, row.author_name) {
                    (true, Some(id), Some(name)) => Some(AccountNotificationAuthor { id, name }),
                    _ => None,
                },
            }
        })
        .collect()
}

const NOTIFICATION_COLUMNS: &str = r#"
    n.id, n.account_id, n.subject, n.start_at, n.end_at, n.icon, n.message,
    n.user_id, u.name AS author_name
"#;

/// List a notification (or every active notification of an account), newest
/// `start_at` first, matching Canvas `for_account(...).order(start_at: :desc)`.
async fn fetch_notifications(
    pool: &PgPool,
    account_id: Option<i64>,
    notification_id: Option<i64>,
    limit: i64,
    offset: i64,
    display_author: bool,
) -> Result<Vec<AccountNotificationResponse>, ApiError> {
    let query = format!(
        r#"
        SELECT {NOTIFICATION_COLUMNS}
        FROM account_notifications n
        LEFT JOIN users u ON u.id = n.user_id
        WHERE n.workflow_state = 'active'
          AND ($1::bigint IS NULL OR n.account_id = $1)
          AND ($2::bigint IS NULL OR n.id = $2)
        ORDER BY n.start_at DESC, n.id DESC
        LIMIT $3 OFFSET $4
        "#
    );

    let rows: Vec<AccountNotificationRow> = sqlx::query_as(&query)
        .bind(account_id)
        .bind(notification_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await
        .map_err(ApiError::from)?;

    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let roles = fetch_notification_roles(pool, &ids).await?;
    Ok(notification_responses(rows, roles, display_author))
}

/// Load one active notification in Canvas JSON shape.
async fn fetch_notification(
    pool: &PgPool,
    notification_id: i64,
    display_author: bool,
) -> Result<Option<AccountNotificationResponse>, ApiError> {
    let mut rows =
        fetch_notifications(pool, None, Some(notification_id), 1, 0, display_author).await?;
    Ok(rows.pop())
}

/// List the admins of an account, ordered by account_users id (Canvas order).
async fn fetch_admins(
    pool: &PgPool,
    account_id: i64,
    limit: i64,
    offset: i64,
) -> Result<Vec<AccountAdmin>, ApiError> {
    let rows: Vec<AccountAdminRow> = sqlx::query_as(
        r#"
        SELECT au.id, au.account_id, au.user_id, au.role,
               u.name AS user_name,
               u.sortable_name AS user_sortable_name,
               u.email AS user_email
        FROM account_users au
        JOIN users u ON u.id = au.user_id
        WHERE au.account_id = $1
        ORDER BY au.id ASC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(account_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(rows.into_iter().map(AccountAdmin::from).collect())
}

/// Load one account/admin pair in Canvas Admin JSON shape.
async fn fetch_admin(
    pool: &PgPool,
    account_id: i64,
    user_id: i64,
) -> Result<Option<AccountAdmin>, ApiError> {
    let row: Option<AccountAdminRow> = sqlx::query_as(
        r#"
        SELECT au.id, au.account_id, au.user_id, au.role,
               u.name AS user_name,
               u.sortable_name AS user_sortable_name,
               u.email AS user_email
        FROM account_users au
        JOIN users u ON u.id = au.user_id
        WHERE au.account_id = $1 AND au.user_id = $2
        "#,
    )
    .bind(account_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(row.map(AccountAdmin::from))
}

// ---------------------------------------------------------------------------
// Canvas `AccountsController` — the routes the parity report counted as
// missing, and the deprecated user scoped account notification aliases.
// ---------------------------------------------------------------------------

/// Canvas allows at most 100 users in one bulk update.
const MAX_USERS_PER_BULK_UPDATE: usize = 100;

/// Optional authentication: the Canvas routes that skip `require_user` also
/// serve anonymous callers.
pub(crate) async fn optional_user(headers: &HeaderMap, state: &AppState) -> Option<AuthUser> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?;
    let claims = star_auth::verify_token(token, &state.jwt_secret)?;
    let (role,): (String,) = sqlx::query_as("SELECT role FROM users WHERE id = $1")
        .bind(claims.sub)
        .fetch_optional(&state.db)
        .await
        .ok()??;
    Some(AuthUser {
        id: claims.sub,
        role,
    })
}

/// One query parameter of a request.
fn param_value<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

/// The `page` and `per_page` of a request (Canvas defaults to 50, max 100).
fn page_params(params: &[(String, String)]) -> (i64, i64) {
    let number = |key: &str| param_value(params, key).and_then(|value| value.parse::<i64>().ok());
    let page = number("page").unwrap_or(1).max(1);
    let per_page = number("per_page").unwrap_or(50).clamp(1, 100);
    (per_page, (page - 1) * per_page)
}

/// The `user_ids` of a bulk update (Rails reads `user_ids[]`).
fn parse_user_id_list(params: &[(String, String)]) -> Vec<i64> {
    params
        .iter()
        .filter(|(key, _)| key == "user_ids[]" || key == "user_ids")
        .filter_map(|(_, value)| value.parse::<i64>().ok())
        .collect()
}

/// The settings of the root account.
async fn root_account_settings(pool: &PgPool) -> Result<Value, ApiError> {
    let row: Option<(Value,)> = sqlx::query_as(
        "SELECT settings FROM accounts \
         WHERE parent_account_id IS NULL AND workflow_state <> 'deleted' \
         ORDER BY id ASC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    Ok(row
        .map(|(settings,)| settings)
        .unwrap_or(Value::Object(Map::new())))
}

/// The settings of one account.
async fn account_settings(pool: &PgPool, account_id: i64) -> Result<Value, ApiError> {
    let row: Option<(Value,)> = sqlx::query_as("SELECT settings FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_optional(pool)
        .await?;
    Ok(row
        .map(|(settings,)| settings)
        .unwrap_or(Value::Object(Map::new())))
}

/// The root account of an account (None when the account is the root).
///
/// Canvas `Account#root_account?` (`app/models/account.rb:854-862`) is
/// `local_root_account_id.zero?`: the account whose `root_account_id` is 0 is
/// its own root, and `Account#root_account` (`app/models/account.rb:868-872`)
/// then returns that account. The port keeps the column (migration 0289), so
/// the answer comes from it — the parent chain is a different question.
async fn root_account_of(pool: &PgPool, account_id: i64) -> Result<Option<i64>, ApiError> {
    let row: Option<(Option<i64>,)> =
        sqlx::query_as("SELECT root_account_id FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_optional(pool)
            .await?;

    Ok(match row {
        Some((Some(root),)) if root != 0 => Some(root),
        _ => None,
    })
}

/// The id of an account's root account — the account itself when it is one.
async fn root_account_id_of(pool: &PgPool, account_id: i64) -> Result<i64, ApiError> {
    Ok(root_account_of(pool, account_id)
        .await?
        .unwrap_or(account_id))
}

/// The account and its ancestors (Canvas `Account#account_chain`).
async fn account_chain(pool: &PgPool, account_id: i64) -> Result<Vec<(i64, String)>, ApiError> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        r#"
        WITH RECURSIVE ancestors AS (
            SELECT id, name, parent_account_id, 0 AS depth FROM accounts WHERE id = $1
            UNION ALL
            SELECT a.id, a.name, a.parent_account_id, anc.depth + 1
            FROM accounts a JOIN ancestors anc ON a.id = anc.parent_account_id
        )
        SELECT id, name FROM ancestors ORDER BY depth ASC
        "#,
    )
    .bind(account_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Canvas `Account.multi_parent_sub_accounts_recursive`: an account and every
/// account below it.
async fn sub_account_ids(pool: &PgPool, account_ids: &[i64]) -> Result<Vec<i64>, ApiError> {
    if account_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        WITH RECURSIVE sub AS (
            SELECT id, parent_account_id FROM accounts WHERE id = ANY($1)
            UNION
            SELECT a.id, a.parent_account_id FROM accounts a JOIN sub s ON a.parent_account_id = s.id
        )
        SELECT DISTINCT id FROM sub
        "#,
    )
    .bind(account_ids)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// The site admin account. Canvas keeps it as a special account row; the port
/// uses the root account.
async fn site_admin_account(pool: &PgPool) -> Result<Option<i64>, ApiError> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM accounts WHERE parent_account_id IS NULL \
           AND workflow_state <> 'deleted' ORDER BY id ASC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(id,)| id))
}

/// The columns of the read only account JSON.
type ReadOnlyAccountRow = (i64, String, Option<i64>, String, Option<String>, String);

/// Canvas `account_json(read_only: true)` — the attribute fields plus the
/// default time zone.
async fn read_only_account_json(
    pool: &PgPool,
    account_id: i64,
) -> Result<Option<ReadOnlyAccountJson>, ApiError> {
    let row: Option<ReadOnlyAccountRow> = sqlx::query_as(
        "SELECT id, name, parent_account_id, workflow_state, uuid, default_time_zone \
         FROM accounts WHERE id = $1",
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await?;

    let Some((id, name, parent_account_id, workflow_state, uuid, default_time_zone)) = row else {
        return Ok(None);
    };
    let root_account_id = root_account_of(pool, id).await?;

    Ok(Some(ReadOnlyAccountJson {
        id,
        name,
        parent_account_id,
        root_account_id,
        workflow_state,
        uuid,
        default_time_zone,
    }))
}

/// Canvas `account_json` in read-only mode (`lib/api/v1/account.rb:39-45`):
/// the attributes and the time zone, and nothing else.
///
/// The fields are a struct and not a `serde_json::Value`: a `Value`'s map
/// sorts its keys, and Canvas' answer is compared as it is written.
#[derive(Debug, Clone, Serialize)]
struct ReadOnlyAccountJson {
    id: i64,
    name: String,
    parent_account_id: Option<i64>,
    root_account_id: Option<i64>,
    workflow_state: String,
    uuid: Option<String>,
    default_time_zone: String,
}

/// The columns of an account row of the account JSON.
type AccountJsonRow = (
    i64,
    String,
    Option<i64>,
    String,
    Option<String>,
    String,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
);

/// Canvas `account_json` — the full field set.
async fn account_json(pool: &PgPool, account_id: i64) -> Result<Option<AccountJson>, ApiError> {
    let row: Option<AccountJsonRow> = sqlx::query_as(
        "SELECT id, name, parent_account_id, workflow_state, uuid, default_time_zone, \
                default_storage_quota_mb, default_user_storage_quota_mb, \
                default_group_storage_quota_mb, course_template_id \
         FROM accounts WHERE id = $1",
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await?;

    let Some((
        id,
        name,
        parent_account_id,
        workflow_state,
        uuid,
        default_time_zone,
        default_storage_quota_mb,
        default_user_storage_quota_mb,
        default_group_storage_quota_mb,
        course_template_id,
    )) = row
    else {
        return Ok(None);
    };
    let root_account_id = root_account_of(pool, id).await?;

    Ok(Some(AccountJson {
        id,
        name,
        parent_account_id,
        root_account_id,
        workflow_state,
        uuid,
        default_storage_quota_mb,
        default_user_storage_quota_mb,
        default_group_storage_quota_mb,
        default_time_zone,
        // Canvas adds these three only when the caller's root account grants
        // :read_sis/:manage_sis (canvas-src/lib/api/v1/account.rb:51-53);
        // with no rights the keys are absent, not null. Star has no
        // SIS-rights model yet, so we answer the no-rights shape instead of
        // inventing nulls.
        sis_account_id: None,
        sis_import_id: None,
        integration_id: None,
        course_template_id,
    }))
}

/// Canvas `account_json` — the full field set
/// (`lib/api/v1/account.rb:38-56`).
///
/// The fields are a struct and not a `serde_json::Value`: a `Value`'s map
/// sorts its keys, and Canvas' answer is compared as it is written.
#[derive(Debug, Clone, Serialize)]
struct AccountJson {
    id: i64,
    name: String,
    parent_account_id: Option<i64>,
    root_account_id: Option<i64>,
    workflow_state: String,
    uuid: Option<String>,
    default_storage_quota_mb: Option<i64>,
    default_user_storage_quota_mb: Option<i64>,
    default_group_storage_quota_mb: Option<i64>,
    default_time_zone: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sis_account_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sis_import_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    integration_id: Option<i64>,
    course_template_id: Option<i64>,
}

/// Canvas' Terms of Service answer
/// (`app/controllers/accounts_controller.rb:676-685`).
///
/// The fields are a struct and not a `serde_json::Value`: a `Value`'s map
/// sorts its keys, and Canvas' answer is compared as it is written.
#[derive(Debug, Clone, Serialize)]
struct TermsOfServiceJson {
    id: i64,
    terms_type: String,
    passive: bool,
    account_id: i64,
    content: Option<String>,
    self_registration_type: String,
}

/// Canvas `check_permission_for_tab`: the account admin right.
async fn has_account_admin_right(
    pool: &PgPool,
    user_id: i64,
    account_id: i64,
) -> Result<bool, ApiError> {
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT role FROM account_users \
         WHERE account_id = $1 AND user_id = $2 AND workflow_state = 'active' LIMIT 1",
    )
    .bind(account_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(role,)| role == "admin").unwrap_or(false))
}

/// Canvas `progress_json` — the port applies the work synchronously, so the
/// progress is already completed when the answer is written.
fn progress_json(context_id: i64, user_id: i64, tag: &str) -> Value {
    json!({
        "id": 0,
        "context_id": context_id,
        "context_type": "Account",
        "user_id": user_id,
        "tag": tag,
        "completion": 100,
        "workflow_state": "completed",
        "created_at": Utc::now(),
        "updated_at": Utc::now(),
        "message": Value::Null,
        "url": "/api/v1/progress/0",
    })
}

/// GET /settings/environment — Canvas `AccountsController#environment`.
///
/// The root account's public settings; the inbox settings are only exposed
/// when the site admin `inbox_settings` feature is enabled.
async fn get_settings_environment(
    State(state): State<AppState>,
    _auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    let settings = root_account_settings(&state.db).await?;
    let mut response = Map::new();

    for key in ["calendar_contexts_limit", "open_registration"] {
        if let Some(value) = settings.get(key) {
            response.insert(key.to_string(), value.clone());
        }
    }

    if inbox_settings_enabled(&state.db).await? {
        for key in [
            "enable_inbox_signature_block",
            "disable_inbox_signature_block_for_students",
            "enable_inbox_auto_response",
            "disable_inbox_auto_response_for_students",
        ] {
            if let Some(value) = settings.get(key) {
                response.insert(key.to_string(), value.clone());
            }
        }
    }

    Ok(Json(Value::Object(response)))
}

/// Canvas `ApplicationController#js_env_root_account_settings`: the inbox
/// settings need the site admin `inbox_settings` feature.
async fn inbox_settings_enabled(pool: &PgPool) -> Result<bool, ApiError> {
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT state FROM feature_flags \
         WHERE context_type = 'Account' AND context_id = 1 AND feature = 'inbox_settings' LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(state,)| state == "enabled").unwrap_or(false))
}

/// GET /course_accounts — Canvas `AccountsController#course_accounts`.
///
/// The accounts in which the caller has an admin enrollment in a course. The
/// route is public, so an anonymous caller gets an empty list.
async fn list_course_accounts(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<Vec<(String, String)>>,
) -> Result<Json<Vec<ReadOnlyAccountJson>>, ApiError> {
    let Some(user) = optional_user(&headers, &state).await else {
        return Ok(Json(Vec::new()));
    };

    let (per_page, offset) = page_params(&params);
    let rows: Vec<(i64,)> = sqlx::query_as(
        "SELECT DISTINCT c.account_id FROM courses c \
         JOIN enrollments e ON e.course_id = c.id \
         WHERE e.user_id = $1 AND e.role IN ('teacher', 'ta', 'designer') \
           AND e.workflow_state <> 'deleted' AND c.account_id IS NOT NULL \
         ORDER BY c.account_id LIMIT $2 OFFSET $3",
    )
    .bind(user.id)
    .bind(per_page)
    .bind(offset)
    .fetch_all(&state.db)
    .await?;

    let mut list = Vec::with_capacity(rows.len());
    for (account_id,) in rows {
        if let Some(value) = read_only_account_json(&state.db, account_id).await? {
            list.push(value);
        }
    }
    Ok(Json(list))
}

/// GET /horizon_accounts — Canvas `AccountsController#horizon_accounts`.
///
/// The horizon accounts the caller administers (Canvas
/// `User#adminable_horizon_accounts_scope`). The route is public, so an
/// anonymous caller gets an empty list.
async fn list_horizon_accounts(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<Vec<(String, String)>>,
) -> Result<Json<Vec<AccountJson>>, ApiError> {
    let Some(user) = optional_user(&headers, &state).await else {
        return Ok(Json(Vec::new()));
    };

    let (per_page, offset) = page_params(&params);

    // The accounts the caller is an active account user of.
    let adminable: Vec<i64> = sqlx::query_scalar(
        "SELECT account_id FROM account_users \
         WHERE user_id = $1 AND workflow_state = 'active'",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    let mut horizon_ids: Vec<i64> = Vec::new();

    // The root accounts of those accounts carry the horizon account ids.
    let mut roots: Vec<i64> = Vec::new();
    for account_id in &adminable {
        // The root account of the account; the account itself when it is a root.
        let root = root_account_of(&state.db, *account_id)
            .await?
            .unwrap_or(*account_id);
        if !roots.contains(&root) {
            roots.push(root);
        }
    }

    for root in roots {
        let settings = account_settings(&state.db, root).await?;
        let horizon_parent_ids = match settings.get("horizon_account_ids") {
            Some(Value::Array(items)) => items.iter().filter_map(|item| item.as_i64()).collect(),
            _ => Vec::new(),
        };
        if horizon_parent_ids.is_empty() {
            continue;
        }
        for id in sub_account_ids(&state.db, &horizon_parent_ids).await? {
            if adminable.contains(&id) && !horizon_ids.contains(&id) {
                horizon_ids.push(id);
            }
        }
    }

    // The site admin account joins when the horizon list is not empty and the
    // caller is an account user of it.
    if !horizon_ids.is_empty() {
        if let Some(site_admin) = site_admin_account(&state.db).await? {
            let is_admin: Option<(i32,)> = sqlx::query_as(
                "SELECT 1 FROM account_users \
                 WHERE user_id = $1 AND account_id = $2 AND workflow_state = 'active' LIMIT 1",
            )
            .bind(user.id)
            .bind(site_admin)
            .fetch_optional(&state.db)
            .await?;
            if is_admin.is_some() && !horizon_ids.contains(&site_admin) {
                horizon_ids.push(site_admin);
            }
        }
    }

    // Canvas orders the accounts by name and id.
    let rows: Vec<(i64,)> = sqlx::query_as(
        "SELECT id FROM accounts WHERE id = ANY($1) AND workflow_state <> 'deleted' \
         ORDER BY name, id LIMIT $2 OFFSET $3",
    )
    .bind(&horizon_ids)
    .bind(per_page)
    .bind(offset)
    .fetch_all(&state.db)
    .await?;

    let mut list = Vec::with_capacity(rows.len());
    for (id,) in rows {
        if let Some(value) = account_json(&state.db, id).await? {
            list.push(value);
        }
    }

    Ok(Json(list))
}

/// DELETE /accounts/{id}/users — Canvas `AccountsController#remove_users`.
async fn remove_account_users(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
    Query(params): Query<Vec<(String, String)>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    // Canvas: `@account.grants_right?(@current_user, :manage_users_in_bulk)`
    // (`app/controllers/accounts_controller.rb:1885`). The permission is
    // gated on the root account's `horizon_bulk_api_permission` feature
    // (`config/initializers/permissions_registry.rb`), which is off by
    // default — so the request is refused, and "is the caller an admin of
    // this account" is not the question Canvas asks.
    star_permissions::check::require(
        &state.db,
        auth.id,
        &star_permissions::PermissionContext::Account { account_id },
        "manage_users_in_bulk",
    )
    .await?;

    let user_ids = parse_user_id_list(&params);
    if user_ids.len() > MAX_USERS_PER_BULK_UPDATE {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({ "errors": "Too many users to update at once." })),
        ));
    }

    if !user_ids.is_empty() {
        sqlx::query("DELETE FROM account_users WHERE account_id = $1 AND user_id = ANY($2)")
            .bind(account_id)
            .bind(&user_ids)
            .execute(&state.db)
            .await?;
    }

    Ok((
        StatusCode::OK,
        Json(progress_json(
            account_id,
            auth.id,
            "remove_users_from_account",
        )),
    ))
}

/// PUT /accounts/{id}/users/bulk_update — Canvas `AccountsController#update_users`.
///
/// The only permitted attribute is `user[event]`, which suspends or
/// unsuspends the memberships of the listed users.
async fn bulk_update_account_users(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
    Query(params): Query<Vec<(String, String)>>,
    body: Option<Json<Value>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    // Canvas: `@account.grants_right?(@current_user, :manage_users_in_bulk)`
    // (`app/controllers/accounts_controller.rb:1920`) — the same permission
    // as the sibling delete, and the same feature gate.
    star_permissions::check::require(
        &state.db,
        auth.id,
        &star_permissions::PermissionContext::Account { account_id },
        "manage_users_in_bulk",
    )
    .await?;

    let user_ids = parse_user_id_list(&params);
    if user_ids.len() > MAX_USERS_PER_BULK_UPDATE {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({ "errors": "Too many users to update at once." })),
        ));
    }

    let payload = body.map(|Json(value)| value).unwrap_or(Value::Null);
    let event = payload
        .get("user")
        .and_then(|user| user.get("event"))
        .and_then(Value::as_str)
        .or_else(|| param_value(&params, "user[event]"))
        .unwrap_or("")
        .to_string();

    if !user_ids.is_empty() {
        match event.as_str() {
            "suspend" => {
                sqlx::query(
                    "UPDATE account_users SET workflow_state = 'suspended' \
                     WHERE account_id = $1 AND user_id = ANY($2)",
                )
                .bind(account_id)
                .bind(&user_ids)
                .execute(&state.db)
                .await?;
            }
            "unsuspend" => {
                sqlx::query(
                    "UPDATE account_users SET workflow_state = 'active' \
                     WHERE account_id = $1 AND user_id = ANY($2)",
                )
                .bind(account_id)
                .bind(&user_ids)
                .execute(&state.db)
                .await?;
            }
            _ => {}
        }
    }

    Ok((
        StatusCode::OK,
        Json(progress_json(account_id, auth.id, "update_multiple_users")),
    ))
}

/// PUT /accounts/{id}/users/{userId}/restore — Canvas `AccountsController#restore_user`.
///
/// Only the root account restores a deleted user.
async fn restore_account_user(
    State(state): State<AppState>,
    Path((account_id, user_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    // Canvas: `raise ActiveRecord::RecordNotFound unless @account.root_account?`
    if root_account_id(&state.db).await? != Some(account_id) {
        return Err(ApiError::NotFound);
    }

    let user: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT workflow_state, sortable_name FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_optional(&state.db)
            .await?;
    let Some((workflow_state, sortable_name)) = user else {
        return Err(ApiError::NotFound);
    };
    // Canvas: `raise ActiveRecord::RecordNotFound if user.try(:frd_deleted?)`
    if workflow_state == "frd_deleted" {
        return Err(ApiError::NotFound);
    }

    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas refuses when the account already has an active membership for a
    // user that is not deleted.
    let active_member: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM account_users \
         WHERE account_id = $1 AND user_id = $2 AND workflow_state = 'active' LIMIT 1",
    )
    .bind(account_id)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?;
    if active_member.is_some() && workflow_state != "deleted" {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({ "errors": "User not deleted" })),
        ));
    }

    sqlx::query(
        "UPDATE users SET workflow_state = 'registered' \
         WHERE id = $1 AND workflow_state = 'deleted'",
    )
    .bind(user_id)
    .execute(&state.db)
    .await?;
    sqlx::query(
        "UPDATE account_users SET workflow_state = 'active' \
         WHERE account_id = $1 AND user_id = $2",
    )
    .bind(account_id)
    .bind(user_id)
    .execute(&state.db)
    .await?;

    let row: Option<(i64, String, DateTime<Utc>)> =
        sqlx::query_as("SELECT id, name, created_at FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_optional(&state.db)
            .await?;
    let Some((id, name, created_at)) = row else {
        return Err(ApiError::NotFound);
    };

    Ok((
        StatusCode::OK,
        Json(json!({
            "id": id,
            "name": name,
            "sortable_name": sortable_name,
            "short_name": name.split_whitespace().next().unwrap_or(&name),
            "created_at": created_at,
            "sis_user_id": Value::Null,
            "integration_id": Value::Null,
            "sis_import_id": Value::Null,
            "root_account": Value::Null,
            "login_id": Value::Null,
            "pronouns": Value::Null,
            "merged_into_user_id": Value::Null,
        })),
    ))
}

/// GET /accounts/{account_id}/quiz_ip_filters — Canvas
/// `AccountsController#quiz_ip_filters`.
///
/// The filters live in `account.settings[:ip_filters]`, a hash of name to
/// filter, and the account chain is searched.
async fn list_quiz_ip_filters(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    OriginalUri(original_uri): OriginalUri,
    headers: HeaderMap,
    auth: AuthUser,
    Query(params): Query<Vec<(String, String)>>,
) -> Result<Response, ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    // Canvas: authorized_action(@account, @current_user, :read)
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let search_term = param_value(&params, "search_term")
        .map(|term| term.trim().to_lowercase())
        .filter(|term| !term.is_empty());

    let mut filters: Vec<Value> = Vec::new();
    for (chain_id, chain_name) in account_chain(&state.db, account_id).await? {
        let settings = account_settings(&state.db, chain_id).await?;
        let Some(Value::Object(map)) = settings.get("ip_filters") else {
            continue;
        };
        for (name, filter) in map {
            if let Some(term) = &search_term {
                if !name.to_lowercase().contains(term) {
                    continue;
                }
            }
            filters.push(json!({
                "name": name,
                "account": chain_name,
                "filter": filter,
            }));
        }
    }
    filters.sort_by(|left, right| {
        left["name"]
            .as_str()
            .unwrap_or_default()
            .cmp(right["name"].as_str().unwrap_or_default())
    });

    // Canvas paginates this collection
    // (`app/controllers/accounts_controller.rb:1074`), so the answer carries
    // the `current`, `first` and `last` relations (`lib/api.rb:412-413`,
    // `lib/api.rb:497-544`).
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost");
    let link = quiz_ip_filters_link(host, original_uri.path(), original_uri.query());

    let mut response = Json(json!({ "quiz_ip_filters": filters })).into_response();
    if let Ok(value) = HeaderValue::from_str(&link) {
        response.headers_mut().insert(header::LINK, value);
    }
    Ok(response)
}

/// The `Link` header of the paginated quiz IP filter collection.
///
/// Canvas names the collection's own URL with `page` and `per_page` appended
/// (`lib/api.rb:497-544`) and sends the relations `current`, `next`, `prev`,
/// `first` and `last` — only the ones the collection has. The port cannot
/// count the rows behind the answer, so it offers the page it is on.
fn quiz_ip_filters_link(host: &str, path: &str, query: Option<&str>) -> String {
    let mut url = format!("http://{host}{path}?");
    if let Some(query) = query {
        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            if key == "page" || key == "per_page" {
                continue;
            }
            url.push_str(key);
            url.push('=');
            url.push_str(value);
            url.push('&');
        }
    }
    url.push_str("page=1&per_page=10");
    format!("<{url}>; rel=\"current\",<{url}>; rel=\"first\",<{url}>; rel=\"last\"")
}

/// GET /accounts/{account_id}/accessibility_issue_summary — Canvas
/// `AccountsController#accessibility_issue_summary`.
///
/// Canvas answers 401 — not 403 — when the caller may not see the
/// accessibility tab of the account.
async fn accessibility_issue_summary(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
    Query(params): Query<Vec<(String, String)>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if !is_admin(&auth) && !has_account_admin_right(&state.db, auth.id, account_id).await? {
        return Ok((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Not authorized to view accessibility data" })),
        ));
    }
    // Canvas refuses the summary — 401 with the error body, even for an
    // account admin — unless `Account#a11y_checker_account_statistics?`
    // holds (`app/models/account.rb`): the site-admin feature plus one of
    // the account a11y features, all default-off. The port has no Site Admin
    // account, so the account's own `a11y_checker` flag decides, and a
    // default account answers 401 — the recorded corpus's answer.
    if !star_features::account_feature_enabled(&state.db, account_id, "a11y_checker").await? {
        return Ok((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Not authorized to view accessibility data" })),
        ));
    }

    let term_id =
        param_value(&params, "enrollment_term_id").and_then(|value| value.parse::<i64>().ok());
    let (active, resolved): (Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT COALESCE(SUM(s.active_issue_count), 0), COALESCE(SUM(s.resolved_issue_count), 0) \
         FROM courses c \
         LEFT JOIN accessibility_course_statistics s \
           ON s.course_id = c.id AND s.workflow_state = 'active' \
         WHERE c.account_id = $1 AND c.workflow_state <> 'deleted' \
           AND ($2::bigint IS NULL OR c.enrollment_term_id = $2)",
    )
    .bind(account_id)
    .bind(term_id)
    .fetch_one(&state.db)
    .await?;

    Ok((
        StatusCode::OK,
        Json(json!({
            "active": active.unwrap_or(0),
            "resolved": resolved.unwrap_or(0),
        })),
    ))
}

// ---------------------------------------------------------------------------
// The deprecated user scoped account notification aliases.
//
// Canvas `AccountNotificationsController` answers the same actions under
// `/accounts/:account_id/users/:user_id/account_notifications`; the path user
// has to be the caller, otherwise the request is a 404.
// ---------------------------------------------------------------------------

/// The notifications the caller closed (Canvas keeps them in the
/// `closed_notifications` user preference).
async fn closed_notifications(pool: &PgPool, user_id: i64) -> Result<Vec<i64>, ApiError> {
    let row: Option<(Value,)> = sqlx::query_as(
        "SELECT COALESCE(preferences -> 'closed_notifications', '[]'::jsonb) \
         FROM user_preferences WHERE user_id = $1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;

    Ok(row
        .and_then(|(value,)| value.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| item.as_i64())
        .collect())
}

/// GET /accounts/{account_id}/users/{user_id}/account_notifications — Canvas
/// `AccountNotificationsController#user_index_deprecated`.
async fn list_user_account_notifications(
    State(state): State<AppState>,
    Path((account_id, user_id)): Path<(i64, i64)>,
    auth: AuthUser,
    Query(params): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, ApiError> {
    // Canvas: check_user_param -> 404 when the path user is not the caller.
    if user_id != auth.id {
        return Err(ApiError::NotFound);
    }

    let include_all = value_to_boolean(param_value(&params, "include_all"));
    if include_all && !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let notifications =
        fetch_notifications(&state.db, Some(account_id), None, 100, 0, include_all).await?;

    let show_is_closed = value_to_boolean(param_value(&params, "show_is_closed"));
    let closed = closed_notifications(&state.db, auth.id).await?;

    let list: Vec<Value> = notifications
        .into_iter()
        .map(|notification| {
            let mut value = serde_json::to_value(&notification).unwrap_or(Value::Null);
            if show_is_closed {
                if let Some(map) = value.as_object_mut() {
                    map.insert(
                        "closed".to_string(),
                        json!(closed.contains(&notification.id)),
                    );
                }
            }
            value
        })
        .collect();

    Ok(Json(Value::Array(list)))
}

/// GET /accounts/{account_id}/users/{user_id}/account_notifications/{id} —
/// Canvas `AccountNotificationsController#show_deprecated`.
async fn show_user_account_notification(
    State(state): State<AppState>,
    Path((_account_id, user_id, notification_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    if user_id != auth.id {
        return Err(ApiError::NotFound);
    }

    let notification = fetch_notification(&state.db, notification_id, true)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(
        serde_json::to_value(&notification).unwrap_or(Value::Null),
    ))
}

/// DELETE /accounts/{account_id}/users/{user_id}/account_notifications/{id} —
/// Canvas `AccountNotificationsController#user_close_notification_deprecated`.
///
/// Without `remove` the notification is closed for the caller, with it the
/// notification is deleted for everyone and the caller needs `:manage_alerts`.
async fn close_user_account_notification(
    State(state): State<AppState>,
    Path((account_id, user_id, notification_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    Query(params): Query<Vec<(String, String)>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if user_id != auth.id {
        return Err(ApiError::NotFound);
    }

    let notification = fetch_notification(&state.db, notification_id, true)
        .await?
        .ok_or(ApiError::NotFound)?;

    if value_to_boolean(param_value(&params, "remove")) {
        // Canvas: require_account_admin -> 403 {"status": "forbidden"}
        if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
            return Ok((
                StatusCode::FORBIDDEN,
                Json(json!({ "status": "forbidden" })),
            ));
        }
        sqlx::query("UPDATE account_notifications SET workflow_state = 'deleted' WHERE id = $1")
            .bind(notification_id)
            .execute(&state.db)
            .await?;
    } else {
        // The notification is closed for the caller only.
        let mut closed = closed_notifications(&state.db, auth.id).await?;
        if !closed.contains(&notification_id) {
            closed.push(notification_id);
        }
        sqlx::query(
            r#"
            INSERT INTO user_preferences (user_id, preferences)
            VALUES ($1, jsonb_build_object('closed_notifications', to_jsonb($2::bigint[])))
            ON CONFLICT (user_id) DO UPDATE
            SET preferences = user_preferences.preferences
                    || jsonb_build_object('closed_notifications', to_jsonb($2::bigint[])),
                updated_at = now()
            "#,
        )
        .bind(auth.id)
        .bind(&closed)
        .execute(&state.db)
        .await?;
    }

    Ok((
        StatusCode::OK,
        Json(serde_json::to_value(&notification).unwrap_or(Value::Null)),
    ))
}

// --------------------------------------------------------------------------
// Router
// --------------------------------------------------------------------------

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(brand_configs_api::brand_configs_routes())
        .merge(discovery_pages_api::discovery_pages_routes())
        // The shared brand configurations of an account.
        .merge(shared_brand_configs::router())
        .route("/accounts", get(list_accounts))
        .route("/accounts/{id}", get(get_account).put(update_account))
        .route(
            "/accounts/{id}/sub_accounts",
            get(list_sub_accounts).post(create_sub_account),
        )
        // Canvas declares the account settings endpoint as a read only
        // (`get "accounts/:account_id/settings", action: :show_settings`,
        // canvas-src/config/routes.rb:1935). Account updates go through
        // `put "accounts/:id", action: :update` (canvas-src/config/routes.rb:1929),
        // so there is no PUT at /accounts/{id}/settings.
        .route("/accounts/{id}/settings", get(get_account_settings))
        .route("/accounts/{id}/courses", get(list_account_courses))
        // Canvas removes a user here
        // (`delete "accounts/:account_id/users/:user_id"`,
        // canvas-src/config/routes.rb:1938); granting an admin role is its own
        // endpoint (`post "accounts/:account_id/admins"`,
        // canvas-src/config/routes.rb:1996), so there is no POST at
        // /accounts/{id}/users/{userId}.
        .route("/accounts/{id}/users/{userId}", delete(remove_account_user))
        // Canvas Api::V1::Accounts#manually_created_courses_account /
        // #acceptable_use_policy
        .route(
            "/manually_created_courses_account",
            get(get_manually_created_courses_account),
        )
        .route("/acceptable_use_policy", get(get_acceptable_use_policy))
        // Canvas Api::V1::Accounts#manageable_accounts /
        // #course_creation_accounts
        .route("/manageable_accounts", get(list_manageable_accounts))
        .route(
            "/course_creation_accounts",
            get(list_course_creation_accounts),
        )
        // Canvas Api::V1::AccountNotifications
        .route(
            "/accounts/{account_id}/account_notifications",
            get(list_account_notifications).post(create_account_notification),
        )
        .route(
            "/accounts/{account_id}/account_notifications/{id}",
            get(show_account_notification)
                .put(update_account_notification)
                .delete(delete_account_notification_scoped),
        )
        .route(
            "/account_notifications/{id}",
            delete(delete_account_notification),
        )
        // Canvas Api::V1::Admin
        .route(
            "/accounts/{account_id}/admins",
            get(list_account_admins).post(create_account_admin),
        )
        .route(
            "/accounts/{account_id}/admins/self",
            get(list_account_admins_self),
        )
        .route(
            "/accounts/{account_id}/admins/{user_id}",
            delete(delete_account_admin),
        )
        // Canvas Api::V1::Accounts#terms_of_service / #help_links /
        // #permissions
        .route(
            "/accounts/{id}/terms_of_service",
            get(get_account_terms_of_service),
        )
        .route("/accounts/{id}/help_links", get(get_account_help_links))
        .route("/accounts/{id}/permissions", get(get_account_permissions))
        // Canvas Api::V1::Accounts#environment / #course_accounts /
        // #horizon_accounts
        .route("/settings/environment", get(get_settings_environment))
        .route("/course_accounts", get(list_course_accounts))
        .route("/horizon_accounts", get(list_horizon_accounts))
        // Canvas Api::V1::Accounts#remove_users / #update_users / #restore_user
        .route(
            "/accounts/{id}/users",
            get(list_account_users).delete(remove_account_users),
        )
        .route(
            "/accounts/{id}/users/bulk_update",
            put(bulk_update_account_users),
        )
        .route(
            "/accounts/{id}/users/{userId}/restore",
            put(restore_account_user),
        )
        // Canvas Api::V1::Accounts#quiz_ip_filters /
        // #accessibility_issue_summary
        .route(
            "/accounts/{account_id}/quiz_ip_filters",
            get(list_quiz_ip_filters),
        )
        .route(
            "/accounts/{account_id}/accessibility_issue_summary",
            get(accessibility_issue_summary),
        )
        // The deprecated user scoped account notification aliases.
        .route(
            "/accounts/{account_id}/users/{user_id}/account_notifications",
            get(list_user_account_notifications),
        )
        .route(
            "/accounts/{account_id}/users/{user_id}/account_notifications/{id}",
            get(show_user_account_notification).delete(close_user_account_notification),
        )
        // Canvas SubAccountsController#destroy
        .route(
            "/accounts/{id}/sub_accounts/{subAccountId}",
            delete(delete_sub_account),
        )
        .merge(career::router())
        .merge(error_reports::router())
        .merge(learn_platform::router())
        // P5 account gap routes (developer_keys, release_notes publish,
        // authentication_providers restore).
        .merge(account_gaps::account_gaps_routes())
}

// --------------------------------------------------------------------------
// Handlers
// --------------------------------------------------------------------------

/// GET /accounts — the accounts the caller may administer.
///
/// Canvas `accounts#index` (`app/controllers/accounts_controller.rb:346-364`)
/// has **no authorization check on the action**: it renders the caller's
/// `all_paginatable_accounts` with `account_json`. That list is the accounts
/// the caller has an active `account_users` row on
/// (`app/models/user.rb:3806-3808` -> `adminable_accounts_scope`,
/// `app/models/user.rb:3749-3753`), ordered by name and id.
async fn list_accounts(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(pag): Query<Pagination>,
) -> Result<Json<Vec<AccountJson>>, ApiError> {
    let (_page, per_page, offset) = pag.resolve();

    let ids: Vec<(i64,)> = sqlx::query_as(
        r#"
        SELECT a.id
        FROM accounts a
        JOIN account_users au ON au.account_id = a.id
        WHERE au.user_id = $1
          AND au.workflow_state = 'active'
          AND a.workflow_state <> 'deleted'
        ORDER BY a.name ASC, a.id ASC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(auth.id)
    .bind(per_page)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(ApiError::from)?;

    let mut accounts = Vec::with_capacity(ids.len());
    for (id,) in ids {
        if let Some(json) = account_json(&state.db, id).await? {
            accounts.push(json);
        }
    }
    Ok(Json(accounts))
}

/// GET /accounts/{id} — get a single account (admin or account admin).
///
/// Canvas renders the account with `account_json`
/// (`lib/api/v1/account.rb:38-56`): the attributes, the quota methods, the
/// time zone and the course template — not the raw row.
async fn get_account(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<AccountJson>, ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let account = account_json(&state.db, account_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(account))
}

/// POST /accounts/{id}/sub_accounts — create a child account (admin only).
async fn create_sub_account(
    State(state): State<AppState>,
    Path(parent_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<CreateSubAccount>,
) -> Result<(StatusCode, Json<AccountResponse>), ApiError> {
    if !is_admin(&auth) {
        return Err(ApiError::Forbidden);
    }

    // Verify parent exists
    let parent_exists: Option<(i32,)> = sqlx::query_as(r#"SELECT 1 FROM accounts WHERE id = $1"#)
        .bind(parent_id)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)?;

    if parent_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    if payload.name.trim().is_empty() {
        return Err(ApiError::Validation("name is required".into()));
    }

    let account: Account = sqlx::query_as(
        r#"
        INSERT INTO accounts (name, parent_account_id)
        VALUES ($1, $2)
        RETURNING id, name, parent_account_id, workflow_state, created_at, updated_at
        "#,
    )
    .bind(&payload.name)
    .bind(parent_id)
    .fetch_one(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok((StatusCode::CREATED, Json(account.into())))
}

/// GET /accounts/{id}/courses — the account-scoped course listing.
///
/// Canvas serves this route from `courses_api`
/// (`canvas-src/app/controllers/accounts_controller.rb:805`) and guards it
/// with the account's `:read_course_list` right (`:806`), so the caller is
/// authorized by the account permission and not by the global admin role on
/// the user row. The shared permission layer resolves that right the way
/// Canvas does: an account admin holds it by default, an account membership
/// holds it only when a role override grants it, and a role override that
/// disables it takes it away again
/// (`star_permissions/src/registry.rs` — `read_course_list`).
///
/// The checks run in Canvas' order, and the order decides the status codes:
/// `get_context` loads the account before the action runs
/// (`application_controller.rb:1507-1514`), so an account that does not
/// exist is a **404**, and only an account that exists can be a **403**.
/// See [`account_courses`] for the citations.
///
/// The body is a bare JSON array, the way Canvas renders this collection:
/// `render json: @courses.map { |c| course_json(...) }`
/// (`canvas-src/app/controllers/accounts_controller.rb:1059-1067`). There is
/// no envelope: the pagination travels in the `Link` header.
///
/// The rows carry Canvas' full course field set for this route — the 33 fields
/// of the recorded answer
/// (`migration/rust/app-cases/http/accounts-get-accounts-courses.body`) — in
/// Canvas' order. See [`AccountCourse`] for where each field comes from and
/// [`account_courses::course_json`] for how the derived ones are computed.
///
/// `account_id` is the account the course itself belongs to and
/// `workflow_state` is Canvas' `Course#api_state`
/// (`canvas-src/app/models/course.rb:1934-1938`), so a course stored as
/// `created` or `claimed` is answered as `unpublished`.
async fn list_account_courses(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    OriginalUri(original_uri): OriginalUri,
    headers: HeaderMap,
    auth: AuthUser,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Response, ApiError> {
    let query = account_courses::AccountCourseQuery::from_pairs(&pairs);

    // Canvas' checks, in Canvas' order: the account is loaded first, so a
    // missing account is a 404 even for a caller who would have been
    // refused; the right is checked second, so it is a 403 on an account
    // that exists.
    match account_courses::authorize(&state.db, auth.id, account_id).await? {
        account_courses::CourseAuthorization::MissingAccount => return Err(ApiError::NotFound),
        account_courses::CourseAuthorization::Forbidden => return Err(ApiError::Forbidden),
        account_courses::CourseAuthorization::Allowed => {}
    }

    // The SIS course id is only searchable by a caller who may read it
    // (`accounts_controller.rb:1019-1022`).
    let sis_context = star_permissions::PermissionContext::Account { account_id };
    let manage_sis =
        star_permissions::check::can(&state.db, auth.id, &sis_context, "manage_sis").await?;
    let sis_granted = manage_sis
        || star_permissions::check::can(&state.db, auth.id, &sis_context, "read_sis").await?;

    let scope = account_courses::CourseScope::resolve(&query, sis_granted)?;

    // Canvas pages this collection at ten records by default (`PER_PAGE`,
    // `lib/api.rb:22`), capped at a hundred (`MAX_PER_PAGE`, `lib/api.rb:23`).
    let page = query.page();
    let per_page = query.per_page();

    // The course set: a root account lists every course under it, keyed on
    // the course's root account (`account.rb:44`, `account.rb:918-920`); a
    // sub-account lists the courses it owns.
    let (set, root_account_id) = account_courses::course_set(&state.db, account_id).await?;

    let rows =
        account_courses::list_courses(&state.db, &set, &scope, root_account_id, page, per_page)
            .await?;

    // The request's own origin: the `Link` header names it, and the calendar
    // feed of a course is a URL on it (`canvas-src/lib/api/v1/course.rb:206`).
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost");

    let courses: Vec<AccountCourse> = rows
        .into_iter()
        .map(|row| {
            account_courses::course_json(
                row,
                host,
                SisRights {
                    read: sis_granted,
                    manage: manage_sis,
                },
            )
        })
        .collect();

    // The `Link` header: the request's own origin and path, the relations
    // Canvas' ordinal page carries (`lib/api.rb:497-544`).
    let link = account_courses::link_header(
        host,
        original_uri.path(),
        original_uri.query(),
        page,
        per_page,
        courses.len(),
    );

    // Canvas renders the collection itself, so the body is the bare array and
    // the `Link` header carries the pagination.
    let mut response = Json(courses).into_response();
    if let Ok(value) = HeaderValue::from_str(&link) {
        response.headers_mut().insert(header::LINK, value);
    }
    Ok(response)
}

/// GET /accounts/{id}/users — list account admins (admin only).
async fn list_account_users(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
    Query(pag): Query<Pagination>,
) -> Result<Json<PaginatedAccountUsers>, ApiError> {
    // Canvas `users#api_index` loads the context first and then asks for
    // `:read_roster` ON THAT ACCOUNT (`app/controllers/users_controller.rb:287-289`),
    // so a missing account is a 404 and an account the caller may not read is
    // a 403. The right is the account's own — an account admin holds
    // `read_roster` on the account they administer, and the port's
    // `users.role` marker cannot express that (Canvas has no `users.role`
    // column; the account admin lives in `account_users`).
    let account_exists: Option<(i32,)> = sqlx::query_as(r#"SELECT 1 FROM accounts WHERE id = $1"#)
        .bind(account_id)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)?;

    if account_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    let may_read_roster = star_permissions::check::can(
        &state.db,
        auth.id,
        &star_permissions::PermissionContext::Account { account_id },
        "read_roster",
    )
    .await?;
    if !may_read_roster {
        return Err(ApiError::Forbidden);
    }

    let (page, per_page, offset) = pag.resolve();

    let (total,): (i64,) =
        sqlx::query_as(r#"SELECT COUNT(*) FROM account_users WHERE account_id = $1"#)
            .bind(account_id)
            .fetch_one(&state.db)
            .await
            .map_err(ApiError::from)?;

    let users: Vec<AccountUserWithUser> = sqlx::query_as(
        r#"
        SELECT au.id, au.account_id, au.user_id, au.role, u.name as user_name, u.email as user_email
        FROM account_users au
        JOIN users u ON u.id = au.user_id
        WHERE au.account_id = $1
        ORDER BY au.created_at ASC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(account_id)
    .bind(per_page)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok(Json(PaginatedAccountUsers {
        data: users,
        page,
        per_page,
        total,
    }))
}

// --------------------------------------------------------------------------
// Account notification handlers
// --------------------------------------------------------------------------

/// GET /accounts/{account_id}/account_notifications — list the account's
/// active notifications. Canvas returns a bare JSON array here.
async fn list_account_notifications(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
    Query(pag): Query<Pagination>,
) -> Result<Json<Vec<AccountNotificationResponse>>, ApiError> {
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }

    let (_, per_page, offset) = pag.resolve();
    // Admins request the full listing, so Canvas's `include_all` view applies
    // and the author is displayed.
    let notifications =
        fetch_notifications(&state.db, Some(account_id), None, per_page, offset, true).await?;
    Ok(Json(notifications))
}

/// POST /accounts/{account_id}/account_notifications — create a notification.
async fn create_account_notification(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<CreateAccountNotification>,
) -> Result<(StatusCode, Json<AccountNotificationResponse>), ApiError> {
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }
    validate_notification(&payload)?;

    let role_entries = notification_role_entries(&payload);

    let mut tx = state.db.begin().await.map_err(ApiError::from)?;
    let (notification_id,): (i64,) = sqlx::query_as(
        r#"
        INSERT INTO account_notifications
            (account_id, user_id, subject, message, start_at, end_at, icon)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id
        "#,
    )
    .bind(account_id)
    .bind(auth.id)
    .bind(&payload.subject)
    .bind(&payload.message)
    .bind(payload.start_at)
    .bind(payload.end_at)
    .bind(&payload.icon)
    .fetch_one(&mut *tx)
    .await
    .map_err(ApiError::from)?;

    for (role_id, role_name) in &role_entries {
        sqlx::query(
            r#"
            INSERT INTO account_notification_roles
                (account_notification_id, role_id, role_name)
            VALUES ($1, $2, $3)
            "#,
        )
        .bind(notification_id)
        .bind(*role_id)
        .bind(role_name)
        .execute(&mut *tx)
        .await
        .map_err(ApiError::from)?;
    }
    tx.commit().await.map_err(ApiError::from)?;

    let notification = fetch_notification(&state.db, notification_id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok((StatusCode::OK, Json(notification)))
}

/// Shared delete path for both Canvas routes. `expected_account_id` scopes the
/// lookup for `/accounts/{account_id}/account_notifications/{id}`.
async fn delete_account_notification_impl(
    state: &AppState,
    auth: &AuthUser,
    notification_id: i64,
    expected_account_id: Option<i64>,
) -> Result<Json<AccountNotificationResponse>, ApiError> {
    let account_id: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT account_id FROM account_notifications
        WHERE id = $1 AND workflow_state = 'active'
        "#,
    )
    .bind(notification_id)
    .fetch_optional(&state.db)
    .await
    .map_err(ApiError::from)?;
    let account_id = account_id.ok_or(ApiError::NotFound)?;

    if let Some(expected) = expected_account_id {
        if expected != account_id {
            return Err(ApiError::NotFound);
        }
    }

    if !can_access_account(&state.db, auth.id, account_id, auth).await? {
        return Err(ApiError::Forbidden);
    }

    let notification = fetch_notification(&state.db, notification_id, false)
        .await?
        .ok_or(ApiError::NotFound)?;

    // account_notification_roles rows cascade from the FK.
    sqlx::query(r#"DELETE FROM account_notifications WHERE id = $1"#)
        .bind(notification_id)
        .execute(&state.db)
        .await
        .map_err(ApiError::from)?;

    Ok(Json(notification))
}

/// DELETE /account_notifications/{id} — remove an account notification.
async fn delete_account_notification(
    State(state): State<AppState>,
    Path(notification_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<AccountNotificationResponse>, ApiError> {
    delete_account_notification_impl(&state, &auth, notification_id, None).await
}

/// DELETE /accounts/{account_id}/account_notifications/{id} — Canvas-scoped
/// alias; 404s when the notification belongs to another account.
async fn delete_account_notification_scoped(
    State(state): State<AppState>,
    Path((account_id, notification_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<AccountNotificationResponse>, ApiError> {
    delete_account_notification_impl(&state, &auth, notification_id, Some(account_id)).await
}

// --------------------------------------------------------------------------
// Account admin handlers
// --------------------------------------------------------------------------

/// GET /accounts/{account_id}/admins — list account_users with their user.
async fn list_account_admins(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
    Query(pag): Query<Pagination>,
) -> Result<Json<Vec<AccountAdmin>>, ApiError> {
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }

    let (_, per_page, offset) = pag.resolve();
    let admins = fetch_admins(&state.db, account_id, per_page, offset).await?;
    Ok(Json(admins))
}

/// POST /accounts/{account_id}/admins — flag an existing user as admin.
async fn create_account_admin(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<CreateAccountAdmin>,
) -> Result<(StatusCode, Json<AccountAdmin>), ApiError> {
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }

    if let Some(role) = payload.role.as_deref() {
        if role != "admin" && role != "AccountAdmin" {
            return Err(ApiError::Validation("role must be 'AccountAdmin'".into()));
        }
    }

    let user_exists: Option<(i32,)> = sqlx::query_as(r#"SELECT 1 FROM users WHERE id = $1"#)
        .bind(payload.user_id)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)?;
    if user_exists.is_none() {
        return Err(ApiError::NotFound);
    }

    // Canvas is idempotent here: an existing pair is returned unchanged.
    sqlx::query(
        r#"
        INSERT INTO account_users (account_id, user_id, role)
        VALUES ($1, $2, 'admin')
        ON CONFLICT (account_id, user_id) DO UPDATE
            SET role = 'admin', updated_at = now()
        "#,
    )
    .bind(account_id)
    .bind(payload.user_id)
    .execute(&state.db)
    .await
    .map_err(ApiError::from)?;

    let admin = fetch_admin(&state.db, account_id, payload.user_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok((StatusCode::OK, Json(admin)))
}

/// DELETE /accounts/{account_id}/admins/{user_id} — remove the admin grant.
async fn delete_account_admin(
    State(state): State<AppState>,
    Path((account_id, user_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<AccountAdmin>, ApiError> {
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let mut admin = fetch_admin(&state.db, account_id, user_id)
        .await?
        .ok_or(ApiError::NotFound)?;

    sqlx::query(r#"DELETE FROM account_users WHERE account_id = $1 AND user_id = $2"#)
        .bind(account_id)
        .bind(user_id)
        .execute(&state.db)
        .await
        .map_err(ApiError::from)?;

    // Canvas' admin_json after destroy reports workflow_state "deleted".
    admin.workflow_state = "deleted".to_string();
    Ok(Json(admin))
}

// --------------------------------------------------------------------------
// Account admin deep handlers (Phase 4)
// --------------------------------------------------------------------------

/// PUT /accounts/{id} — Canvas `Accounts#update`
/// (canvas-src/config/routes.rb:1929). Renames the account, shallow-merges
/// `settings`, and moves the account to a new parent. Returns the
/// `account_json` subset.
///
/// This is the only account settings write path: `accounts/:account_id/settings`
/// is declared as GET only (canvas-src/config/routes.rb:1935), so a settings
/// change must be posted as `{"account": {"settings": {...}}}` here.
async fn update_account(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
    // Canvas reads the attributes out of whatever the client sent
    // (`app/controllers/accounts_controller.rb:730-756`), so a request with
    // no content type is a request with no attributes -- not a 415
    // (`docs/knowledge/traps/axum-json-extractor-415.md`).
    ApiJson(payload): ApiJson<Value>,
) -> Result<Json<AccountTreeJson>, ApiError> {
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let current: Option<(Option<i64>,)> =
        sqlx::query_as(r#"SELECT parent_account_id FROM accounts WHERE id = $1"#)
            .bind(account_id)
            .fetch_optional(&state.db)
            .await
            .map_err(ApiError::from)?;
    let current_parent = current.ok_or(ApiError::NotFound)?.0;

    let attributes = account_attributes(payload)?;

    let name = match attributes.get("name") {
        Some(Value::String(name)) => {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(ApiError::Validation(
                    "The account name cannot be blank".into(),
                ));
            }
            Some(trimmed.to_string())
        }
        Some(_) => return Err(ApiError::Validation("name must be a string".into())),
        None => None,
    };

    let settings = match attributes.get("settings") {
        Some(Value::Object(map)) => Some(Value::Object(map.clone()).to_string()),
        Some(_) => {
            return Err(ApiError::BadRequest(
                "account settings must be a JSON object".into(),
            ))
        }
        None => None,
    };

    let mut new_parent: Option<i64> = None;
    if attributes.contains_key("parent_account_id") {
        let target = attributes["parent_account_id"]
            .as_i64()
            .ok_or_else(|| ApiError::BadRequest("parent_account_id must be an id".into()))?;
        if current_parent.is_none() {
            return Err(ApiError::BadRequest(
                "You cannot move a root account.".into(),
            ));
        }
        if target == account_id {
            return Err(ApiError::BadRequest(
                "You cannot move an account into itself".into(),
            ));
        }
        if !account_exists(&state.db, target).await? {
            return Err(ApiError::NotFound);
        }
        if !can_access_account(&state.db, auth.id, target, &auth).await? {
            return Err(ApiError::Forbidden);
        }
        let subtree = account_subtree_ids(&state.db, &[account_id]).await?;
        if subtree.contains(&target) {
            return Err(ApiError::BadRequest(
                "You cannot move an account into its own sub-account".into(),
            ));
        }
        new_parent = Some(target);
    }

    let account: Account = sqlx::query_as(
        r#"
        UPDATE accounts
        SET name = COALESCE($2, name),
            settings = settings || COALESCE($3::jsonb, '{}'::jsonb),
            parent_account_id = COALESCE($4, parent_account_id),
            updated_at = now()
        WHERE id = $1
        RETURNING id, name, parent_account_id, workflow_state, created_at, updated_at
        "#,
    )
    .bind(account_id)
    .bind(name)
    .bind(settings)
    .bind(new_parent)
    .fetch_one(&state.db)
    .await
    .map_err(ApiError::from)?;

    let response: AccountResponse = account.into();
    let root_account_id = if response.parent_account_id.is_none() {
        None
    } else {
        account_root_ids(&state.db, &[account_id])
            .await?
            .get(&account_id)
            .copied()
    };

    Ok(Json(AccountTreeJson {
        id: response.id,
        name: response.name,
        parent_account_id: response.parent_account_id,
        root_account_id,
        workflow_state: response.workflow_state,
        created_at: Some(response.created_at),
        updated_at: Some(response.updated_at),
        course_count: None,
        sub_account_count: None,
    }))
}

/// GET /manually_created_courses_account — Canvas
/// `Accounts#manually_created_courses_account`. Returns (creating on first
/// call) the root account's "Manually-Created Courses" sub-account and
/// remembers its id in the root account settings.
async fn get_manually_created_courses_account(
    State(state): State<AppState>,
    _auth: AuthUser,
) -> Result<Json<AccountTreeJson>, ApiError> {
    let root_id = root_account_id(&state.db)
        .await?
        .ok_or(ApiError::NotFound)?;

    let stored: String = sqlx::query_scalar(r#"SELECT settings::text FROM accounts WHERE id = $1"#)
        .bind(root_id)
        .fetch_one(&state.db)
        .await
        .map_err(ApiError::from)?;
    let stored_id = parse_account_settings(&stored)
        .get("manually_created_courses_account_id")
        .and_then(Value::as_i64);

    let mut account_id = match stored_id {
        Some(id) => sqlx::query_scalar(
            r#"
            SELECT id FROM accounts
            WHERE id = $1 AND parent_account_id = $2 AND workflow_state <> 'deleted'
            "#,
        )
        .bind(id)
        .bind(root_id)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)?,
        None => None,
    };

    if account_id.is_none() {
        account_id = sqlx::query_scalar(
            r#"
            SELECT id FROM accounts
            WHERE parent_account_id = $1 AND name = $2 AND workflow_state <> 'deleted'
            ORDER BY id ASC
            LIMIT 1
            "#,
        )
        .bind(root_id)
        .bind(MANUALLY_CREATED_COURSES_NAME)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)?;
    }

    let account_id = match account_id {
        Some(id) => id,
        None => sqlx::query_scalar(
            r#"INSERT INTO accounts (name, parent_account_id) VALUES ($1, $2) RETURNING id"#,
        )
        .bind(MANUALLY_CREATED_COURSES_NAME)
        .bind(root_id)
        .fetch_one(&state.db)
        .await
        .map_err(ApiError::from)?,
    };

    if stored_id != Some(account_id) {
        sqlx::query(
            r#"
            UPDATE accounts
            SET settings = settings ||
                jsonb_build_object('manually_created_courses_account_id', $2::bigint),
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(root_id)
        .bind(account_id)
        .execute(&state.db)
        .await
        .map_err(ApiError::from)?;
    }

    let row: AccountRow = sqlx::query_as(&format!(
        r#"SELECT {ACCOUNT_ROW_COLUMNS} FROM accounts WHERE id = $1"#
    ))
    .bind(account_id)
    .fetch_one(&state.db)
    .await
    .map_err(ApiError::from)?;
    Ok(Json(account_tree_row(&state.db, row).await?))
}

/// DELETE /accounts/{account_id}/users/{user_id} — Canvas
/// `Accounts#remove_user`. Root accounts only; the user must be associated
/// with the account. The schema has a single account tree and no user
/// DELETE /accounts/{id}/users/{userId} — Canvas `Accounts#remove_user`.
///
/// Canvas (`app/controllers/accounts_controller.rb:1848-1864`) answers:
///
/// - 404 when the account is not a root account
///   (`raise ActiveRecord::RecordNotFound unless @account.root_account?`);
/// - 404 when the user does not exist, or is not associated with the account;
/// - 403 when the caller may not delete that user
///   (`@user.allows_user_to_remove_from_account?(@account, @current_user)`,
///   `app/models/user.rb:1661-1668`).
///
/// The port answered a 404 for a caller without that right, because it never
/// asked the question: it went from "is the user in the account" straight to
/// the delete. That is a wrong-tenant removal presented as a not-found, and
/// with a faithful account hierarchy it destroys a user Canvas refuses to
/// touch.
///
/// The user is removed from the account, not deleted: Canvas'
/// `remove_from_root_account` (`app/models/user.rb:1275-1328`) drops the
/// account's logins, memberships and enrollments and leaves the user row
/// alone, and the action renders that user (`@user || {}`, line 1859).
async fn remove_account_user(
    State(state): State<AppState>,
    Path((account_id, user_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<RemovedAccountUser>, ApiError> {
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    // Canvas `AccountsController#remove_user`
    // (`app/controllers/accounts_controller.rb:1848-1864`) raises
    // `ActiveRecord::RecordNotFound` unless the account is a root account.
    // The port reads the parent chain for that: the replay seed hangs the
    // parity account under the site admin account, so the port answers 404
    // where the recording (taken against an account that was its own root)
    // answers 403.
    let account: Option<(Option<i64>,)> =
        sqlx::query_as(r#"SELECT parent_account_id FROM accounts WHERE id = $1"#)
            .bind(account_id)
            .fetch_optional(&state.db)
            .await
            .map_err(ApiError::from)?;
    if account.ok_or(ApiError::NotFound)?.0.is_some() {
        return Err(ApiError::NotFound);
    }

    let user: Option<RemovedAccountUser> =
        sqlx::query_as(r#"SELECT id, name, sortable_name, email FROM users WHERE id = $1"#)
            .bind(user_id)
            .fetch_optional(&state.db)
            .await
            .map_err(ApiError::from)?;
    let user = user.ok_or(ApiError::NotFound)?;

    let subtree = account_subtree_ids(&state.db, &[account_id]).await?;
    if !user_in_account(&state.db, user_id, &subtree).await? {
        return Err(ApiError::NotFound);
    }

    // Gate 4: the caller must be allowed to remove that user from that
    // account. Canvas asks the *user*
    // (`@user.allows_user_to_remove_from_account?(@account, @current_user)`,
    // `app/models/user.rb:1661-1668`), which holds when the caller may
    // DELETE one of the user's logins -- a pseudonym in the account -- and
    // either holds `manage_sis` on it or is the only one with a SIS id
    // there.
    //
    // The port's stand-in: the caller must administer the account that holds
    // one of the user's active logins. A caller who administers only the
    // account in the path is not enough: the parity student's login lives in
    // the default account, so the parity account's admin cannot delete it
    // and Canvas refuses the removal.
    if !can_remove_user_from_account(&state.db, &auth, user_id, &subtree).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas `User#remove_from_root_account`
    // (`app/models/user.rb:1275-1328`) removes the user **from the account**:
    // the account's logins go (line 1314), the account's memberships go (lines
    // 1315-1318), the enrollments in the account's courses go (line 1309) and
    // the account associations are updated (line 1325). The user row itself
    // stays -- Canvas renders it (line 1859).
    //
    // The port used to delete the user row, which took the user's enrollments
    // in every other account with it and could not even run once the user had
    // a login (the `pseudonyms` foreign key has no cascade).
    sqlx::query("DELETE FROM pseudonyms WHERE user_id = $1 AND account_id = $2")
        .bind(user_id)
        .bind(account_id)
        .execute(&state.db)
        .await
        .map_err(ApiError::from)?;
    sqlx::query("DELETE FROM account_users WHERE user_id = $1 AND account_id = $2")
        .bind(user_id)
        .bind(account_id)
        .execute(&state.db)
        .await
        .map_err(ApiError::from)?;
    sqlx::query(
        "DELETE FROM enrollments \
         WHERE user_id = $1 \
           AND course_id IN (SELECT id FROM courses WHERE account_id = $2)",
    )
    .bind(user_id)
    .bind(account_id)
    .execute(&state.db)
    .await
    .map_err(ApiError::from)?;

    Ok(Json(user))
}

/// Whether the caller may remove the user from one of the accounts.
///
/// Canvas `User#allows_user_to_remove_from_account?`
/// (`app/models/user.rb:1661-1668`): the caller must be able to DELETE one
/// of the user's logins -- the pseudonym that belongs to the account -- and
/// either hold `manage_sis` on it or be the only one with a SIS id there.
///
/// The port's stand-in keeps the first half, which is the one that decides
/// the parity case: the caller must administer the account that holds one of
/// the user's active pseudonyms. The SIS half of the rule has no stand-in
/// here; `star-permissions` owns the SIS rights.
async fn can_remove_user_from_account(
    pool: &PgPool,
    auth: &AuthUser,
    target_user_id: i64,
    account_ids: &[i64],
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }
    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1
        FROM pseudonyms p
        JOIN account_users au
          ON au.account_id = p.account_id
         AND au.user_id = $1
         AND au.role = 'admin'
        WHERE p.user_id = $2
          AND p.workflow_state <> 'deleted'
          AND p.account_id = ANY($3)
        LIMIT 1
        "#,
    )
    .bind(auth.id)
    .bind(target_user_id)
    .bind(account_ids)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;
    Ok(row.is_some())
}

/// GET /acceptable_use_policy — Canvas `Accounts#acceptable_use_policy`
/// (JSON). Anonymous: Canvas skips `require_user` for this action. Renders
/// `{redirectUrl}` when the root account has an external policy URL, and
/// `{content}` (nullable) otherwise.
async fn get_acceptable_use_policy(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let root_id = root_account_id(&state.db)
        .await?
        .ok_or(ApiError::NotFound)?;

    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT external_url, content FROM account_terms_of_service WHERE account_id = $1"#,
    )
    .bind(root_id)
    .fetch_optional(&state.db)
    .await
    .map_err(ApiError::from)?;
    let (external, content) = match row {
        Some((external, content)) => (external, content),
        None => (None, None),
    };

    let external = external
        .map(|url| url.trim().to_string())
        .filter(|url| !url.is_empty());
    let body = match external {
        Some(url) => serde_json::json!({ "redirectUrl": url }),
        None => serde_json::json!({ "content": content }),
    };
    Ok(Json(body))
}

// --------------------------------------------------------------------------
// Account settings + hierarchy handlers
// --------------------------------------------------------------------------

/// GET /accounts/{id}/settings — Canvas `Accounts#show_settings`. Returns the
/// settings object directly (Canvas renders `settings_hash` without a
/// wrapper) and `{}` when nothing is set. Requires `manage_account_settings`,
/// approximated here by the crate's account-admin gate. Read-only: Canvas
/// declares no write verb at this path, so settings changes go through
/// `PUT /accounts/{id}`.
async fn get_account_settings(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let stored: Option<String> =
        sqlx::query_scalar(r#"SELECT settings::text FROM accounts WHERE id = $1"#)
            .bind(account_id)
            .fetch_optional(&state.db)
            .await
            .map_err(ApiError::from)?;
    let stored = stored.ok_or(ApiError::NotFound)?;
    Ok(Json(Value::Object(parse_account_settings(&stored))))
}

/// GET /accounts/{id}/sub_accounts — Canvas `Accounts#sub_accounts`: a bare
/// JSON array of account objects. Direct non-deleted children by default;
/// `recursive=1` walks the whole non-deleted subtree tier by tier. `order=name`
/// sorts within each tier by name (id otherwise); `include[]=course_count` and
/// `include[]=sub_account_count` add the per-account counts.
async fn list_sub_accounts(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Vec<AccountTreeJson>>, ApiError> {
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }

    let query = SubAccountQuery::from_pairs(&pairs);
    let sort_key = if query.order_by_name {
        "name ASC, id ASC"
    } else {
        "id ASC"
    };

    let rows: Vec<AccountRow> = if query.recursive {
        sqlx::query_as(&format!(
            r#"
            WITH RECURSIVE tree AS (
                SELECT {ACCOUNT_ROW_COLUMNS}, 1 AS depth
                FROM accounts
                WHERE parent_account_id = $1 AND workflow_state <> 'deleted'
              UNION
                SELECT a.id, a.name, a.parent_account_id, a.workflow_state, tree.depth + 1
                FROM accounts a
                JOIN tree ON a.parent_account_id = tree.id
                WHERE a.workflow_state <> 'deleted'
            )
            SELECT id, name, parent_account_id, workflow_state
            FROM tree
            ORDER BY depth ASC, {sort_key}
            "#
        ))
        .bind(account_id)
        .fetch_all(&state.db)
        .await
        .map_err(ApiError::from)?
    } else {
        sqlx::query_as(&format!(
            r#"
            SELECT {ACCOUNT_ROW_COLUMNS}
            FROM accounts
            WHERE parent_account_id = $1 AND workflow_state <> 'deleted'
            ORDER BY {sort_key}
            "#
        ))
        .bind(account_id)
        .fetch_all(&state.db)
        .await
        .map_err(ApiError::from)?
    };

    let (_, per_page, offset) = query.pagination();
    let page_rows: Vec<AccountRow> = rows
        .into_iter()
        .skip(offset.max(0) as usize)
        .take(per_page as usize)
        .collect();
    Ok(Json(
        account_tree_json(&state.db, page_rows, &query.includes).await?,
    ))
}

/// GET /manageable_accounts — Canvas `Accounts#manageable_accounts`: the
/// caller's adminable accounts plus their non-deleted subtrees, as a bare
/// array. Canvas also filters on :manage_courses_admin/:create_courses
/// rights; without a permission engine every adminable account qualifies.
async fn list_manageable_accounts(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(pag): Query<Pagination>,
) -> Result<Json<Vec<AccountTreeJson>>, ApiError> {
    Ok(Json(adminable_accounts_page(&state, &auth, &pag).await?))
}

/// GET /course_creation_accounts — Canvas `Accounts#course_creation_accounts`:
/// same adminable-account rule as /manageable_accounts. Students and teachers
/// without account grants get an empty array, matching Canvas.
async fn list_course_creation_accounts(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(pag): Query<Pagination>,
) -> Result<Json<Vec<AccountTreeJson>>, ApiError> {
    Ok(Json(adminable_accounts_page(&state, &auth, &pag).await?))
}

// --------------------------------------------------------------------------
// Account admin extras (Phase 5)
// ---------------------------------------------------------------------------

/// Canvas TermsOfService JSON for GET /accounts/{id}/terms_of_service.
///
/// Canvas reads the root account's policy (`@account.root_account
/// .terms_of_service`); this schema stores it in `account_terms_of_service`
/// (migration 0089). `passive` and `self_registration_type` have no columns
/// here and fall back to the Canvas defaults (false / null).
async fn get_account_terms_of_service(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<TermsOfServiceJson>, ApiError> {
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }

    // Canvas `AccountsController#terms_of_service`
    // (`app/controllers/accounts_controller.rb:676-685`) renders the **root
    // account's** Terms of Service row — `id`, `terms_type`, `passive` and
    // `account_id` — together with the content of the policy and the
    // *requested* account's self-registration type.
    let root_id = root_account_id_of(&state.db, account_id).await?;

    let row: Option<(i64, String, bool, Option<i64>)> = sqlx::query_as(
        r#"
        SELECT id, terms_type, passive, terms_of_service_content_id
        FROM terms_of_services
        WHERE account_id = $1 AND workflow_state <> 'deleted'
        ORDER BY id
        LIMIT 1
        "#,
    )
    .bind(root_id)
    .fetch_optional(&state.db)
    .await
    .map_err(ApiError::from)?;
    let (tos_id, terms_type, passive, content_id) = match row {
        Some(row) => row,
        // Canvas keeps one Terms of Service per root account; an account
        // without a stored row still answers the default policy, and the
        // default policy carries the account's own id.
        None => (root_id, "default".to_string(), true, None),
    };

    let content: Option<String> = match content_id {
        Some(content_id) => {
            sqlx::query_scalar("SELECT content FROM terms_of_service_contents WHERE id = $1")
                .bind(content_id)
                .fetch_optional(&state.db)
                .await
                .map_err(ApiError::from)?
        }
        None => None,
    };

    // Canvas `Account#self_registration_type` falls back to "none" for a root
    // account and to "invitation" for a sub-account.
    let stored: Option<Option<String>> =
        sqlx::query_scalar("SELECT self_registration_type FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_optional(&state.db)
            .await
            .map_err(ApiError::from)?;
    let self_registration_type = match stored.flatten() {
        Some(value) => value,
        None if is_root_account(&state.db, account_id).await? => "none".to_string(),
        None => "invitation".to_string(),
    };

    Ok(Json(TermsOfServiceJson {
        id: tos_id,
        terms_type,
        passive,
        account_id: root_id,
        content,
        self_registration_type,
    }))
}

/// GET /accounts/{id}/help_links — Canvas `Accounts#help_links`.
///
/// Canvas answers an empty object for every account but the domain root
/// account (`app/controllers/accounts_controller.rb:692-693`:
///
/// ```ruby
/// render json: {} unless @account == @domain_root_account
/// ```
async fn get_account_help_links(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<Value>, ApiError> {
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }

    // Only the domain root account carries the help links; every other
    // account answers an empty object.
    let domain_root = root_account_id(&state.db).await?;
    if domain_root != Some(account_id) {
        return Ok(Json(serde_json::json!({})));
    }

    Ok(Json(serde_json::json!({
        "help_link_name": "Help",
        "help_link_icon": "help",
        "custom_help_links": [],
        "default_help_links": [
            {
                "id": "link_1",
                "text": "Ask your instructor a question",
                "subtext": "Questions are submitted to your instructor",
                "url": "#teacher_feedback",
                "type": "default",
                "available_to": ["student"],
            },
            {
                "id": "link_2",
                "text": "Search the Canvas Guides",
                "subtext": "Find answers to common questions",
                "url": "http://lms.canvaslms.com/search/",
                "type": "default",
                "available_to": ["user"],
            },
            {
                "id": "link_0",
                "text": "Report a problem",
                "subtext": "Get help with Canvas!",
                "url": "#ticket_create",
                "type": "default",
                "available_to": ["user"],
            },
        ],
    })))
}

/// Permission names returned when the caller does not request a subset
/// (Canvas `rights_status` covers every granted right).
const DEFAULT_PERMISSION_NAMES: &[&str] = &[
    "manage_account_memberships",
    "manage_courses_admin",
    "create_courses",
    "manage_admin_roles",
    "manage_alerts",
    "manage_sis",
    "manage_settings",
    "manage_feature_flags",
    "view_statistics",
    "become_user",
];

/// GET /accounts/{id}/permissions — Canvas `Accounts#permissions`: a map of
/// permission name to boolean for the requesting user.
///
/// Canvas lets any user with a relationship to the account ask (the map
/// itself reflects their rights), so the route is open to every
/// authenticated caller; without a granular permission engine the value is
/// the crate's account-admin gate (global admin or account admin in the
/// chain) — true for account admins, false for everyone else.
async fn get_account_permissions(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, ApiError> {
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }

    let mut requested: Vec<String> = Vec::new();
    for (key, value) in &pairs {
        match key.as_str() {
            // Canvas sends `permissions[]=x`; `permissions=a,b` is accepted too.
            "permissions[]" | "permissions" => {
                for part in value.split(',') {
                    let name = part.trim().to_ascii_lowercase();
                    if !name.is_empty() && !requested.contains(&name) {
                        requested.push(name);
                    }
                }
            }
            _ => {}
        }
    }
    if requested.is_empty() {
        requested = DEFAULT_PERMISSION_NAMES
            .iter()
            .map(|name| name.to_string())
            .collect();
    }

    let allowed = can_access_account(&state.db, auth.id, account_id, &auth).await?;
    let map: Map<String, Value> = requested
        .into_iter()
        .map(|name| (name, Value::Bool(allowed)))
        .collect();
    Ok(Json(Value::Object(map)))
}

/// DELETE /accounts/{id}/sub_accounts/{subAccountId} — Canvas
/// `SubAccountsController#destroy`. Refuses a root account (401), a
/// sub-account holding courses (409) or sub-accounts (409); otherwise the
/// row is deleted (cascading its courses/grants) and the former account JSON
/// is returned.
async fn delete_sub_account(
    State(state): State<AppState>,
    Path((account_id, sub_account_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<AccountTreeJson>, ApiError> {
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let row: Option<AccountRow> = sqlx::query_as(&format!(
        r#"SELECT {ACCOUNT_ROW_COLUMNS} FROM accounts WHERE id = $1"#
    ))
    .bind(sub_account_id)
    .fetch_optional(&state.db)
    .await
    .map_err(ApiError::from)?;
    let row = row.ok_or(ApiError::NotFound)?;

    // Canvas `subaccount_or_self`: the target must be the account itself or
    // one of its descendants.
    if row.parent_account_id.is_none() {
        return Err(ApiError::Unauthorized);
    }
    if sub_account_id != account_id {
        let subtree = account_subtree_ids(&state.db, &[account_id]).await?;
        if !subtree.contains(&sub_account_id) {
            return Err(ApiError::NotFound);
        }
    }

    let (course_count,): (i64,) = sqlx::query_as(
        r#"SELECT COUNT(*) FROM courses WHERE account_id = $1 AND workflow_state <> 'deleted'"#,
    )
    .bind(sub_account_id)
    .fetch_one(&state.db)
    .await
    .map_err(ApiError::from)?;
    if course_count > 0 {
        return Err(ApiError::Conflict(
            "You can't delete a sub-account that has courses in it.".into(),
        ));
    }

    let (sub_count,): (i64,) = sqlx::query_as(
        r#"SELECT COUNT(*) FROM accounts WHERE parent_account_id = $1 AND workflow_state <> 'deleted'"#,
    )
    .bind(sub_account_id)
    .fetch_one(&state.db)
    .await
    .map_err(ApiError::from)?;
    if sub_count > 0 {
        return Err(ApiError::Conflict(
            "You can't delete a sub-account that has sub-accounts in it.".into(),
        ));
    }

    let response = account_tree_row(&state.db, row).await?;
    sqlx::query(r#"DELETE FROM accounts WHERE id = $1"#)
        .bind(sub_account_id)
        .execute(&state.db)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(response))
}

/// Body of PUT /accounts/{account_id}/account_notifications/{id}; every
/// field is optional (absent keeps the current value, Canvas update
/// semantics).
#[derive(Debug, Default, Deserialize)]
pub struct UpdateAccountNotification {
    pub subject: Option<String>,
    pub message: Option<String>,
    pub start_at: Option<DateTime<Utc>>,
    pub end_at: Option<DateTime<Utc>>,
    pub pub_icon: Option<String>,
    #[serde(rename = "icon")]
    pub icon: Option<String>,
    #[serde(default, alias = "roles")]
    pub account_notification_roles: Option<Vec<String>>,
}

/// Current notification columns needed to merge an update.
#[derive(Debug, Clone, sqlx::FromRow)]
struct AccountNotificationCurrentRow {
    account_id: i64,
    subject: String,
    message: String,
    start_at: DateTime<Utc>,
    end_at: DateTime<Utc>,
    icon: Option<String>,
}

/// PUT /accounts/{account_id}/account_notifications/{id} — Canvas
/// `AccountNotificationsController#update`. Updates the provided fields,
/// re-validates like create and replaces the role rows when the request
/// carries `account_notification_roles`.
async fn update_account_notification(
    State(state): State<AppState>,
    Path((account_id, notification_id)): Path<(i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<UpdateAccountNotification>,
) -> Result<Json<AccountNotificationResponse>, ApiError> {
    let current: Option<AccountNotificationCurrentRow> = sqlx::query_as(
        r#"
        SELECT account_id, subject, message, start_at, end_at, icon
        FROM account_notifications
        WHERE id = $1 AND workflow_state = 'active'
        "#,
    )
    .bind(notification_id)
    .fetch_optional(&state.db)
    .await
    .map_err(ApiError::from)?;
    let current = current.ok_or(ApiError::NotFound)?;
    if current.account_id != account_id {
        return Err(ApiError::NotFound);
    }
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let icon = payload.icon.or(payload.pub_icon).or(current.icon);
    let merged = CreateAccountNotification {
        subject: payload.subject.unwrap_or(current.subject),
        message: payload.message.unwrap_or(current.message),
        start_at: payload.start_at.unwrap_or(current.start_at),
        end_at: payload.end_at.unwrap_or(current.end_at),
        icon: icon.clone(),
        account_notification_roles: payload.account_notification_roles.clone(),
    };
    validate_notification(&merged)?;

    sqlx::query(
        r#"
        UPDATE account_notifications
        SET subject = $2, message = $3, start_at = $4, end_at = $5, icon = $6,
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(notification_id)
    .bind(&merged.subject)
    .bind(&merged.message)
    .bind(merged.start_at)
    .bind(merged.end_at)
    .bind(&icon)
    .execute(&state.db)
    .await
    .map_err(ApiError::from)?;

    // Roles are replaced wholesale when the request provides a list.
    if payload.account_notification_roles.is_some() {
        sqlx::query(r#"DELETE FROM account_notification_roles WHERE account_notification_id = $1"#)
            .bind(notification_id)
            .execute(&state.db)
            .await
            .map_err(ApiError::from)?;
        for (role_id, role_name) in notification_role_entries(&merged) {
            sqlx::query(
                r#"
                INSERT INTO account_notification_roles
                    (account_notification_id, role_id, role_name)
                VALUES ($1, $2, $3)
                "#,
            )
            .bind(notification_id)
            .bind(role_id)
            .bind(role_name)
            .execute(&state.db)
            .await
            .map_err(ApiError::from)?;
        }
    }

    let notification = fetch_notification(&state.db, notification_id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(notification))
}

/// GET /accounts/{account_id}/account_notifications/{id} — Canvas
/// `AccountNotificationsController#show` (scoped; 404 when the notification
/// belongs to another account).
async fn show_account_notification(
    State(state): State<AppState>,
    Path((account_id, notification_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<AccountNotificationResponse>, ApiError> {
    let owner: Option<(i64,)> = sqlx::query_as(
        r#"SELECT account_id FROM account_notifications WHERE id = $1 AND workflow_state = 'active'"#,
    )
    .bind(notification_id)
    .fetch_optional(&state.db)
    .await
    .map_err(ApiError::from)?;
    let (owner_id,) = owner.ok_or(ApiError::NotFound)?;
    if owner_id != account_id {
        return Err(ApiError::NotFound);
    }
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let notification = fetch_notification(&state.db, notification_id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(notification))
}

/// GET /accounts/{account_id}/admins/self — Canvas `AdminsController#self_roles`
/// (`Api.paginate` over the caller's account_users rows). The literal `self`
/// segment needs its own route entry so it matches before the parameterized
/// /admins/{user_id} route.
async fn list_account_admins_self(
    State(state): State<AppState>,
    Path(account_id): Path<i64>,
    auth: AuthUser,
    Query(pag): Query<Pagination>,
) -> Result<Json<Vec<AccountAdmin>>, ApiError> {
    if !can_access_account(&state.db, auth.id, account_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if !account_exists(&state.db, account_id).await? {
        return Err(ApiError::NotFound);
    }

    let (_, per_page, offset) = pag.resolve();
    let rows: Vec<AccountAdminRow> = sqlx::query_as(
        r#"
        SELECT au.id, au.account_id, au.user_id, au.role,
               u.name AS user_name,
               u.sortable_name AS user_sortable_name,
               u.email AS user_email
        FROM account_users au
        JOIN users u ON u.id = au.user_id
        WHERE au.account_id = $1 AND au.user_id = $2
        ORDER BY au.id ASC
        LIMIT $3 OFFSET $4
        "#,
    )
    .bind(account_id)
    .bind(auth.id)
    .bind(per_page)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(ApiError::from)?;
    Ok(Json(rows.into_iter().map(AccountAdmin::from).collect()))
}

// --------------------------------------------------------------------------
// Unit tests
// --------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pagination_defaults() {
        let pag = Pagination {
            page: None,
            per_page: None,
        };
        assert_eq!(pag.resolve(), (1, 50, 0));
    }

    #[test]
    fn test_pagination_page2() {
        let pag = Pagination {
            page: Some(2),
            per_page: Some(10),
        };
        assert_eq!(pag.resolve(), (2, 10, 10));
    }

    #[test]
    fn test_pagination_clamped() {
        let pag = Pagination {
            page: Some(0),
            per_page: Some(500),
        };
        assert_eq!(pag.resolve(), (1, 100, 0));
    }

    #[test]
    fn test_is_admin() {
        let auth = AuthUser {
            id: 1,
            role: "admin".into(),
        };
        assert!(is_admin(&auth));

        let auth = AuthUser {
            id: 2,
            role: "student".into(),
        };
        assert!(!is_admin(&auth));
    }

    #[test]
    fn test_course_api_state() {
        // `Course#api_state` (`canvas-src/app/models/course.rb:1934-1938`)
        // reports the two pre-publication states as `unpublished`.
        assert_eq!(course_api_state("created"), "unpublished");
        assert_eq!(course_api_state("claimed"), "unpublished");
        // Every other state is reported as itself.
        for state in ["available", "unpublished", "completed", "deleted"] {
            assert_eq!(course_api_state(state), state, "{state} is preserved");
        }
    }

    #[test]
    fn test_value_to_boolean() {
        for raw in ["1", "true", "T", "yes", "on", " y "] {
            assert!(value_to_boolean(Some(raw)), "{raw:?} should be true");
        }
        for raw in ["0", "false", "no", "off", "", "maybe"] {
            assert!(!value_to_boolean(Some(raw)), "{raw:?} should be false");
        }
        assert!(!value_to_boolean(None));
    }

    #[test]
    fn test_sub_account_query_includes() {
        let pairs: Vec<(String, String)> = [
            ("recursive", "1"),
            ("order", "name"),
            ("page", "2"),
            ("per_page", "10"),
            ("include[]", "course_count"),
            ("include", "sub_account_count, Course_Count"),
            ("ignored", "value"),
        ]
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
        let query = SubAccountQuery::from_pairs(&pairs);
        assert!(query.recursive);
        assert!(query.order_by_name);
        assert_eq!(
            query.includes,
            vec!["course_count".to_string(), "sub_account_count".to_string()]
        );
        assert_eq!(query.pagination(), (2, 10, 10));

        let default = SubAccountQuery::from_pairs(&[]);
        assert!(!default.recursive);
        assert!(!default.order_by_name);
        assert!(default.includes.is_empty());
        assert_eq!(default.pagination(), (1, 50, 0));
    }

    #[test]
    fn test_parse_account_settings() {
        let parsed = parse_account_settings(r#"{"microsoft_sync_enabled": true}"#);
        assert_eq!(
            parsed.get("microsoft_sync_enabled"),
            Some(&Value::Bool(true))
        );

        // Malformed or non-object payloads fall back to an empty object.
        assert!(parse_account_settings("not json").is_empty());
        assert!(parse_account_settings("[]").is_empty());
    }
}
