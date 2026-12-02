//! The account-scoped course listing — `GET /api/v1/accounts/:id/courses`.
//!
//! Canvas serves this route from `accounts_controller.rb:805` (`courses_api`)
//! and guards it with the account's `:read_course_list` right
//! (`accounts_controller.rb:806`). Three parts of the answer are easy to get
//! wrong, and all three are reproduced here.
//!
//! **The checks run in an order.** `get_context` is a `before_action`
//! (`accounts_controller.rb:312`) and it loads the account with
//! `api_find(Account.active, params[:account_id])`
//! (`application_controller.rb:1507-1514`), so an account that does not
//! exist — or exists but is not active — is a **404** before the right is
//! looked at. The right is checked inside the action, so a caller who does
//! not hold it gets a **403** on an account that does exist. A caller who is
//! not signed in gets a **401** (`require_user`,
//! `application_controller.rb:87`; the body comes from
//! `lib/authentication_methods.rb:413-426`).
//!
//! **The course set is keyed on the root account.**
//! `Account#associated_courses` (`account.rb:918-934`) answers a root account
//! with `all_courses` (`account.rb:44` — `has_many :all_courses,
//! class_name: "Course", foreign_key: "root_account_id"`) and a sub-account
//! with the courses associated to that account. A course that belongs to a
//! sub-account is therefore listed under the **root** account's listing and
//! never under the sub-account's. `root_account?` is Canvas' own test
//! (`account.rb:854-863`): the root of the chain.
//!
//! **The pagination has no total.** Canvas pages this collection with
//! `{ total_entries: nil }` for the API (`accounts_controller.rb:1042`), so
//! Folio never counts the rows (`lib/api.rb:459-484`). The `Link` header
//! therefore carries `current`, `next`, `prev` and `first` — but never
//! `last`, unless the page was not full and Folio could work the total out
//! from the page itself (`lib/api.rb:497-544`, `folio/ordinal/page.rb`).
//!
//! The rows carry Canvas' full course field set for this route, in Canvas'
//! order — see [`crate::AccountCourse`] for the field set and its sources,
//! and [`course_json`] for the values that are derived rather than stored.
//!
//! **What `include[]` does.** Canvas reads `include[]` for the extra fields
//! it puts on the rows, and it does not use it to narrow the collection
//! (`accounts_controller.rb:1032-1036` — it only drops
//! `permissions`, `sections`, `needs_grading_count` and `total_scores` from
//! the set). The port therefore leaves the course set alone for it, and the
//! extra fields it would add are a part of the serializer slice too.
//!
//! **What is not implemented.** `starts_before` and `ends_after` join the
//! enrollment term and compare dates Canvas parses with `CanvasTime`;
//! `by_teachers[]` and `by_subaccounts[]` map their ids through
//! `Api.map_ids`, which answers a 400 for an id the caller may not see. Both
//! are left out rather than answered wrongly.

use std::collections::BTreeMap;

use sqlx::PgPool;
use star_common::ApiError;

use crate::{AccountCourse, AccountCourseRow, CourseCalendar, SisRights};

// --------------------------------------------------------------------------
// Canvas' vocabulary
// --------------------------------------------------------------------------

/// Canvas' default course states for this route (`accounts_controller.rb:811`).
pub const DEFAULT_COURSE_STATES: [&str; 4] = ["created", "claimed", "available", "completed"];

/// Canvas' `state=all` (`accounts_controller.rb:812`).
pub const ALL_COURSE_STATES: [&str; 5] =
    ["created", "claimed", "available", "completed", "deleted"];

/// Canvas' `PER_PAGE` (`lib/api.rb:22`).
pub const PER_PAGE: i64 = 10;

/// Canvas' `MAX_PER_PAGE` (`lib/api.rb:23`).
pub const MAX_PER_PAGE: i64 = 100;

/// Canvas' `Enrollment::SIS_TYPES` values (`app/models/enrollment.rb:22-28`).
pub const ENROLLMENT_TYPES: [&str; 5] = ["teacher", "ta", "designer", "student", "observer"];

/// Canvas' `Enrollment::WORKFLOW_STATES` (`app/models/enrollment.rb:29`).
pub const ENROLLMENT_WORKFLOW_STATES: [&str; 8] = [
    "active",
    "completed",
    "deleted",
    "invited",
    "pending",
    "creation_pending",
    "rejected",
    "inactive",
];

/// The query parameters Canvas leaves out of the links (`lib/api.rb:511`).
const EXCLUDED_LINK_PARAMS: [&str; 4] = ["page", "per_page", "access_token", "api_key"];

/// Canvas' `SearchTermHelper::MIN_SEARCH_TERM_LENGTH` (`lib/search_term_helper.rb:24`).
const MIN_SEARCH_TERM_LENGTH: usize = 2;

/// Canvas' `Api::MAX_ID_LENGTH` (`lib/api.rb:197-200`): the longest decimal
/// id `Api::ID_REGEX` accepts.
const MAX_ID_LENGTH: usize = 19;

// --------------------------------------------------------------------------
// The query
// --------------------------------------------------------------------------

/// The query parameters Canvas reads on this route.
///
/// The raw key/value pairs are parsed instead of a serde struct, because
/// `serde_urlencoded` rejects the repeated keys Rails accepts
/// (`enrollment_type[]=teacher&enrollment_type[]=student`).
#[derive(Debug, Default, Clone)]
pub struct AccountCourseQuery {
    /// `page` — the page number.
    pub page: Option<String>,
    /// `per_page` — the page size.
    pub per_page: Option<String>,
    /// `state` / `state[]` — the workflow states the courses may be in.
    pub states: Vec<String>,
    /// `published` — narrows the states down to the published ones.
    pub published: Option<String>,
    /// `search_term`.
    pub search_term: Option<String>,
    /// `search_by` — `teacher` searches the teachers instead of the courses.
    pub search_by: Option<String>,
    /// `enrollment_type` / `enrollment_type[]`.
    pub enrollment_types: Vec<String>,
    /// `enrollment_workflow_state` / `enrollment_workflow_state[]`.
    pub enrollment_workflow_states: Vec<String>,
    /// `enrollment_term_id`.
    pub enrollment_term_id: Option<String>,
    /// `completed`.
    pub completed: Option<String>,
    /// `public`.
    pub public: Option<String>,
    /// `homeroom`.
    pub homeroom: Option<String>,
    /// `with_enrollments`.
    pub with_enrollments: Option<String>,
    /// `hide_enrollmentless_courses`.
    pub hide_enrollmentless_courses: Option<String>,
    /// `blueprint`.
    pub blueprint: Option<String>,
    /// `blueprint_associated`.
    pub blueprint_associated: Option<String>,
    /// `sort`.
    pub sort: Option<String>,
    /// `order` — `desc` for descending, anything else for ascending.
    pub order: Option<String>,
}

impl AccountCourseQuery {
    /// Parse the raw query pairs the way Rails parses them.
    pub fn from_pairs(pairs: &[(String, String)]) -> Self {
        let mut query = AccountCourseQuery::default();
        for (key, value) in pairs {
            match key.as_str() {
                "page" => query.page = Some(value.clone()),
                "per_page" => query.per_page = Some(value.clone()),
                "state" | "state[]" => query.states.push(value.clone()),
                "published" => query.published = Some(value.clone()),
                "search_term" => query.search_term = Some(value.clone()),
                "search_by" => query.search_by = Some(value.clone()),
                "enrollment_type" | "enrollment_type[]" => {
                    query.enrollment_types.push(value.clone())
                }
                "enrollment_workflow_state" | "enrollment_workflow_state[]" => {
                    query.enrollment_workflow_states.push(value.clone());
                }
                "enrollment_term_id" => query.enrollment_term_id = Some(value.clone()),
                "completed" => query.completed = Some(value.clone()),
                "public" => query.public = Some(value.clone()),
                "homeroom" => query.homeroom = Some(value.clone()),
                "with_enrollments" => query.with_enrollments = Some(value.clone()),
                "hide_enrollmentless_courses" => {
                    query.hide_enrollmentless_courses = Some(value.clone());
                }
                "blueprint" => query.blueprint = Some(value.clone()),
                "blueprint_associated" => query.blueprint_associated = Some(value.clone()),
                "sort" => query.sort = Some(value.clone()),
                "order" => query.order = Some(value.clone()),
                _ => {}
            }
        }
        query
    }

    /// The page number Canvas asks the collection for.
    ///
    /// Canvas hands `params[:page]` to Folio, which reads it with `to_i`
    /// (`folio/ordinal/page.rb`). A page that is not a positive number is
    /// out of bounds for the collection (`folio.rb` — `out_of_bounds?`), so
    /// the port answers the first page rather than an error.
    pub fn page(&self) -> i64 {
        self.page
            .as_deref()
            .and_then(|page| page.trim().parse::<i64>().ok())
            .filter(|page| *page > 0)
            .unwrap_or(1)
    }

    /// The page size Canvas asks the collection for.
    ///
    /// `Api.per_page_for` (`lib/api.rb:399-403`) clamps the request's
    /// `per_page` into `1..=MAX_PER_PAGE`; a `per_page` that is not a number
    /// reads as `0` and is clamped up to one.
    pub fn per_page(&self) -> i64 {
        self.per_page
            .as_deref()
            .map(|value| value.trim().parse::<i64>().unwrap_or(0))
            .unwrap_or(PER_PAGE)
            .clamp(1, MAX_PER_PAGE)
    }
}

// --------------------------------------------------------------------------
// The filters
// --------------------------------------------------------------------------

/// The sort keys Canvas accepts on this route (`accounts_controller.rb:820-899`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CourseSort {
    /// The default: the course id.
    Id,
    /// `course_status` — available first, then completed, then the rest.
    CourseStatus,
    /// `course_name`.
    CourseName,
    /// `sis_course_id`.
    SisCourseId,
    /// `teacher`.
    Teacher,
    /// `account_name` / `subaccount`.
    AccountName,
    /// `term`.
    Term,
}

/// The order direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CourseOrder {
    Asc,
    Desc,
}

/// The filters Canvas resolves before it queries the courses
/// (`accounts_controller.rb:811-1031`).
#[derive(Debug, Clone)]
pub struct CourseScope {
    /// The workflow states the courses may be in.
    pub states: Vec<String>,
    /// The `search_term`.
    pub search_term: Option<String>,
    /// Whether the search looks for teachers instead of courses.
    pub search_by_teacher: bool,
    /// Whether the search may also match the SIS course id.
    ///
    /// Canvas only adds the SIS course id to the search when the account
    /// grants the caller `:read_sis` or `:manage_sis`
    /// (`accounts_controller.rb:1019-1022`).
    pub search_sis_ids: bool,
    /// The `enrollment_type[]` filter.
    pub enrollment_types: Vec<String>,
    /// The `enrollment_workflow_state[]` filter.
    pub enrollment_workflow_states: Vec<String>,
    /// The `enrollment_term_id` filter.
    pub enrollment_term_id: Option<i64>,
    /// The `completed` filter.
    pub completed: Option<bool>,
    /// The `public` filter.
    pub public: Option<bool>,
    /// The `homeroom` filter.
    pub homeroom: bool,
    /// The `with_enrollments` / `hide_enrollmentless_courses` filter.
    pub with_enrollments: Option<bool>,
    /// The `blueprint` filter.
    pub blueprint: Option<bool>,
    /// The `blueprint_associated` filter.
    pub blueprint_associated: Option<bool>,
    /// The sort key.
    pub sort: CourseSort,
    /// The order direction.
    pub order: Option<CourseOrder>,
}

impl CourseScope {
    /// Resolve the filters, the way Canvas resolves them.
    ///
    /// `sis_granted` says whether the account grants the caller `:read_sis`
    /// or `:manage_sis` — the gate on the SIS course id in the search.
    pub fn resolve(query: &AccountCourseQuery, sis_granted: bool) -> Result<Self, ApiError> {
        let states = resolve_states(query);

        // Canvas only reads `enrollment_type` and `enrollment_workflow_state`
        // when they arrive as arrays (`accounts_controller.rb:913-914`), and
        // answers a 400 for a value it does not know
        // (`accounts_controller.rb:916-917`).
        if !query.enrollment_workflow_states.is_empty()
            && !query
                .enrollment_workflow_states
                .iter()
                .all(|state| ENROLLMENT_WORKFLOW_STATES.contains(&state.as_str()))
        {
            return Err(invalid_value("enrollment_workflow_state"));
        }
        if !query.enrollment_types.is_empty()
            && !query
                .enrollment_types
                .iter()
                .all(|kind| ENROLLMENT_TYPES.contains(&kind.as_str()))
        {
            return Err(invalid_value("enrollment_type"));
        }

        // Canvas validates the search term before it uses it
        // (`accounts_controller.rb:999` — `SearchTermHelper.validate_search_term`).
        if let Some(term) = query.search_term.as_deref() {
            if term.chars().count() < MIN_SEARCH_TERM_LENGTH {
                return Err(search_term_too_short());
            }
        }

        Ok(CourseScope {
            states,
            search_term: query.search_term.clone(),
            search_by_teacher: query.search_by.as_deref() == Some("teacher"),
            search_sis_ids: sis_granted,
            enrollment_types: query.enrollment_types.clone(),
            enrollment_workflow_states: query.enrollment_workflow_states.clone(),
            enrollment_term_id: query
                .enrollment_term_id
                .as_deref()
                .and_then(|term| term.trim().parse::<i64>().ok()),
            completed: query
                .completed
                .as_deref()
                .map(|raw| crate::value_to_boolean(Some(raw))),
            public: query
                .public
                .as_deref()
                .map(|raw| crate::value_to_boolean(Some(raw))),
            homeroom: query
                .homeroom
                .as_deref()
                .map(|raw| crate::value_to_boolean(Some(raw)))
                == Some(true),
            // `hide_enrollmentless_courses` is honoured by its mere presence
            // (`accounts_controller.rb:909-910`).
            with_enrollments: if query.hide_enrollmentless_courses.is_some() {
                Some(true)
            } else {
                query
                    .with_enrollments
                    .as_deref()
                    .map(|raw| crate::value_to_boolean(Some(raw)))
            },
            blueprint: query
                .blueprint
                .as_deref()
                .map(|raw| crate::value_to_boolean(Some(raw))),
            blueprint_associated: query
                .blueprint_associated
                .as_deref()
                .map(|raw| crate::value_to_boolean(Some(raw))),
            sort: resolve_sort(query.sort.as_deref()),
            order: resolve_order(query.sort.as_deref(), query.order.as_deref()),
        })
    }
}

/// Canvas' `state` handling (`accounts_controller.rb:811-819`).
///
/// The default is the four live states; `all` adds `deleted`; `published`
/// then narrows the set down to the published courses.
fn resolve_states(query: &AccountCourseQuery) -> Vec<String> {
    let mut states: Vec<String> = if query.states.is_empty() {
        DEFAULT_COURSE_STATES
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    } else {
        query.states.clone()
    };
    if states.iter().any(|state| state == "all") {
        states = ALL_COURSE_STATES.iter().map(|s| (*s).to_string()).collect();
    }
    match query.published.as_deref() {
        Some(raw) if crate::value_to_boolean(Some(raw)) => {
            states.retain(|state| {
                !matches!(
                    state.as_str(),
                    "created" | "claimed" | "completed" | "deleted"
                )
            });
        }
        Some(_) => {
            states.retain(|state| state != "available");
        }
        None => {}
    }
    states
}

/// The sort key Canvas accepts (`accounts_controller.rb:820-899`).
///
/// An unknown key — and the accessibility counters, which Canvas only
/// offers to an account that may see the accessibility tab — fall back to
/// the course id.
fn resolve_sort(sort: Option<&str>) -> CourseSort {
    match sort {
        Some("course_status") => CourseSort::CourseStatus,
        Some("course_name") => CourseSort::CourseName,
        Some("sis_course_id") => CourseSort::SisCourseId,
        Some("teacher") => CourseSort::Teacher,
        Some("account_name") | Some("subaccount") => CourseSort::AccountName,
        Some("term") => CourseSort::Term,
        _ => CourseSort::Id,
    }
}

/// The order direction.
///
/// Canvas only appends a direction when **both** `sort` and `order` are
/// given (`accounts_controller.rb:900-902`); a lone `order` is ignored.
fn resolve_order(sort: Option<&str>, order: Option<&str>) -> Option<CourseOrder> {
    if sort.is_none() || order.is_none() {
        return None;
    }
    if order == Some("desc") {
        Some(CourseOrder::Desc)
    } else {
        Some(CourseOrder::Asc)
    }
}

/// Canvas' 400 for a value it does not know
/// (`accounts_controller.rb:916-917`).
fn invalid_value(field: &str) -> ApiError {
    ApiError::Canvas {
        status: axum::http::StatusCode::BAD_REQUEST,
        body: format!("{{\"message\":\"Invalid value provided to '{field}'\"}}"),
    }
}

/// Canvas' 400 for a search term that is too short
/// (`lib/search_term_helper.rb:100-115`).
fn search_term_too_short() -> ApiError {
    ApiError::Canvas {
        status: axum::http::StatusCode::BAD_REQUEST,
        body: format!(
            "{{\"errors\":[{{\"field\":\"search_term\",\"code\":\"invalid\",\"message\":\"{MIN_SEARCH_TERM_LENGTH} or more characters is required\"}}]}}"
        ),
    }
}

// --------------------------------------------------------------------------
// The authorization
// --------------------------------------------------------------------------

/// The authorization decision for this route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CourseAuthorization {
    /// The account does not exist, or is not active — Canvas answers 404.
    MissingAccount,
    /// The account exists but the caller does not hold `read_course_list` —
    /// Canvas answers 403.
    Forbidden,
    /// The caller may read the listing.
    Allowed,
}

/// Decide whether the caller may read the account's course listing.
///
/// The order is Canvas' order, and it matters: the account is loaded first
/// (`application_controller.rb:1507-1514`), so a missing account is a 404
/// even for a caller who would not have been allowed to read it. The right
/// itself is checked inside the action
/// (`accounts_controller.rb:806`), so it is a 403 on an account that exists.
pub async fn authorize(
    pool: &PgPool,
    user_id: i64,
    account_id: i64,
) -> Result<CourseAuthorization, ApiError> {
    // `Account.active` is `where("accounts.workflow_state<>'deleted'")`
    // (`app/models/account.rb:2622`), so a deleted account is a 404 as well.
    let account: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM accounts WHERE id = $1 AND workflow_state <> 'deleted'")
            .bind(account_id)
            .fetch_optional(pool)
            .await
            .map_err(ApiError::from)?;
    if account.is_none() {
        return Ok(CourseAuthorization::MissingAccount);
    }

    // `authorized_action(@account, @current_user, :read_course_list)`
    // (`accounts_controller.rb:806` → `application_controller.rb:1331-1346`).
    // The right is `true_for: AccountAdmin` and `available_to:
    // AccountAdmin AccountMembership`
    // (`config/initializers/permissions_registry.rb:570-574`), so an
    // account admin holds it and a plain membership only holds it through a
    // role override.
    let allowed = star_permissions::check::can(
        pool,
        user_id,
        &star_permissions::PermissionContext::Account { account_id },
        "read_course_list",
    )
    .await?;
    if allowed {
        Ok(CourseAuthorization::Allowed)
    } else {
        Ok(CourseAuthorization::Forbidden)
    }
}

// --------------------------------------------------------------------------
// The course set
// --------------------------------------------------------------------------

/// Which courses an account's listing holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CourseSet {
    /// The account is the root of its chain, so the listing holds every
    /// course under it — keyed on the course's `root_account_id`, the way
    /// Canvas' `all_courses` is (`account.rb:44`).
    Root { root_account_id: i64 },
    /// The account is a sub-account, so the listing holds the courses it
    /// owns.
    SubAccount { account_id: i64 },
}

/// The courses an account's listing holds.
///
/// Canvas' `Account#associated_courses` (`account.rb:918-934`) answers a root
/// account with `all_courses` — every course whose `root_account_id` is that
/// account — and a sub-account with the courses associated to it. A course
/// of a sub-account is therefore listed under the root account's listing and
/// not under the sub-account's.
///
/// The port does not carry Canvas's `course_account_associations`, so a
/// sub-account's listing is the courses it owns (`courses.account_id`).
///
/// The root account id comes back with it, because Canvas resolves the
/// enrollment terms of the listing against the root account
/// (`accounts_controller.rb:991`).
pub async fn course_set(pool: &PgPool, account_id: i64) -> Result<(CourseSet, i64), ApiError> {
    // The chain walk stops on a self-referential parent — `IS DISTINCT FROM`
    // so that an account with no parent at all is still the end of the chain
    // (`a.id <> a.parent_account_id` would be NULL there, and would drop the
    // root itself).
    let root: Option<(i64,)> = sqlx::query_as(
        r#"
        WITH RECURSIVE chain AS (
            SELECT id, parent_account_id, 0 AS depth FROM accounts WHERE id = $1
            UNION ALL
            SELECT a.id, a.parent_account_id, chain.depth + 1
              FROM accounts a JOIN chain ON a.id = chain.parent_account_id
             WHERE a.parent_account_id IS DISTINCT FROM a.id
        )
        SELECT id FROM chain ORDER BY depth DESC LIMIT 1
        "#,
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;

    match root {
        Some((root_id,)) if root_id == account_id => Ok((
            CourseSet::Root {
                root_account_id: root_id,
            },
            root_id,
        )),
        Some((root_id,)) => Ok((CourseSet::SubAccount { account_id }, root_id)),
        None => Ok((CourseSet::SubAccount { account_id }, account_id)),
    }
}

// --------------------------------------------------------------------------
// The query
// --------------------------------------------------------------------------

/// A value bound into the course query.
enum Bind {
    I64(i64),
    Text(String),
}

/// The course rows of one page.
pub async fn list_courses(
    pool: &PgPool,
    set: &CourseSet,
    scope: &CourseScope,
    root_account_id: i64,
    page: i64,
    per_page: i64,
) -> Result<Vec<AccountCourseRow>, ApiError> {
    // The enrollment term is resolved before the query is built, because
    // Canvas answers a 404 when the term is not one of the root account's
    // terms (`accounts_controller.rb:989-997`).
    let enrollment_term_id = match scope.enrollment_term_id {
        Some(term_id) => {
            let term: Option<(i64,)> = sqlx::query_as(
                "SELECT id FROM enrollment_terms WHERE id = $1 AND root_account_id = $2",
            )
            .bind(term_id)
            .bind(root_account_id)
            .fetch_optional(pool)
            .await
            .map_err(ApiError::from)?;
            if term.is_none() {
                return Err(ApiError::NotFound);
            }
            Some(term_id)
        }
        None => None,
    };

    let (sql, binds) = build_course_sql(set, scope, enrollment_term_id, page, per_page);
    let mut query = sqlx::query_as::<_, AccountCourseRow>(&sql);
    for bind in &binds {
        query = match bind {
            Bind::I64(value) => query.bind(*value),
            Bind::Text(value) => query.bind(value.clone()),
        };
    }
    query.fetch_all(pool).await.map_err(ApiError::from)
}

// --------------------------------------------------------------------------
// The row the route answers with
// --------------------------------------------------------------------------

/// The course row the route answers with.
///
/// The fields and their order are Canvas' (`crate::AccountCourse`); this
/// function fills them from the stored row, the way Canvas fills them from
/// its own course.
pub fn course_json(row: AccountCourseRow, host: &str, sis: SisRights) -> AccountCourse {
    AccountCourse {
        id: row.id,
        name: row.name,
        course_code: row.course_code,
        account_id: row.account_id,
        created_at: row.created_at,
        start_at: row.start_at,
        default_view: row.default_view,
        enrollment_term_id: row.enrollment_term_id,
        is_public: row.is_public,
        grading_standard_id: row.grading_standard_id,
        root_account_id: row.root_account_id,
        uuid: row.uuid.clone(),
        license: row.license,
        grade_passback_setting: row.grade_passback_setting,
        end_at: row.end_at,
        public_syllabus: row.public_syllabus,
        public_syllabus_to_auth: row.public_syllabus_to_auth,
        storage_quota_mb: storage_quota_mb(row.storage_quota, row.account_default_storage_quota_mb),
        is_public_to_auth_users: row.is_public_to_auth_users,
        homeroom_course: row.homeroom_course,
        course_color: row.course_color,
        friendly_name: row.friendly_name,
        apply_assignment_group_weights: row.apply_assignment_group_weights,
        calendar: calendar(host, row.uuid.as_deref(), row.id),
        time_zone: row.time_zone,
        blueprint: row.blueprint,
        template: row.template,
        sis_course_id: row.sis_source_id,
        sis_import_id: row.sis_batch_id,
        integration_id: row.integration_id,
        hide_final_grades: row.hide_final_grades,
        workflow_state: crate::course_api_state(&row.workflow_state).to_string(),
        restrict_enrollments_to_course_dates: row.restrict_enrollments_to_course_dates,
        sis,
    }
}

/// Canvas' `Course#storage_quota_mb` (`canvas-src/app/models/course.rb:2050-2052`).
///
/// The quota is stored in bytes and Canvas divides it by `1.decimal_megabytes`
/// — a **decimal** megabyte, a million bytes, not a binary one
/// (`canvas-src/config/initializers/decimal_megabyte.rb:20-23`). The division
/// is between two integers, so it truncates.
///
/// `Course#storage_quota` (`canvas-src/app/models/course.rb:2062-2066`) is the
/// course's own quota, or the account's default quota, or Canvas' global
/// default of 500 MB
/// (`Setting.get("course_default_quota", 500.decimal_megabytes.to_s)`). The
/// account's default is already in megabytes in the port's schema
/// (`accounts.default_storage_quota_mb`).
fn storage_quota_mb(storage_quota: Option<i64>, account_default_mb: Option<i64>) -> i64 {
    const BYTES_PER_MB: i64 = 1_000_000;
    const DEFAULT_QUOTA_MB: i64 = 500;

    match storage_quota {
        Some(bytes) => bytes / BYTES_PER_MB,
        None => account_default_mb.unwrap_or(DEFAULT_QUOTA_MB),
    }
}

/// Canvas' calendar feed for a course.
///
/// `add_helper_dependant_entries` writes
/// `{"ics" => "#{feeds_calendar_url(course.feed_code)}.ics"}`
/// (`canvas-src/lib/api/v1/course.rb:206`). The route is
/// `/feeds/calendars/:feed_code` (`canvas-src/config/routes.rb:650-651`) and
/// the feed code is the context type and the uuid
/// (`canvas-src/config/initializers/active_record.rb:104-107`), which for a
/// course is `course_<uuid>` — the type name is the underscored class name
/// (`canvas-src/config/initializers/active_record.rb:360-362`). A course
/// without a uuid falls back to its id, the way Canvas' `feed_code` does.
fn calendar(host: &str, uuid: Option<&str>, id: i64) -> CourseCalendar {
    let feed_code = match uuid {
        Some(uuid) if !uuid.is_empty() => format!("course_{uuid}"),
        _ => format!("course_{id}"),
    };
    CourseCalendar {
        ics: format!("http://{host}/feeds/calendars/{feed_code}.ics"),
    }
}

/// The SQL and its bound values.
fn build_course_sql(
    set: &CourseSet,
    scope: &CourseScope,
    enrollment_term_id: Option<i64>,
    page: i64,
    per_page: i64,
) -> (String, Vec<Bind>) {
    let mut conditions: Vec<String> = Vec::new();
    let mut binds: Vec<Bind> = Vec::new();

    // The course set.
    match set {
        CourseSet::Root { root_account_id } => {
            conditions.push(
                "courses.root_account_id = ".to_string()
                    + &placeholder(&mut binds, Bind::I64(*root_account_id)),
            );
        }
        CourseSet::SubAccount { account_id } => {
            conditions.push(
                "courses.account_id = ".to_string()
                    + &placeholder(&mut binds, Bind::I64(*account_id)),
            );
        }
    }

    // The workflow states (`accounts_controller.rb:811-819`).
    if !scope.states.is_empty() {
        let mut names = Vec::new();
        for state in &scope.states {
            names.push(placeholder(&mut binds, Bind::Text(state.clone())));
        }
        conditions.push(format!("courses.workflow_state IN ({})", names.join(", ")));
    }

    // The search term (`accounts_controller.rb:998-1023`).
    if let Some(term) = scope.search_term.as_deref() {
        let pattern = wildcard_pattern(term);
        if scope.search_by_teacher {
            conditions.push(format!(
                "EXISTS (SELECT 1 FROM enrollments e JOIN users u ON u.id = e.user_id \
                 WHERE e.course_id = courses.id AND e.type = 'TeacherEnrollment' \
                   AND e.workflow_state IN ('active', 'pending') AND LOWER(u.name) LIKE {})",
                placeholder(&mut binds, Bind::Text(pattern))
            ));
        } else {
            let mut branches = vec![format!(
                "LOWER(courses.name) LIKE {} OR LOWER(courses.course_code) LIKE {}",
                placeholder(&mut binds, Bind::Text(pattern.clone())),
                placeholder(&mut binds, Bind::Text(pattern.clone()))
            )];
            // Canvas also matches the course id when the term is one
            // (`accounts_controller.rb:1012-1015`).
            if let Some(id) = course_id_from_term(term) {
                branches.push(format!(
                    "courses.id = {}",
                    placeholder(&mut binds, Bind::I64(id))
                ));
            }
            // The SIS course id is only searchable by a caller who may read
            // it (`accounts_controller.rb:1019-1022`).
            if scope.search_sis_ids {
                branches.push(format!(
                    "LOWER(courses.sis_source_id) LIKE {}",
                    placeholder(&mut binds, Bind::Text(pattern))
                ));
            }
            conditions.push(format!("({})", branches.join(" OR ")));
        }
    }

    // The enrollment filters (`accounts_controller.rb:912-919`).
    if !scope.enrollment_types.is_empty() || !scope.enrollment_workflow_states.is_empty() {
        let mut branches = Vec::new();
        if !scope.enrollment_types.is_empty() {
            // Canvas maps the SIS types to the enrollment types
            // (`app/models/course.rb:1200-1209`).
            let types: Vec<String> = scope
                .enrollment_types
                .iter()
                .filter_map(|kind| enrollment_type_for(kind))
                .map(str::to_string)
                .collect();
            let mut names = Vec::new();
            for kind in &types {
                names.push(placeholder(&mut binds, Bind::Text(kind.clone())));
            }
            branches.push(format!("e.type IN ({})", names.join(", ")));
        }
        if !scope.enrollment_workflow_states.is_empty() {
            let mut names = Vec::new();
            for state in &scope.enrollment_workflow_states {
                names.push(placeholder(&mut binds, Bind::Text(state.clone())));
            }
            branches.push(format!("e.workflow_state IN ({})", names.join(", ")));
        }
        conditions.push(format!(
            "EXISTS (SELECT 1 FROM enrollments e WHERE e.course_id = courses.id AND ({}))",
            branches.join(" AND ")
        ));
    }

    // The enrollment term (`accounts_controller.rb:989-997`).
    if let Some(term_id) = enrollment_term_id {
        conditions.push(format!(
            "courses.enrollment_term_id = {}",
            placeholder(&mut binds, Bind::I64(term_id))
        ));
    }

    // The completed filter (`accounts_controller.rb:921-924`).
    //
    // Canvas' scope is `joins(:enrollment_term).where("courses.workflow_state
    // = 'completed' OR courses.conclude_at < ? OR (courses.conclude_at IS
    // NULL AND enrollment_terms.end_at < ?)")` (`app/models/course.rb:1219`).
    // The port's `courses` table has no `conclude_at` column — Canvas has
    // `conclude_at` (`db/migrate/20101210192618_init_canvas_db.rb:183`) and
    // the port's nearest column, `concluded_at`, has no Canvas counterpart —
    // so the conclude-date branch is left out rather than answered with the
    // wrong column. The course still needs an enrollment term, the way
    // Canvas' inner join demands.
    match scope.completed {
        Some(true) => conditions.push(
            "EXISTS (SELECT 1 FROM enrollment_terms et WHERE et.id = courses.enrollment_term_id \
             AND (courses.workflow_state = 'completed' OR et.end_at < NOW()))"
                .to_string(),
        ),
        Some(false) => conditions.push(
            "EXISTS (SELECT 1 FROM enrollment_terms et WHERE et.id = courses.enrollment_term_id \
             AND courses.workflow_state <> 'completed' \
             AND (et.end_at IS NULL OR et.end_at >= NOW()))"
                .to_string(),
        ),
        None => {}
    }

    // The public filter (`accounts_controller.rb:942-947`).
    match scope.public {
        Some(true) => conditions.push("courses.is_public = TRUE".to_string()),
        Some(false) => conditions.push("courses.is_public = FALSE".to_string()),
        None => {}
    }

    // The homeroom filter (`accounts_controller.rb:949-951`).
    if scope.homeroom {
        conditions.push("courses.homeroom_course = TRUE".to_string());
    }

    // The enrollment filters (`accounts_controller.rb:909-911`).
    match scope.with_enrollments {
        Some(true) => conditions.push(
            "EXISTS (SELECT 1 FROM enrollments e WHERE e.course_id = courses.id \
             AND e.workflow_state = 'active')"
                .to_string(),
        ),
        Some(false) => conditions.push(
            "NOT EXISTS (SELECT 1 FROM enrollments e WHERE e.course_id = courses.id \
             AND e.workflow_state = 'active')"
                .to_string(),
        ),
        None => {}
    }

    // The blueprint filters (`accounts_controller.rb:926-937`).
    match scope.blueprint {
        Some(true) => conditions.push(
            "EXISTS (SELECT 1 FROM master_courses_master_templates mct \
             WHERE mct.course_id = courses.id AND mct.workflow_state <> 'deleted')"
                .to_string(),
        ),
        Some(false) => conditions.push(
            "NOT EXISTS (SELECT 1 FROM master_courses_master_templates mct \
             WHERE mct.course_id = courses.id AND mct.workflow_state <> 'deleted')"
                .to_string(),
        ),
        None => {}
    }
    match scope.blueprint_associated {
        Some(true) => conditions.push(
            "EXISTS (SELECT 1 FROM master_courses_child_subscriptions mcs \
             WHERE mcs.child_course_id = courses.id AND mcs.workflow_state <> 'deleted')"
                .to_string(),
        ),
        Some(false) => conditions.push(
            "NOT EXISTS (SELECT 1 FROM master_courses_child_subscriptions mcs \
             WHERE mcs.child_course_id = courses.id AND mcs.workflow_state <> 'deleted')"
                .to_string(),
        ),
        None => {}
    }

    let sql = format!(
        "SELECT {} FROM courses \
         LEFT JOIN accounts course_account ON course_account.id = courses.account_id \
         LEFT JOIN accounts root_account ON root_account.id = courses.root_account_id \
         WHERE {} ORDER BY {} LIMIT {} OFFSET {}",
        COURSE_COLUMNS,
        conditions.join(" AND "),
        order_by(scope),
        per_page,
        offset_of(page, per_page),
    );
    (sql, binds)
}

/// The columns of the course row the route answers with.
///
/// The order of the columns is not the order of the fields: the fields are
/// put in order by `AccountCourse`'s `Serialize` implementation, which writes
/// them in Canvas' order (`canvas-src/lib/api/v1/course_json.rb:22-35`, `:66`;
/// `canvas-src/lib/api/v1/course.rb:106-186`).
///
/// The columns that carry a rule of Canvas' own are computed here, so the
/// rule is in one place:
///
/// - `default_view` — Canvas fills the empty one with the default home page
///   (`canvas-src/app/models/course.rb:1561`, `:4388-4390`);
/// - `storage_quota` — the course's own quota, in bytes;
/// - `account_default_storage_quota_mb` — the account's default quota, the
///   fallback of `Course#storage_quota`
///   (`canvas-src/app/models/course.rb:2062-2066`);
/// - `is_public_to_auth_users` — Canvas keeps it as a course setting that
///   defaults to false (`canvas-src/app/models/course.rb:4145`), the port
///   keeps it in a column and in the settings hash;
/// - `course_color` — a course setting
///   (`canvas-src/app/models/course.rb:4154`, `:4155`);
/// - `friendly_name` — `Course#friendly_name`
///   (`canvas-src/app/models/course.rb:4226-4228`): the `alt_name` setting,
///   and only on a K5 account (`Account#enable_as_k5_account?`,
///   `canvas-src/app/models/account.rb:617-619`);
/// - `time_zone` — `Course#time_zone` (`canvas-src/app/models/course.rb:77-81`):
///   the course's own, or the root account's default;
/// - `blueprint` — `MasterCourses::MasterTemplate.is_master_course?`
///   (`canvas-src/app/models/master_courses/master_template.rb:152-161`): the
///   course has an **active** master template
///   (`canvas-src/lib/canvas/soft_deletable.rb:34`);
/// - `hide_final_grades` — the `hide_final_grade` course setting
///   (`canvas-src/app/models/course.rb:4114`), which the port keeps in a
///   column and in the settings hash.
const COURSE_COLUMNS: &str = "courses.id, \
     courses.name, \
     courses.course_code, \
     courses.account_id, \
     courses.created_at, \
     courses.start_at, \
     COALESCE(courses.default_view, 'modules') AS default_view, \
     courses.enrollment_term_id, \
     courses.is_public, \
     courses.grading_standard_id, \
     courses.root_account_id, \
     courses.uuid, \
     courses.license, \
     courses.grade_passback_setting, \
     courses.end_at, \
     COALESCE(courses.public_syllabus, false) AS public_syllabus, \
     COALESCE(courses.public_syllabus_to_auth, false) AS public_syllabus_to_auth, \
     courses.storage_quota, \
     course_account.default_storage_quota_mb::bigint AS account_default_storage_quota_mb, \
     COALESCE(courses.is_public_to_auth_users, \
              (courses.settings->>'is_public_to_auth_users') = 'true', false) \
       AS is_public_to_auth_users, \
     COALESCE(courses.homeroom_course, false) AS homeroom_course, \
     courses.settings->>'course_color' AS course_color, \
     (CASE WHEN (course_account.settings->'enable_as_k5_account'->>'value') = 'true' \
           THEN NULLIF(courses.settings->>'alt_name', '') ELSE NULL END) AS friendly_name, \
     COALESCE(courses.apply_assignment_group_weights, false) \
       AS apply_assignment_group_weights, \
     COALESCE(courses.time_zone, root_account.default_time_zone) AS time_zone, \
     EXISTS (SELECT 1 FROM master_courses_master_templates mct \
             WHERE mct.course_id = courses.id AND mct.workflow_state = 'active') AS blueprint, \
     COALESCE(courses.template, false) AS template, \
     courses.sis_source_id, \
     courses.sis_batch_id, \
     courses.integration_id, \
     COALESCE(courses.hide_final_grades, \
              (courses.settings->>'hide_final_grade') = 'true', false) AS hide_final_grades, \
     courses.workflow_state, \
     COALESCE(courses.restrict_enrollments_to_course_dates, false) \
       AS restrict_enrollments_to_course_dates";

/// The next placeholder, and the value it stands for.
fn placeholder(binds: &mut Vec<Bind>, bind: Bind) -> String {
    binds.push(bind);
    format!("${}", binds.len())
}

/// The offset of a page.
///
/// `page` comes from the request, so the arithmetic is saturating: an absurd
/// page must not overflow into a negative offset.
fn offset_of(page: i64, per_page: i64) -> i64 {
    page.saturating_sub(1).saturating_mul(per_page)
}

/// The `ORDER BY` of the listing.
///
/// Canvas builds the clause from the `sort` key and appends the direction
/// and the id tiebreak only when **both** `sort` and `order` are given
/// (`accounts_controller.rb:900-902`).
fn order_by(scope: &CourseScope) -> String {
    let expression = match scope.sort {
        CourseSort::Id => "courses.id".to_string(),
        CourseSort::CourseStatus => {
            "(CASE WHEN courses.workflow_state = 'available' THEN 1 \
             WHEN courses.workflow_state = 'completed' THEN 2 ELSE 0 END)"
                .to_string()
        }
        // Canvas' `best_unicode_collation_key`
        // (`config/initializers/active_record.rb:421-435`) asks Postgres for
        // an ICU collation when the deployment has one and falls back to a
        // bytea cast of the lower-cased name when it does not. The port
        // cannot know the deployment's collations, so it uses the fallback,
        // which is the one that is the same everywhere.
        CourseSort::CourseName => collation_key("courses.name"),
        CourseSort::SisCourseId => "courses.sis_source_id".to_string(),
        CourseSort::Teacher => {
            "(SELECT LOWER(users.name) FROM users JOIN enrollments ON users.id = enrollments.user_id \
             WHERE enrollments.workflow_state <> 'deleted' \
               AND enrollments.type = 'TeacherEnrollment' \
               AND enrollments.course_id = courses.id \
             ORDER BY LOWER(users.name) LIMIT 1)"
                .to_string()
        }
        CourseSort::AccountName => {
            format!(
                "(SELECT {} FROM accounts WHERE accounts.id = courses.account_id)",
                collation_key("accounts.name")
            )
        }
        CourseSort::Term => {
            format!(
                "(SELECT {} FROM enrollment_terms WHERE enrollment_terms.id = courses.enrollment_term_id)",
                collation_key("enrollment_terms.name")
            )
        }
    };

    match scope.order {
        Some(CourseOrder::Desc) => format!("{expression} DESC, courses.id DESC"),
        Some(CourseOrder::Asc) => format!("{expression}, courses.id"),
        None => expression,
    }
}

/// Canvas' Postgres fallback for `best_unicode_collation_key`
/// (`config/initializers/active_record.rb:430-433`).
fn collation_key(column: &str) -> String {
    format!("CAST(LOWER(replace({column}, '\\', '\\\\')) AS bytea)")
}

/// The enrollment type a SIS type stands for
/// (`Enrollment::SIS_TYPES`, `app/models/enrollment.rb:22-28`).
fn enrollment_type_for(sis_type: &str) -> Option<&'static str> {
    match sis_type {
        "teacher" => Some("TeacherEnrollment"),
        "ta" => Some("TaEnrollment"),
        "designer" => Some("DesignerEnrollment"),
        "student" => Some("StudentEnrollment"),
        "observer" => Some("ObserverEnrollment"),
        _ => None,
    }
}

/// Canvas' `wildcard_pattern` (`config/initializers/active_record.rb:392-399`):
/// the value is lower-cased, the LIKE wildcards are escaped, and it is
/// wrapped in `%`.
fn wildcard_pattern(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('%');
    for ch in value.to_lowercase().chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '%' => out.push_str("\\%"),
            '_' => out.push_str("\\_"),
            _ => out.push(ch),
        }
    }
    out.push('%');
    out
}

/// The course id a search term names, if it names one.
///
/// Canvas matches the course id only when the term is a decimal number of
/// at most `Api::MAX_ID_LENGTH` digits (`accounts_controller.rb:1012-1015`,
/// `lib/api.rb:197-200`).
fn course_id_from_term(term: &str) -> Option<i64> {
    if term.is_empty() || term.len() > MAX_ID_LENGTH || !term.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    term.parse::<i64>().ok()
}

// --------------------------------------------------------------------------
// The `Link` header
// --------------------------------------------------------------------------

/// The `Link` header Canvas answers this route with.
///
/// Canvas builds it in `Api.build_links_hash` / `Api.build_links_from_hash`
/// (`lib/api.rb:497-544`): the route's own URL with `page` and `per_page`
/// appended, and the relations in the order `current`, `next`, `prev`,
/// `first`, `last` — only the ones the collection actually has.
///
/// The collection is an *ordinal* page: Canvas pages this route with
/// `{ total_entries: nil }` (`accounts_controller.rb:1042`), so Folio never
/// counts the rows (`lib/api.rb:459-484`). That decides the relations:
///
/// - the page is full (`rows == per_page`) — the total stays unknown, so
///   `next` is `page + 1` and there is no `last`;
/// - the page is not full — Folio then knows the total (`offset + rows`),
///   so `last` is the last page and `next` is absent on it;
/// - the page is empty and is not the first — the total stays unknown, so
///   `next` is still `page + 1`.
///
/// `prev` is `page - 1` from the second page on.
///
/// `host` is the request's `Host` header and `path` the request's path, the
/// way Canvas' `api_v1_account_courses_url` names the resource.
pub fn link_header(
    host: &str,
    path: &str,
    query: Option<&str>,
    page: i64,
    per_page: i64,
    rows: usize,
) -> String {
    let carried = carried_params(query);
    let mut links: Vec<(&str, String)> = Vec::new();
    links.push(("current", page_url(host, path, &carried, page, per_page)));

    let total = total_pages(page, per_page, rows);
    let mut next = None;
    let mut last = None;
    match total {
        Some(total) => {
            // The total is known: the last page is named, and `next` is
            // absent on it.
            if page < total {
                next = Some(page.saturating_add(1));
            }
            if total > 0 {
                last = Some(total);
            }
        }
        None => {
            // The total is unknown: Folio offers the next page and names no
            // last one.
            next = Some(page.saturating_add(1));
        }
    }
    if let Some(next) = next {
        links.push(("next", page_url(host, path, &carried, next, per_page)));
    }
    if page > 1 {
        links.push((
            "prev",
            page_url(host, path, &carried, page.saturating_sub(1), per_page),
        ));
    }
    links.push(("first", page_url(host, path, &carried, 1, per_page)));
    if let Some(last) = last {
        links.push(("last", page_url(host, path, &carried, last, per_page)));
    }

    links
        .iter()
        .map(|(rel, url)| format!("<{url}>; rel=\"{rel}\""))
        .collect::<Vec<_>>()
        .join(",")
}

/// The number of pages, when Folio could work it out.
///
/// Folio only knows the total when the page was not full
/// (`folio/page.rb` — `BasicPage#replace` sets `total_entries` from
/// `offset + length` when the page is short). A full page leaves the total
/// unknown, and a page beyond the end of an unknown total leaves it unknown
/// as well.
fn total_pages(page: i64, per_page: i64, rows: usize) -> Option<i64> {
    let per_page = per_page.max(1);
    if rows as i64 == per_page {
        return None;
    }
    if rows == 0 && page != 1 {
        return None;
    }
    let total_entries = (page - 1)
        .saturating_mul(per_page)
        .saturating_add(rows as i64);
    if total_entries <= 0 {
        return Some(0);
    }
    Some((total_entries + per_page - 1) / per_page)
}

/// The URL of one page of the collection.
///
/// The request's own query parameters are carried over, except the four
/// Canvas leaves out (`lib/api.rb:511`).
fn page_url(
    host: &str,
    path: &str,
    carried: &BTreeMap<String, String>,
    page: i64,
    per_page: i64,
) -> String {
    let mut url = format!("http://{host}{path}?");
    for (key, value) in carried {
        url.push_str(&form_escape(key));
        url.push('=');
        url.push_str(&form_escape(value));
        url.push('&');
    }
    url.push_str("page=");
    url.push_str(&page.to_string());
    url.push_str("&per_page=");
    url.push_str(&per_page.to_string());
    url
}

/// The request's query parameters, minus the four Canvas leaves out.
///
/// Rails' `to_query` sorts the parameters by name, so the carried-over
/// parameters come out in name order.
fn carried_params(query: Option<&str>) -> BTreeMap<String, String> {
    let mut params = BTreeMap::new();
    let Some(query) = query else {
        return params;
    };
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = match pair.split_once('=') {
            Some((key, value)) => (key, value),
            None => (pair, ""),
        };
        let key = form_unescape(key);
        if EXCLUDED_LINK_PARAMS.contains(&key.as_str()) {
            continue;
        }
        params.insert(key, form_unescape(value));
    }
    params
}

/// Percent-encode a query parameter the way `CGI.escape` does.
fn form_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Reverse of [`form_escape`].
fn form_unescape(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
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
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn the_page_size_is_clamped_like_canvas() {
        // `Api.per_page_for` (`lib/api.rb:399-403`).
        assert_eq!(AccountCourseQuery::from_pairs(&[]).per_page(), 10);
        assert_eq!(
            AccountCourseQuery::from_pairs(&pairs(&[("per_page", "25")])).per_page(),
            25
        );
        assert_eq!(
            AccountCourseQuery::from_pairs(&pairs(&[("per_page", "1000")])).per_page(),
            100
        );
        assert_eq!(
            AccountCourseQuery::from_pairs(&pairs(&[("per_page", "0")])).per_page(),
            1
        );
        assert_eq!(
            AccountCourseQuery::from_pairs(&pairs(&[("per_page", "abc")])).per_page(),
            1
        );
    }

    #[test]
    fn an_absurd_page_does_not_overflow_the_offset() {
        assert_eq!(offset_of(1, 10), 0);
        assert_eq!(offset_of(3, 10), 20);
        assert_eq!(offset_of(i64::MAX, 100), i64::MAX);
    }

    #[test]
    fn the_default_states_are_the_four_live_ones() {
        let scope = CourseScope::resolve(&AccountCourseQuery::default(), false).unwrap();
        assert_eq!(
            scope.states,
            vec!["created", "claimed", "available", "completed"]
        );
    }

    #[test]
    fn state_all_adds_the_deleted_courses() {
        // `accounts_controller.rb:812`.
        let query = AccountCourseQuery::from_pairs(&pairs(&[("state", "all")]));
        let scope = CourseScope::resolve(&query, false).unwrap();
        assert_eq!(
            scope.states,
            vec!["created", "claimed", "available", "completed", "deleted"]
        );
    }

    #[test]
    fn published_narrows_the_states_down() {
        // `accounts_controller.rb:813-819`.
        let query = AccountCourseQuery::from_pairs(&pairs(&[("published", "true")]));
        let scope = CourseScope::resolve(&query, false).unwrap();
        assert_eq!(scope.states, vec!["available"]);

        let query = AccountCourseQuery::from_pairs(&pairs(&[("published", "false")]));
        let scope = CourseScope::resolve(&query, false).unwrap();
        assert_eq!(scope.states, vec!["created", "claimed", "completed"]);
    }

    #[test]
    fn an_unknown_enrollment_type_is_a_bad_request() {
        let query = AccountCourseQuery::from_pairs(&pairs(&[("enrollment_type[]", "wizard")]));
        let error = CourseScope::resolve(&query, false).unwrap_err();
        let ApiError::Canvas { status, body } = error else {
            panic!("expected a Canvas error, got {error:?}");
        };
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(
            body,
            "{\"message\":\"Invalid value provided to 'enrollment_type'\"}"
        );
    }

    #[test]
    fn a_short_search_term_is_a_bad_request() {
        // `lib/search_term_helper.rb:100-115`.
        let query = AccountCourseQuery::from_pairs(&pairs(&[("search_term", "a")]));
        let error = CourseScope::resolve(&query, false).unwrap_err();
        let ApiError::Canvas { status, body } = error else {
            panic!("expected a Canvas error, got {error:?}");
        };
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
        assert!(body.contains("2 or more characters is required"), "{body}");
    }

    #[test]
    fn the_order_needs_both_sort_and_order() {
        // `accounts_controller.rb:900-902`.
        let query = AccountCourseQuery::from_pairs(&pairs(&[("sort", "course_name")]));
        let scope = CourseScope::resolve(&query, false).unwrap();
        assert_eq!(scope.order, None);
        assert_eq!(scope.sort, CourseSort::CourseName);

        let query =
            AccountCourseQuery::from_pairs(&pairs(&[("sort", "course_name"), ("order", "desc")]));
        let scope = CourseScope::resolve(&query, false).unwrap();
        assert_eq!(scope.order, Some(CourseOrder::Desc));

        let query =
            AccountCourseQuery::from_pairs(&pairs(&[("sort", "course_name"), ("order", "asc")]));
        let scope = CourseScope::resolve(&query, false).unwrap();
        assert_eq!(scope.order, Some(CourseOrder::Asc));
    }

    #[test]
    fn the_order_clause_carries_the_id_tiebreak() {
        let query =
            AccountCourseQuery::from_pairs(&pairs(&[("sort", "course_name"), ("order", "desc")]));
        let scope = CourseScope::resolve(&query, false).unwrap();
        let order = order_by(&scope);
        assert!(order.ends_with(" DESC, courses.id DESC"), "{order}");

        let query =
            AccountCourseQuery::from_pairs(&pairs(&[("sort", "course_name"), ("order", "asc")]));
        let scope = CourseScope::resolve(&query, false).unwrap();
        let order = order_by(&scope);
        assert!(order.ends_with(", courses.id"), "{order}");
    }

    #[test]
    fn the_default_order_is_the_course_id() {
        let scope = CourseScope::resolve(&AccountCourseQuery::default(), false).unwrap();
        assert_eq!(order_by(&scope), "courses.id");
    }

    #[test]
    fn a_full_page_leaves_the_total_unknown() {
        // Folio only learns the total from a page that is not full
        // (`folio/page.rb` — `BasicPage#replace`).
        assert_eq!(total_pages(1, 10, 10), None);
        assert_eq!(total_pages(2, 10, 10), None);
        assert_eq!(total_pages(1, 10, 3), Some(1));
        assert_eq!(total_pages(2, 10, 3), Some(2));
        assert_eq!(total_pages(1, 10, 0), Some(0));
        // A page past the end of an unknown total stays unknown.
        assert_eq!(total_pages(5, 10, 0), None);
    }

    #[test]
    fn the_link_header_carries_the_relations_canvas_carries() {
        // The recorded answer for this route: a full first page, so the total
        // is unknown and there is no `last`.
        let link = link_header(
            "127.0.0.1:3000",
            "/api/v1/accounts/6/courses",
            None,
            1,
            10,
            10,
        );
        assert_eq!(
            link,
            "<http://127.0.0.1:3000/api/v1/accounts/6/courses?page=1&per_page=10>; rel=\"current\",\
             <http://127.0.0.1:3000/api/v1/accounts/6/courses?page=2&per_page=10>; rel=\"next\",\
             <http://127.0.0.1:3000/api/v1/accounts/6/courses?page=1&per_page=10>; rel=\"first\""
        );
    }

    #[test]
    fn a_short_page_names_the_last_page_and_drops_next() {
        let link = link_header(
            "127.0.0.1:3000",
            "/api/v1/accounts/6/courses",
            None,
            1,
            10,
            3,
        );
        assert!(link.contains("rel=\"last\""), "{link}");
        assert!(!link.contains("rel=\"next\""), "{link}");
        assert!(link.contains("page=1&per_page=10>; rel=\"last\""), "{link}");
    }

    #[test]
    fn an_empty_first_page_names_no_last_page() {
        // Folio's `total_pages` is zero, and `0.present?` is false, so the
        // `last` relation is left out (`lib/api.rb:527`).
        let link = link_header(
            "127.0.0.1:3000",
            "/api/v1/accounts/6/courses",
            None,
            1,
            10,
            0,
        );
        assert!(!link.contains("rel=\"last\""), "{link}");
        assert!(!link.contains("rel=\"next\""), "{link}");
        assert!(link.contains("rel=\"current\""), "{link}");
        assert!(link.contains("rel=\"first\""), "{link}");
    }

    #[test]
    fn the_second_page_carries_the_previous_one() {
        let link = link_header(
            "127.0.0.1:3000",
            "/api/v1/accounts/6/courses",
            None,
            2,
            10,
            10,
        );
        assert!(link.contains("page=1&per_page=10>; rel=\"prev\""), "{link}");
        assert!(link.contains("page=3&per_page=10>; rel=\"next\""), "{link}");
    }

    #[test]
    fn the_relations_come_in_canvas_order() {
        // Canvas writes the relations in the order of `PAGINATION_PARAMS`
        // (`lib/api.rb:512`), not in the order it builds them.
        let link = link_header(
            "127.0.0.1:3000",
            "/api/v1/accounts/6/courses",
            None,
            2,
            10,
            3,
        );
        let rels: Vec<&str> = link
            .split(',')
            .filter_map(|part| part.split_once("rel=\""))
            .map(|(_, rel)| rel.split('"').next().unwrap_or_default())
            .collect();
        assert_eq!(rels, vec!["current", "prev", "first", "last"], "{link}");
    }

    #[test]
    fn the_links_carry_the_request_parameters_over() {
        // Canvas keeps the request's own parameters, except the four it
        // leaves out (`lib/api.rb:511`).
        let link = link_header(
            "127.0.0.1:3000",
            "/api/v1/accounts/6/courses",
            Some("search_term=abc&page=1&per_page=10&access_token=secret"),
            1,
            10,
            10,
        );
        assert!(
            link.contains("?search_term=abc&page=1&per_page=10>"),
            "{link}"
        );
        assert!(!link.contains("access_token"), "{link}");
    }

    #[test]
    fn the_wildcard_pattern_escapes_the_like_wildcards() {
        // `config/initializers/active_record.rb:392-399`.
        assert_eq!(wildcard_pattern("ABC"), "%abc%");
        assert_eq!(wildcard_pattern("a%b"), "%a\\%b%");
        assert_eq!(wildcard_pattern("a_b"), "%a\\_b%");
        assert_eq!(wildcard_pattern("a\\b"), "%a\\\\b%");
    }

    #[test]
    fn only_a_decimal_term_names_a_course_id() {
        // `lib/api.rb:197-200` — at most 19 digits.
        assert_eq!(course_id_from_term("42"), Some(42));
        assert_eq!(course_id_from_term(""), None);
        assert_eq!(course_id_from_term("4a"), None);
        assert_eq!(course_id_from_term(&"9".repeat(20)), None);
    }
}
