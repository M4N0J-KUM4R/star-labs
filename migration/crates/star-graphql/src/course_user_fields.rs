//! Course and User Canvas field-parity additions (issue #28).
//!
//! Backs the fields added to the in-crate `Course` and `User` types defined
//! in `lib.rs` (the types stay there to keep this slice's lib.rs diff small
//! and contiguous for the hand-merge with the parallel gql-foundation
//! branches):
//!
//! - `Course.account` — Canvas `CourseType#account` (`course_type.rb` has no
//!   guard; visibility is inherited from the `course(id)` gate), backed by
//!   the `accounts` table via `courses.account_id`;
//! - `Course.permissions` — Canvas `CoursePermissionsType`
//!   (`course_permissions_type.rb`: manageGrades / sendMessages /
//!   viewAllGrades / viewAnalytics / becomeUser), computed from the
//!   star-lms role model instead of Canvas's RoleOverride engine;
//! - `Course.usersConnection` — Canvas `CourseType#users_connection`, gated
//!   on roster read rights (`read_roster`/`view_all_grades`/`manage_grades`
//!   translate to global admin or course teacher); everyone else resolves
//!   null, like Canvas — never an error;
//! - row enrichment for `User` (`sortableName` from `users.sortable_name`,
//!   `avatarUrl` from `user_profiles.avatar_url`).
//!
//! Conventions follow `assignment.rs`: relay connections with
//! `edges { cursor node }` + `pageInfo { hasNextPage endCursor }`, opaque
//! hex cursors over the id, `first` clamped to 1..=100 (default 10),
//! `LIMIT first+1` ordered by id ascending, and `db_err` error mapping.
//!
//! Canvas GraphQL orders `users_connection` by sortable name and
//! `sections_connection` by section name; this crate's connections are
//! id-ordered (cursor contract) — documented deviation, same as every
//! other star-graphql connection.
//!
//! Documented omissions (no backing columns; see the issue report):
//! Canvas `Course.term` (`courses.enrollment_term_id` does not exist),
//! `Course.sisId`, `Course.imageUrl`, `Course.applyGroupWeights`,
//! `Course.allowFinalGradeOverride`, `User.uuid`, `User.shortName`,
//! `User.pronouns`, `User.loginId`, `User.sisId`/`integrationId`.

use async_graphql::{ComplexObject, Context, Object, SimpleObject, ID};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::{
    db_err, decode_cursor, encode_cursor,
    graphql_enums_inputs::{
        wildcard_pattern, CourseUsersFilter, CourseUsersSortDirectionType,
        CourseUsersSortFieldType, CourseUsersSortInputType,
    },
    GraphQLContext, PageInfo, User, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE,
};

// ---------------------------------------------------------------------------
// Account (subset of Canvas AccountType backing Course.account)
// ---------------------------------------------------------------------------

/// Canvas GraphQL `Account` (subset of `app/graphql/types/account_type.rb`
/// limited to the columns of the `accounts` table). Method names are
/// camelCased by the Object derive: `id`, `name`, `state`, `createdAt`,
/// `updatedAt`, `outcomeProficiency`, `rootOutcomeGroup`,
/// `parentAccountsConnection`.
#[derive(Debug, Clone)]
pub struct Account {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) workflow_state: String,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
}

#[Object]
impl Account {
    async fn id(&self) -> ID {
        ID(self.id.to_string())
    }

    /// Canvas `Account._id` — the legacy canvas id.
    ///
    /// Canvas declares it on `Types::AccountType` through
    /// `Interfaces::LegacyIDInterface` (`app/graphql/types/account_type.rb:24`),
    /// which is `field :_id, ID, "legacy canvas id", method: :id, null: false`
    /// (`app/graphql/interfaces/legacy_id_interface.rb:22`) — the plain local
    /// id, non-null (`schema.graphql`: `type Account implements ...
    /// LegacyIDInterface ... { _id: ID! }`). The port renders the plain local
    /// id on `Account.id` as well (the documented id deviation, `src/node.rs`).
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        ID(self.id.to_string())
    }

    async fn name(&self) -> &str {
        &self.name
    }

    async fn state(&self) -> &str {
        &self.workflow_state
    }

    async fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    async fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }

    /// Canvas `Account.outcomeProficiency`
    /// (`app/graphql/types/account_type.rb:33-38`).
    ///
    /// Canvas answers `account.resolved_outcome_proficiency`
    /// (`app/models/account.rb:256-267`): the account's own active
    /// proficiency scale, or — when it has none — the nearest ancestor
    /// account's, walking up `accounts.parent_account_id`.
    async fn outcome_proficiency(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<crate::root_types::OutcomeProficiency>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        crate::outcomes_media::fetch_account_outcome_proficiency(&gctx.pool, self.id).await
    }

    /// Canvas `Account.rootOutcomeGroup`
    /// (`app/graphql/types/account_type.rb:106`).
    ///
    /// Canvas answers `LearningOutcomeGroup.find_or_create_root(account,
    /// true)` (`app/models/learning_outcome_group.rb:306-325`): the first
    /// ACTIVE group of the account's scope whose parent is nil
    /// (`scope :active`, `:294`; `scope :root`, `:300`;
    /// `for_context`, `:302-304`).
    ///
    /// Deviation: Canvas CREATES that group on first access (`:311-322`).
    /// The port's GraphQL layer is read-only, so an account with no root
    /// group row resolves null here instead of a newly created group.
    async fn root_outcome_group(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<crate::root_types::LearningOutcomeGroup>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        crate::outcomes_media::fetch_account_root_outcome_group(&gctx.pool, self.id).await
    }

    /// Canvas `Account.parentAccountsConnection`
    /// (`app/graphql/types/account_type.rb:108-112`).
    ///
    /// Canvas answers `account.account_chain - [account]`
    /// (`app/models/account.rb:1306-1324`): the account's ancestors, nearest
    /// parent first, walked up `accounts.parent_account_id`
    /// (`Account.account_chain`, `:1173-1197`).
    async fn parent_accounts_connection(
        &self,
        ctx: &Context<'_>,
        after: Option<String>,
    ) -> Result<AccountConnection, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        crate::outcomes_media::fetch_account_chain_page(&gctx.pool, self.id, after.as_deref()).await
    }
}

/// Relay edge of the account chain: `edges { cursor node }`.
#[derive(Debug, Clone, SimpleObject)]
pub struct AccountEdge {
    pub cursor: String,
    pub node: Account,
}

/// Canvas `AccountConnection` — `edges: [AccountEdge]`, `nodes: [Account]`,
/// `pageInfo: PageInfo!`.
///
/// Canvas' `AccountType.connection_type` is the default relay connection
/// (`app/graphql/types/account_type.rb:108`), so the port answers the
/// relay shape.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct AccountConnection {
    pub edges: Vec<AccountEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl AccountConnection {
    /// Canvas `AccountConnection.nodes` — `nodes: [Account]`.
    ///
    /// Canvas declares `nodes` on every relay connection, and its `nodes`
    /// is the same list as `edges`, so the port derives it from the edges.
    async fn nodes(&self) -> Option<Vec<Option<Account>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

/// Row of the `accounts` table (migrations 0024/0028).
#[derive(Debug, Clone, sqlx::FromRow)]
struct AccountRow {
    id: i64,
    name: String,
    workflow_state: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl From<AccountRow> for Account {
    fn from(row: AccountRow) -> Self {
        Account {
            id: row.id,
            name: row.name,
            workflow_state: row.workflow_state,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// Fetch one account by id. Unknown ids resolve to null, like Canvas.
pub(crate) async fn fetch_account(
    pool: &PgPool,
    id: i64,
) -> Result<Option<Account>, async_graphql::Error> {
    let row: Option<AccountRow> = sqlx::query_as(
        r#"
        SELECT id, name, workflow_state, created_at, updated_at
        FROM accounts
        WHERE id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row.map(AccountRow::into))
}

// ---------------------------------------------------------------------------
// CoursePermissions (Canvas CoursePermissionsType)
// ---------------------------------------------------------------------------

/// Canvas GraphQL `CoursePermissions` (subset of
/// `app/graphql/types/course_permissions_type.rb` — every field that type
/// declares). Field names are camelCased by the SimpleObject derive:
/// `manageGrades`, `sendMessages`, `viewAllGrades`, `viewAnalytics`,
/// `becomeUser`.
///
/// Canvas resolves each flag through the RoleOverride engine; star-lms has
/// no per-course permission rows, so the values are computed from the role
/// model the REST handlers use: global admins and course teachers hold the
/// management rights, any course participant may send messages, and
/// `becomeUser` follows the account-admin chain (global admin or
/// account_users row on the course's account or an ancestor), mirroring
/// star-accounts' `can_access_account`.
#[derive(Debug, Clone, SimpleObject)]
pub struct CoursePermissions {
    pub manage_grades: bool,
    pub send_messages: bool,
    pub view_all_grades: bool,
    pub view_analytics: bool,
    pub become_user: bool,
}

// ---------------------------------------------------------------------------
// usersConnection (Canvas CourseType#users_connection)
// ---------------------------------------------------------------------------

/// Relay connection edge: `edges { cursor node }`.
#[derive(Debug, Clone, SimpleObject)]
pub struct UserEdge {
    pub cursor: String,
    pub node: User,
}

/// Relay connection for a course's users (Canvas `usersConnection`).
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct UserConnection {
    pub edges: Vec<UserEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl UserConnection {
    /// Canvas `UserConnection.nodes` — `nodes: [User]`.
    ///
    /// Canvas declares `nodes` on every relay connection
    /// (`schema.graphql`: `edges: [UserEdge]`, `nodes: [User]`,
    /// `pageInfo: PageInfo!`) and its `nodes` is the same list as
    /// `edges`, so the port derives it from the edges.
    async fn nodes(&self) -> Option<Vec<Option<User>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

/// Row of the users × enrollments × user_profiles join behind
/// `usersConnection`. `sortable_name` is coalesced onto `name` like the
/// star-users REST handlers (`COALESCE(sortable_name, name)`).
#[derive(Debug, Clone, sqlx::FromRow)]
struct UserJoinRow {
    id: i64,
    name: String,
    email: String,
    sortable_name: String,
    avatar_url: Option<String>,
    created_at: DateTime<Utc>,
}

impl UserJoinRow {
    /// The roster's user, reached through the course the roster belongs to.
    fn into_user(self, course_id: Option<i64>) -> User {
        User {
            id: self.id,
            // The clone comes first: `short_name` needs the name, and the
            // name is moved into `name` below.
            short_name: Some(self.name.clone()),
            name: self.name,
            email: self.email,
            sis_user_id: None,
            sortable_name: self.sortable_name,
            avatar_url: self.avatar_url,
            created_at: self.created_at,
            course_id,
        }
    }
}

/// The SQL direction Canvas' `order_scope` uses for a sort direction.
///
/// Canvas `order_scope` orders descending when the direction is `desc` and
/// ascending otherwise (`lib/user_search.rb:121`).
fn direction_sql(direction: Option<CourseUsersSortDirectionType>) -> &'static str {
    match direction {
        Some(CourseUsersSortDirectionType::Desc) => "DESC",
        _ => "ASC",
    }
}

/// The SQL expression for an enrollment's Canvas enrollment type.
///
/// The port keeps the Canvas enrollment type in `enrollments.type` when it
/// is there; the rows the port writes itself only carry the enrollment role,
/// so the type is derived from the role.
fn enrollment_type_sql(alias: &str) -> String {
    format!(
        "COALESCE({alias}.type, CASE {alias}.role \
             WHEN 'student' THEN 'StudentEnrollment' \
             WHEN 'teacher' THEN 'TeacherEnrollment' \
             WHEN 'ta' THEN 'TaEnrollment' \
             WHEN 'designer' THEN 'DesignerEnrollment' \
             WHEN 'observer' THEN 'ObserverEnrollment' \
             WHEN 'student_view' THEN 'StudentViewEnrollment' \
             ELSE {alias}.role END)",
        alias = alias
    )
}

/// Fetch one page of a course's roster users: the course's enrolled users,
///
/// Canvas `Course.usersConnection`
/// (`app/graphql/types/course_type.rb:302-353`): the filter is Canvas'
/// `CourseUsersFilter` and the sort is Canvas' `CourseUsersSortInputType`.
///
/// The filter rules the port reproduces:
/// - `enrollmentTypes` keeps the users with one of those enrollment types;
/// - `enrollmentStates` keeps the users with one of those enrollment states;
/// - `enrollmentRoleIds` keeps the users with one of those enrollment roles;
/// - `searchTerm` matches the user's name and, like Canvas' `UserSearch`
///   (`lib/user_search.rb:41-60`), the user's email and sis id;
/// - `userIds` keeps the users with those ids.
///
/// The sort rules the port reproduces are Canvas' `order_scope`
/// (`lib/user_search.rb:120-270`): `name` orders by the user's name, `sis_id`
/// by the sis id, `role` by Canvas' role rank (teacher first), `section_name`
/// by the section name and `last_activity_at` by the most recent activity.
///
/// Documented deviations (reported to the coordinator):
/// - Canvas sorts by the user's sortable name when no sort is given
///   (`lib/user_search.rb:267-269`); the port keeps its id order, so the
///   relay cursor (the user id) stays consistent with the page.
/// - Canvas sorts `login_id` by the sis pseudonym's unique id and
///   `total_activity_time` by the user's total activity
///   (`lib/user_search.rb:157-190`); the port has no `sis_pseudonyms` table
///   and no `users.total_activity_time` column, so those two sorts fall back
///   to the user's id order.
pub(crate) async fn fetch_user_page(
    pool: &PgPool,
    course_id: i64,
    first: Option<i32>,
    after: Option<&str>,
    filter: Option<&CourseUsersFilter>,
    sort: Option<&CourseUsersSortInputType>,
) -> Result<UserConnection, async_graphql::Error> {
    let page_size = first.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;
    let after_id = match after {
        None => None,
        Some(cursor) => {
            Some(decode_cursor(cursor).ok_or_else(|| async_graphql::Error::new("invalid cursor"))?)
        }
    };

    // Canvas' enrollment type of an enrollment row. The port keeps the
    // Canvas enrollment type in `enrollments.type` when it is there and
    // derives it from the enrollment role otherwise.
    let enrollment_types: Option<Vec<String>> = filter
        .and_then(|f| f.enrollment_types.as_ref())
        .map(|types| {
            types
                .iter()
                .map(|ty| ty.as_graphql_name().to_string())
                .collect()
        });
    let enrollment_states: Option<Vec<String>> = filter
        .and_then(|f| f.enrollment_states.as_ref())
        .map(|states| {
            states
                .iter()
                .map(|state| state.as_graphql_name().to_string())
                .collect()
        });
    let enrollment_role_ids: Option<Vec<i64>> = filter
        .and_then(|f| f.enrollment_role_ids.as_ref())
        .map(|ids| {
            ids.iter()
                .filter_map(|id| id.parse::<i64>().ok())
                .collect::<Vec<i64>>()
        });
    let user_ids: Option<Vec<i64>> = filter.and_then(|f| f.user_ids.as_ref()).map(|ids| {
        ids.iter()
            .filter_map(|id| id.parse::<i64>().ok())
            .collect::<Vec<i64>>()
    });
    let search_pattern = filter
        .and_then(|f| f.search_term.as_ref())
        .filter(|term| !term.trim().is_empty())
        .map(|term| wildcard_pattern(term));

    // Canvas' `order_scope` (`lib/user_search.rb:120-270`).
    let order_by = match sort.map(|sort| (sort.field, sort.direction)) {
        Some((CourseUsersSortFieldType::Name, direction)) => {
            format!("u.name {} NULLS LAST, u.id", direction_sql(direction))
        }
        Some((CourseUsersSortFieldType::SisId, direction)) => {
            format!(
                "u.sis_source_id {} NULLS LAST, u.id",
                direction_sql(direction)
            )
        }
        Some((CourseUsersSortFieldType::LoginId, direction))
        | Some((CourseUsersSortFieldType::TotalActivityTime, direction)) => {
            format!("u.id {}", direction_sql(direction))
        }
        Some((CourseUsersSortFieldType::LastActivityAt, direction)) => {
            // Canvas reverses the order for `last_activity_at`, so the most
            // recent activity comes first in ascending order
            // (`lib/user_search.rb:194-217`).
            let inner = match direction {
                Some(CourseUsersSortDirectionType::Desc) => "ASC",
                _ => "DESC",
            };
            format!(
                "(SELECT MAX(e2.last_activity_at) FROM enrollments e2 \
                  WHERE e2.user_id = u.id AND e2.course_id = $1 \
                    AND e2.workflow_state <> 'deleted') {inner} NULLS LAST, u.id"
            )
        }
        Some((CourseUsersSortFieldType::SectionName, direction)) => {
            format!(
                "(SELECT cs.name FROM enrollments e3 \
                   JOIN course_sections cs ON cs.id = e3.course_section_id \
                  WHERE e3.user_id = u.id AND e3.course_id = $1 \
                    AND e3.workflow_state <> 'deleted' \
                  ORDER BY cs.name NULLS LAST LIMIT 1) {} NULLS LAST, u.id",
                direction_sql(direction)
            )
        }
        Some((CourseUsersSortFieldType::Role, direction)) => {
            // Canvas' role rank: teacher first, then TA, student, observer,
            // designer (`lib/user_search.rb:242-265`).
            format!(
                "(SELECT CASE {enrollment_type} \
                    WHEN 'TeacherEnrollment' THEN 0 \
                    WHEN 'TaEnrollment' THEN 1 \
                    WHEN 'StudentEnrollment' THEN 2 \
                    WHEN 'ObserverEnrollment' THEN 3 \
                    WHEN 'DesignerEnrollment' THEN 4 \
                    ELSE NULL END \
                  FROM enrollments e4 \
                  WHERE e4.user_id = u.id AND e4.course_id = $1 \
                    AND e4.workflow_state <> 'deleted' \
                  ORDER BY 1 NULLS LAST LIMIT 1) {} NULLS LAST, u.id",
                direction_sql(direction),
                enrollment_type = enrollment_type_sql("e4"),
            )
        }
        None => "u.id".to_string(),
    };

    let sql = format!(
        r#"
        SELECT u.id, u.name, u.email,
               COALESCE(u.sortable_name, u.name) AS sortable_name,
               up.avatar_url,
               u.created_at
        FROM users u
        LEFT JOIN user_profiles up ON up.user_id = u.id
        WHERE EXISTS (
                SELECT 1 FROM enrollments e
                WHERE e.user_id = u.id AND e.course_id = $1
                  AND e.workflow_state <> 'deleted'
              )
          AND ($2::bigint IS NULL OR u.id > $2)
          AND ($3::text[] IS NULL OR EXISTS (
                SELECT 1 FROM enrollments e
                WHERE e.user_id = u.id AND e.course_id = $1
                  AND e.workflow_state <> 'deleted'
                  AND {enrollment_type} = ANY($3::text[])
              ))
          AND ($4::text[] IS NULL OR EXISTS (
                SELECT 1 FROM enrollments e
                WHERE e.user_id = u.id AND e.course_id = $1
                  AND e.workflow_state <> 'deleted'
                  AND e.workflow_state = ANY($4::text[])
              ))
          AND ($5::bigint[] IS NULL OR EXISTS (
                SELECT 1 FROM enrollments e
                WHERE e.user_id = u.id AND e.course_id = $1
                  AND e.workflow_state <> 'deleted'
                  AND e.role_id = ANY($5::bigint[])
              ))
          AND ($6::bigint[] IS NULL OR u.id = ANY($6::bigint[]))
          AND (
                $7::text IS NULL
                OR u.name ILIKE $7
                OR u.email ILIKE $7
                OR u.sis_source_id ILIKE $7
              )
        ORDER BY {order_by}
        LIMIT $8
        "#,
        enrollment_type = enrollment_type_sql("e"),
        order_by = order_by,
    );

    let rows: Vec<UserJoinRow> = sqlx::query_as(&sql)
        .bind(course_id)
        .bind(after_id)
        .bind(enrollment_types)
        .bind(enrollment_states)
        .bind(enrollment_role_ids)
        .bind(user_ids)
        .bind(search_pattern)
        .bind((page_size + 1) as i64)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;

    let has_next_page = rows.len() > page_size;
    let mut rows = rows;
    rows.truncate(page_size);

    let edges: Vec<UserEdge> = rows
        .into_iter()
        .map(|row| {
            let cursor = encode_cursor(row.id);
            UserEdge {
                cursor,
                // The roster's user was reached through this course, so the
                // course-scoped fields (`sisId`, `loginId`) can be answered.
                node: row.into_user(Some(course_id)),
            }
        })
        .collect();
    let start_cursor = edges.first().map(|edge| edge.cursor.clone());
    let end_cursor = edges.last().map(|edge| edge.cursor.clone());

    Ok(UserConnection {
        edges,
        page_info: PageInfo::new(has_next_page, after.is_some(), start_cursor, end_cursor),
    })
}

// ---------------------------------------------------------------------------
// becomeUser helper (account-admin chain, mirroring star-accounts)
// ---------------------------------------------------------------------------

/// Whether the user is an account admin on the given account or any of its
/// ancestors — the same chain star-accounts' `can_access_account` walks.
/// Global admins are handled by the caller.
pub(crate) async fn is_account_admin_in_chain(
    pool: &PgPool,
    user_id: i64,
    account_id: i64,
) -> Result<bool, async_graphql::Error> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        WITH RECURSIVE chain AS (
            SELECT id, parent_account_id FROM accounts WHERE id = $2
          UNION
            SELECT a.id, a.parent_account_id
            FROM accounts a JOIN chain c ON a.id = c.parent_account_id
        )
        SELECT 1
        FROM account_users au
        JOIN chain c ON c.id = au.account_id
        WHERE au.user_id = $1
        LIMIT 1
        "#,
    )
    .bind(user_id)
    .bind(account_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row.is_some())
}

/// the lookup is the same shape as Canvas'.
pub(crate) async fn fetch_account_by_sis_id(
    pool: &PgPool,
    sis_id: &str,
) -> Result<Option<Account>, async_graphql::Error> {
    let row: Option<AccountRow> = sqlx::query_as(
        r#"
        SELECT id, name, workflow_state, created_at, updated_at
        FROM accounts
        WHERE sis_source_id = $1
        "#,
    )
    .bind(sis_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row.map(AccountRow::into))
}

// ---------------------------------------------------------------------------
// The course-people roster
// ---------------------------------------------------------------------------
//
// Canvas' roster is `Course.usersConnection` (`app/graphql/types/course_type.rb:302-353`)
// carrying `User.sisId`, `User.loginId`, `User.pronouns` and
// `User.enrollments`. The gates below are Canvas' own:
//
// - `User.sisId` is null unless the caller may read SIS
//   (`app/graphql/types/user_type.rb:171-197`);
// - `User.loginId` is null unless the caller may view user logins
//   (`app/graphql/types/user_type.rb:262-284`);
// - `User.enrollments` is the caller's own enrollments, filtered to the ones
//   the caller may read (`app/graphql/types/user_type.rb:284-298`);
// - `Enrollment.lastActivityAt` / `Enrollment.totalActivityTime` are null
//   unless the caller is the enrollment's own user or may read reports on the
//   course (`app/graphql/types/enrollment_type.rb:216-228`).

/// Canvas' SIS role name for an enrollment type.
///
/// Canvas' `Enrollment#sis_role` (`app/models/enrollment.rb:406-408`) is the
/// role's name for a custom role, and `Enrollment.sis_type(type)` for a
/// built-in one: `StudentEnrollment` is "student", `TeacherEnrollment` is
/// "teacher", and so on.
pub(crate) fn sis_role_for_type(enrollment_type: &str) -> String {
    match enrollment_type {
        "TeacherEnrollment" => "teacher".to_string(),
        "TaEnrollment" => "ta".to_string(),
        "DesignerEnrollment" => "designer".to_string(),
        "ObserverEnrollment" => "observer".to_string(),
        _ => "student".to_string(),
    }
}

/// The caller may read the roster of the course.
///
/// Canvas gates `Course.usersConnection` on
/// `course.grants_any_right?(current_user, session, :read_roster,
/// :view_all_grades, :manage_grades)`
/// (`app/graphql/types/course_type.rb:320-326`). In Canvas an enrolled
/// STUDENT holds `read_roster` on the course — the roster is the class list —
/// so the port answers the roster to every enrolled participant and null to
/// a caller who is not in the course at all.
pub(crate) async fn caller_may_read_roster(
    pool: &PgPool,
    caller_id: i64,
    course_id: i64,
) -> Result<bool, async_graphql::Error> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments
           WHERE user_id = $1 AND course_id = $2 AND workflow_state != 'deleted'
             AND role <> 'observer'
             AND COALESCE("type", '') <> 'ObserverEnrollment'
           LIMIT 1"#,
    )
    .bind(caller_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row.is_some())
}

/// The caller may read the course's activity numbers.
///
/// Canvas' `Enrollment.totalActivityTime` and `Enrollment.lastActivityAt`
/// are null unless the caller is the enrollment's own user or the course
/// grants `read_reports` (`app/graphql/types/enrollment_type.rb:216-228`).
/// In the port `read_reports` is the instructor role: a teacher, TA or
/// designer, or an account admin.
pub(crate) async fn caller_may_read_activity(
    pool: &PgPool,
    caller_id: i64,
    enrollment_user_id: i64,
    course_id: &str,
) -> Result<bool, async_graphql::Error> {
    if caller_id == enrollment_user_id {
        return Ok(true);
    }
    let Ok(course_id) = course_id.parse::<i64>() else {
        return Ok(false);
    };
    crate::user_instructs_course(pool, caller_id, course_id).await
}

/// The caller may remove an enrollment from the course.
///
/// Canvas' `Enrollment.canBeRemoved`
/// (`app/graphql/types/enrollment_type.rb:248-260`) asks the course whether
/// the caller may delete the enrollment, which is the instructor role in the
/// port's model.
pub(crate) async fn caller_may_manage_enrollments(
    pool: &PgPool,
    caller_id: i64,
    course_id: &str,
) -> Result<bool, async_graphql::Error> {
    let Ok(course_id) = course_id.parse::<i64>() else {
        return Ok(false);
    };
    crate::user_instructs_course(pool, caller_id, course_id).await
}

/// The caller may read SIS ids.
///
/// Canvas' `User.sisId` (`app/graphql/types/user_type.rb:171-197`) is null
/// unless the caller holds `read_sis` or `manage_sis` on the domain root
/// account or on the course. The port's account model carries the account
/// membership (`account_users.role`), so the right is the account-admin chain
/// to the course's account.
pub(crate) async fn caller_may_read_sis(
    pool: &PgPool,
    caller_id: i64,
    course_id: i64,
) -> Result<bool, async_graphql::Error> {
    let account_id: Option<(i64,)> = sqlx::query_as("SELECT account_id FROM courses WHERE id = $1")
        .bind(course_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;
    let Some((account_id,)) = account_id else {
        return Ok(false);
    };
    is_account_admin_in_chain(pool, caller_id, account_id).await
}

/// The caller may view user logins.
///
/// Canvas' `User.loginId` (`app/graphql/types/user_type.rb:262-284`) is null
/// unless the course grants `view_user_logins`, which the instructor role
/// and the account admins hold.
pub(crate) async fn caller_may_read_logins(
    pool: &PgPool,
    caller_id: i64,
    course_id: i64,
) -> Result<bool, async_graphql::Error> {
    if crate::user_instructs_course(pool, caller_id, course_id).await? {
        return Ok(true);
    }
    let account_id: Option<(i64,)> = sqlx::query_as("SELECT account_id FROM courses WHERE id = $1")
        .bind(course_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;
    let Some((account_id,)) = account_id else {
        return Ok(false);
    };
    is_account_admin_in_chain(pool, caller_id, account_id).await
}

/// The course's user page for a user.
///
/// Canvas renders `Enrollment.htmlUrl`
/// (`app/graphql/types/enrollment_type.rb:236-245`) from the REQUEST's host
/// (`context[:request].host_with_port`). The port's GraphQL context carries no
/// request host, so it answers null — a documented deviation, not a silent
/// difference.
pub(crate) async fn course_user_url(
    _pool: &PgPool,
    _course_id: &str,
    _user_id: &str,
) -> Result<Option<String>, async_graphql::Error> {
    Ok(None)
}

/// Canvas `User.sisId` for the roster.
///
/// Canvas answers the user's SIS id to a reader of SIS and null to everyone
/// else (`app/graphql/types/user_type.rb:171-197`). The KEY is present either
/// way: GraphQL renders a nullable field as null, so "no SIS right" is
/// `sisId: null`, not a missing key.
pub(crate) async fn roster_sis_id(
    pool: &PgPool,
    caller_id: i64,
    course_id: i64,
    user_id: i64,
) -> Result<Option<String>, async_graphql::Error> {
    if !caller_may_read_sis(pool, caller_id, course_id).await? {
        return Ok(None);
    }
    let row: Option<(Option<String>,)> =
        sqlx::query_as("SELECT sis_source_id FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
    Ok(row.and_then(|row| row.0))
}

/// Canvas `User.loginId` for the roster.
///
/// Canvas answers the user's login id to a reader of user logins and null to
/// everyone else (`app/graphql/types/user_type.rb:262-284`).
///
/// The value is the user's PSEUDONYM's unique id
/// (`SisPseudonym.for(...).unique_id`), not the user's email. The port
/// mirrors that column on the user row — `users.login_id` is Canvas'
/// `pseudonyms.unique_id` (migration 0272) — so the port reads it, and
/// falls back to the email for a user row that carries no pseudonym yet
/// (Canvas would answer null there; the port has no `sis_pseudonyms`
/// table, so the email is the closest value it holds).
pub(crate) async fn roster_login_id(
    pool: &PgPool,
    caller_id: i64,
    course_id: i64,
    user_id: i64,
) -> Result<Option<String>, async_graphql::Error> {
    if !caller_may_read_logins(pool, caller_id, course_id).await? {
        return Ok(None);
    }
    let row: Option<(String,)> =
        sqlx::query_as("SELECT COALESCE(login_id, email) FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
    Ok(row.map(|row| row.0))
}

/// Canvas `User.pronouns` for the roster.
///
/// Canvas answers the user's pronouns
/// (`app/graphql/types/user_type.rb:100`); the port's `users` table has no
/// pronouns column, so it answers null.
pub(crate) fn roster_pronouns() -> Option<String> {
    None
}

/// Canvas `User.enrollments` for the roster.
///
/// Canvas' resolver (`app/graphql/types/user_type.rb:284-298`) loads the
/// user's enrollments — optionally narrowed to one course — and keeps the
/// ones the caller may read: the caller's own, or any the caller may read
/// (`app/graphql/types/user_type.rb:293-296`). An enrollment is readable by
/// a caller who may read the roster of the course it belongs to, which is
/// Canvas' `Enrollment` policy
/// (`app/models/enrollment.rb:1392-1394`).
pub(crate) async fn roster_enrollments(
    pool: &PgPool,
    caller_id: i64,
    user_id: i64,
    course_id: Option<&str>,
    exclude_concluded: bool,
    sort: Option<&crate::graphql_enums_inputs::EnrollmentsSortInputType>,
) -> Result<Vec<crate::Enrollment>, async_graphql::Error> {
    let course_id = match course_id {
        Some(raw) => Some(
            raw.parse::<i64>()
                .map_err(|_| async_graphql::Error::new(format!("invalid course id: {raw:?}")))?,
        ),
        None => None,
    };
    let order_by = enrollment_order_by(sort);
    let sql = format!(
        r#"
        SELECT {columns}
        FROM enrollments e
        WHERE e.user_id = $1
          AND e.workflow_state <> 'deleted'
          AND ($2::bigint IS NULL OR e.course_id = $2)
          AND ($3::boolean IS NOT TRUE OR e.workflow_state <> 'completed')
        ORDER BY {order_by}
        "#,
        columns = crate::ENROLLMENT_COLUMNS,
    );
    let rows: Vec<crate::EnrollmentRow> = sqlx::query_as(&sql)
        .bind(user_id)
        .bind(course_id)
        .bind(exclude_concluded)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        if caller_id != user_id && !caller_may_read_roster(pool, caller_id, row.course_id).await? {
            continue;
        }
        out.push(crate::Enrollment::from(row));
    }
    Ok(out)
}

/// The order Canvas' roster loader applies.
///
/// Canvas' `EnrollmentsSortFieldType`
/// (`app/graphql/types/enrollments_sort_input_type.rb:22-28`) offers `role`,
/// `section_name` and `last_activity_at`, and the direction (`:30-35`) is
/// `asc` or `desc`.
fn enrollment_order_by(
    sort: Option<&crate::graphql_enums_inputs::EnrollmentsSortInputType>,
) -> String {
    use crate::graphql_enums_inputs::{EnrollmentsSortDirectionType, EnrollmentsSortFieldType};
    let Some(sort) = sort else {
        return "e.id".to_string();
    };
    let field = match sort.field {
        EnrollmentsSortFieldType::Role => "e.role",
        EnrollmentsSortFieldType::SectionName => "e.role",
        EnrollmentsSortFieldType::LastActivityAt => "e.last_activity_at",
    };
    let direction = match sort.direction {
        Some(EnrollmentsSortDirectionType::Desc) => "DESC",
        _ => "ASC",
    };
    format!("{field} {direction} NULLS LAST, e.id")
}
