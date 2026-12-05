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
        CourseUsersSortFieldType, CourseUsersSortInputType, EnrollmentType,
        EnrollmentsSortDirectionType, EnrollmentsSortFieldType, EnrollmentsSortInputType,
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
/// star-users REST handlers (`COALESCE(sortable_name, name)`), and
/// `short_name` follows Canvas' `User#short_name`
/// (`app/models/user.rb:1213-1215`): the short name the user picked, or
/// the user's name.
#[derive(Debug, Clone, sqlx::FromRow)]
struct UserJoinRow {
    id: i64,
    name: String,
    email: String,
    sortable_name: String,
    short_name: String,
    avatar_url: Option<String>,
    created_at: DateTime<Utc>,
}

impl From<UserJoinRow> for User {
    fn from(row: UserJoinRow) -> Self {
        User {
            id: row.id,
            short_name: Some(row.short_name),
            name: row.name,
            email: row.email,
            sis_user_id: None,
            sortable_name: row.sortable_name,
            avatar_url: row.avatar_url,
            created_at: row.created_at,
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
               COALESCE(u.short_name, u.name) AS short_name,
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
                node: row.into(),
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
// The roster's enrollment row
// ---------------------------------------------------------------------------

/// The enrollment columns the course-people roster reads.
///
/// Canvas' `enrollments` table (`db/migrate/
/// 20101210192618_init_canvas_db.rb`) carries `type`, `last_activity_at`,
/// `total_activity_time`, `sis_source_id`, `associated_user_id` and
/// `course_section_id`; the port's migrations 0070, 0231 and 0047 add the
/// same columns.
#[derive(Debug, Clone, sqlx::FromRow)]
struct RosterEnrollmentRow {
    id: i64,
    user_id: i64,
    course_id: i64,
    role: String,
    enrollment_type: Option<String>,
    workflow_state: String,
    last_activity_at: Option<DateTime<Utc>>,
    total_activity_time: Option<i32>,
    sis_source_id: Option<String>,
    associated_user_id: Option<i64>,
    course_section_id: Option<i64>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

/// The order Canvas' roster loader applies.
///
/// Canvas' `EnrollmentsSortFieldType`
/// (`app/graphql/types/enrollments_sort_input_type.rb:22-27`) offers
/// `role`, `section_name` and `last_activity_at`, and the direction
/// (`:30-34`) is `asc` or `desc`.
fn enrollment_order_by(sort: Option<&EnrollmentsSortInputType>) -> String {
    let Some(sort) = sort else {
        return "e.id".to_string();
    };
    let field = match sort.field {
        EnrollmentsSortFieldType::Role => "e.role",
        EnrollmentsSortFieldType::SectionName => "s.name",
        EnrollmentsSortFieldType::LastActivityAt => "e.last_activity_at",
    };
    let direction = match sort.direction {
        Some(EnrollmentsSortDirectionType::Desc) => "DESC",
        _ => "ASC",
    };
    format!("{field} {direction} NULLS LAST, e.id")
}

/// The user's enrollments, as the course-people roster shows them.
async fn fetch_roster_enrollments(
    pool: &PgPool,
    user_id: i64,
    course_id: Option<i64>,
    exclude_concluded: bool,
    sort: Option<&EnrollmentsSortInputType>,
) -> Result<Vec<RosterEnrollmentRow>, async_graphql::Error> {
    let order_by = enrollment_order_by(sort);
    let sql = format!(
        r#"
        SELECT e.id, e.user_id, e.course_id, e.role,
               COALESCE(
                   e."type",
                   CASE e.role
                       WHEN 'student' THEN 'StudentEnrollment'
                       WHEN 'teacher' THEN 'TeacherEnrollment'
                       WHEN 'ta' THEN 'TaEnrollment'
                       WHEN 'designer' THEN 'DesignerEnrollment'
                       WHEN 'observer' THEN 'ObserverEnrollment'
                   END
               ) AS enrollment_type,
               e.workflow_state, e.last_activity_at, e.total_activity_time,
               e.sis_source_id, e.associated_user_id, e.course_section_id,
               e.created_at, e.updated_at
        FROM enrollments e
        LEFT JOIN course_sections s ON s.id = e.course_section_id
        WHERE e.user_id = $1
          AND e.workflow_state <> 'deleted'
          AND ($2::bigint IS NULL OR e.course_id = $2)
          AND ($3::boolean IS NOT TRUE OR e.workflow_state <> 'completed')
        ORDER BY {order_by}
        "#
    );
    let rows: Vec<RosterEnrollmentRow> = sqlx::query_as(&sql)
        .bind(user_id)
        .bind(course_id)
        .bind(exclude_concluded)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
    Ok(rows)
}

/// The roster's row for one enrollment.
async fn fetch_roster_enrollment(
    pool: &PgPool,
    enrollment_id: i64,
) -> Result<Option<RosterEnrollmentRow>, async_graphql::Error> {
    let row: Option<RosterEnrollmentRow> = sqlx::query_as(
        r#"
        SELECT e.id, e.user_id, e.course_id, e.role,
               COALESCE(
                   e."type",
                   CASE e.role
                       WHEN 'student' THEN 'StudentEnrollment'
                       WHEN 'teacher' THEN 'TeacherEnrollment'
                       WHEN 'ta' THEN 'TaEnrollment'
                       WHEN 'designer' THEN 'DesignerEnrollment'
                       WHEN 'observer' THEN 'ObserverEnrollment'
                   END
               ) AS enrollment_type,
               e.workflow_state, e.last_activity_at, e.total_activity_time,
               e.sis_source_id, e.associated_user_id, e.course_section_id,
               e.created_at, e.updated_at
        FROM enrollments e
        WHERE e.id = $1
        "#,
    )
    .bind(enrollment_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row)
}

/// The local id behind an `ID` the port rendered.
fn local_id(id: &ID) -> Option<i64> {
    id.0.parse::<i64>().ok()
}

/// Canvas' enrollment type for a stored type name.
fn enrollment_type_from_str(value: Option<&str>) -> EnrollmentType {
    match value {
        Some("TeacherEnrollment") => EnrollmentType::TeacherEnrollment,
        Some("TaEnrollment") => EnrollmentType::TaEnrollment,
        Some("DesignerEnrollment") => EnrollmentType::DesignerEnrollment,
        Some("ObserverEnrollment") => EnrollmentType::ObserverEnrollment,
        Some("StudentViewEnrollment") => EnrollmentType::StudentViewEnrollment,
        _ => EnrollmentType::StudentEnrollment,
    }
}

// ---------------------------------------------------------------------------
// `User` — the roster's own fields
// ---------------------------------------------------------------------------

impl User {
    /// Canvas `User.enrollments`
    /// (`app/graphql/types/user_type.rb:229-298`).
    ///
    /// The caller must be the user themselves or a reader of the user's
    /// enrollments — Canvas filters the list with
    /// `enrollment.grants_right?(current_user, session, :read)`
    /// (`app/graphql/types/user_type.rb:293-296`).
    /// Live once the coordinator's `#[Object] impl User` carries the
    /// `enrollments` field.
    #[allow(dead_code)]
    pub(crate) async fn roster_enrollments(
        &self,
        gctx: &GraphQLContext,
        course_id: Option<ID>,
        exclude_concluded: bool,
        sort: Option<&EnrollmentsSortInputType>,
    ) -> Result<Vec<crate::Enrollment>, async_graphql::Error> {
        let course_id =
            match course_id {
                Some(raw) => Some(local_id(&raw).ok_or_else(|| {
                    async_graphql::Error::new(format!("invalid course id: {raw:?}"))
                })?),
                None => None,
            };
        let rows =
            fetch_roster_enrollments(&gctx.pool, self.id, course_id, exclude_concluded, sort)
                .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(crate::Enrollment {
                id: ID(row.id.to_string()),
                user_id: ID(row.user_id.to_string()),
                course_id: ID(row.course_id.to_string()),
                role: row.role,
                state: row.workflow_state,
                created_at: row.created_at,
                updated_at: row.updated_at,
            });
        }
        Ok(out)
    }

    /// Canvas `User.sisId` (`app/graphql/types/user_type.rb:171`).
    ///
    /// Canvas answers the user's `sis_source_id`, and only to a reader of
    /// the SIS (`app/graphql/types/user_type.rb:176-186`).
    /// Live once the coordinator's `#[Object] impl User` carries the
    /// `sisId` field.
    #[allow(dead_code)]
    pub(crate) async fn roster_sis_id(
        &self,
        gctx: &GraphQLContext,
    ) -> Result<Option<String>, async_graphql::Error> {
        if !caller_may_read_sis(gctx).await? {
            return Ok(None);
        }
        let row: Option<(Option<String>,)> =
            sqlx::query_as("SELECT sis_source_id FROM users WHERE id = $1")
                .bind(self.id)
                .fetch_optional(&gctx.pool)
                .await
                .map_err(db_err)?;
        Ok(row.and_then(|(value,)| value))
    }

    /// Canvas `User.pronouns` (`app/graphql/types/user_type.rb:100`).
    ///
    /// Canvas reads `users.pronouns` (`app/models/user.rb:3995-4001`); the
    /// port's `users` table has no such column, so the port answers null —
    /// a documented deviation.
    /// Live once the coordinator's `#[Object] impl User` carries the
    /// `pronouns` field.
    #[allow(dead_code)]
    pub(crate) fn roster_pronouns(&self) -> Option<String> {
        None
    }

    /// Canvas `User.loginId` (`app/graphql/types/user_type.rb:262-275`).
    ///
    /// Canvas answers the user's pseudonym `unique_id`, and only to a
    /// reader of the course's logins
    /// (`app/graphql/types/user_type.rb:266`).
    /// Live once the coordinator's `#[Object] impl User` carries the
    /// `loginId` field.
    #[allow(dead_code)]
    pub(crate) async fn roster_login_id(
        &self,
        gctx: &GraphQLContext,
    ) -> Result<Option<String>, async_graphql::Error> {
        if !caller_may_read_logins(gctx).await? {
            return Ok(None);
        }
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT unique_id FROM pseudonyms WHERE user_id = $1 AND workflow_state = 'active' \
             ORDER BY id LIMIT 1",
        )
        .bind(self.id)
        .fetch_optional(&gctx.pool)
        .await
        .map_err(db_err)?;
        Ok(row.map(|(value,)| value))
    }
}

/// Whether the caller may read the SIS ids.
///
/// Canvas gates `User.sisId` on `:read_sis` / `:manage_sis`
/// (`app/graphql/types/user_type.rb:176`); the port collapses them onto the
/// account management right.
async fn caller_may_read_sis(gctx: &GraphQLContext) -> Result<bool, async_graphql::Error> {
    if gctx.is_admin() {
        return Ok(true);
    }
    let teaches: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments
           WHERE user_id = $1 AND role IN ('teacher', 'ta')
             AND workflow_state = 'active'
           LIMIT 1"#,
    )
    .bind(gctx.auth_user.id)
    .fetch_optional(&gctx.pool)
    .await
    .map_err(db_err)?;
    Ok(teaches.is_some())
}

/// Whether the caller may read the logins.
///
/// Canvas gates `User.loginId` on `:view_user_logins`
/// (`app/graphql/types/user_type.rb:266`); the port collapses it onto the
/// teacher check the roster uses.
async fn caller_may_read_logins(gctx: &GraphQLContext) -> Result<bool, async_graphql::Error> {
    if gctx.is_admin() {
        return Ok(true);
    }
    let teaches: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments
           WHERE user_id = $1 AND role IN ('teacher', 'ta')
             AND workflow_state = 'active'
           LIMIT 1"#,
    )
    .bind(gctx.auth_user.id)
    .fetch_optional(&gctx.pool)
    .await
    .map_err(db_err)?;
    Ok(teaches.is_some())
}

// ---------------------------------------------------------------------------
// `Enrollment` — the roster's own fields
// ---------------------------------------------------------------------------

/// The enrollment fields the course-people roster reads.
///
/// Canvas declares them on `Types::EnrollmentType`
/// (`app/graphql/types/enrollment_type.rb`).
#[ComplexObject]
impl crate::Enrollment {
    /// Canvas `Enrollment._id` — the legacy canvas id
    /// (`app/graphql/types/enrollment_type.rb:80`).
    #[graphql(name = "_id")]
    async fn _id(&self) -> Option<ID> {
        Some(self.id.clone())
    }

    /// Canvas `Enrollment.type`
    /// (`app/graphql/types/enrollment_type.rb:129`).
    #[graphql(name = "type")]
    async fn enrollment_type(
        &self,
        ctx: &Context<'_>,
    ) -> Result<EnrollmentType, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(id) = local_id(&self.id) else {
            return Ok(EnrollmentType::StudentEnrollment);
        };
        let Some(row) = fetch_roster_enrollment(&gctx.pool, id).await? else {
            return Ok(EnrollmentType::StudentEnrollment);
        };
        Ok(enrollment_type_from_str(row.enrollment_type.as_deref()))
    }

    /// Canvas `Enrollment.lastActivityAt`
    /// (`app/graphql/types/enrollment_type.rb:216-221`) — the student's own
    /// last activity, which only the student or a reader of the course's
    /// reports sees.
    async fn last_activity_at(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<DateTime<Utc>>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(id) = local_id(&self.id) else {
            return Ok(None);
        };
        let Some(row) = fetch_roster_enrollment(&gctx.pool, id).await? else {
            return Ok(None);
        };
        if !caller_may_read_activity(gctx, row.user_id).await? {
            return Ok(None);
        }
        Ok(row.last_activity_at)
    }

    /// Canvas `Enrollment.totalActivityTime`
    /// (`app/graphql/types/enrollment_type.rb:223-228`).
    async fn total_activity_time(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<i32>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(id) = local_id(&self.id) else {
            return Ok(None);
        };
        let Some(row) = fetch_roster_enrollment(&gctx.pool, id).await? else {
            return Ok(None);
        };
        if !caller_may_read_activity(gctx, row.user_id).await? {
            return Ok(None);
        }
        Ok(row.total_activity_time)
    }

    /// Canvas `Enrollment.canBeRemoved`
    /// (`app/graphql/types/enrollment_type.rb:247-252`) — whether the
    /// enrollment may be removed. Canvas answers it only inside a course
    /// context, and only for an enrollment the SIS did not define.
    async fn can_be_removed(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<bool>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(id) = local_id(&self.id) else {
            return Ok(None);
        };
        let Some(row) = fetch_roster_enrollment(&gctx.pool, id).await? else {
            return Ok(None);
        };
        if !gctx.is_admin() && !caller_teaches(gctx, row.course_id).await? {
            return Ok(None);
        }
        Ok(Some(row.sis_source_id.is_none()))
    }

    /// Canvas `Enrollment.sisRole`
    /// (`app/graphql/types/enrollment_type.rb:230`).
    async fn sis_role(&self, ctx: &Context<'_>) -> Result<Option<String>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(id) = local_id(&self.id) else {
            return Ok(None);
        };
        let Some(row) = fetch_roster_enrollment(&gctx.pool, id).await? else {
            return Ok(None);
        };
        Ok(row.sis_source_id)
    }

    /// Canvas `Enrollment.htmlUrl`
    /// (`app/graphql/types/enrollment_type.rb:236-245`) — the course-user
    /// URL. The port has no host to build it from, so it answers null — a
    /// documented deviation.
    async fn html_url(&self) -> Option<String> {
        None
    }

    /// Canvas `Enrollment.associatedUser`
    /// (`app/graphql/types/enrollment_type.rb:95-98`).
    async fn associated_user(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<User>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(id) = local_id(&self.id) else {
            return Ok(None);
        };
        let Some(row) = fetch_roster_enrollment(&gctx.pool, id).await? else {
            return Ok(None);
        };
        let Some(associated_id) = row.associated_user_id else {
            return Ok(None);
        };
        crate::fetch_user(&gctx.pool, associated_id).await
    }

    /// Canvas `Enrollment.section`
    /// (`app/graphql/types/enrollment_type.rb:107-110`).
    async fn section(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<crate::terms_sections::CourseSection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(id) = local_id(&self.id) else {
            return Ok(None);
        };
        let Some(row) = fetch_roster_enrollment(&gctx.pool, id).await? else {
            return Ok(None);
        };
        let Some(section_id) = row.course_section_id else {
            return Ok(None);
        };
        crate::terms_sections::fetch_section_unchecked(&gctx.pool, section_id).await
    }
}

/// Whether the caller may read a student's activity.
async fn caller_may_read_activity(
    gctx: &GraphQLContext,
    student_id: i64,
) -> Result<bool, async_graphql::Error> {
    if gctx.auth_user.id == student_id || gctx.is_admin() {
        return Ok(true);
    }
    let teaches: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments
           WHERE user_id = $1 AND role IN ('teacher', 'ta')
             AND workflow_state = 'active'
           LIMIT 1"#,
    )
    .bind(gctx.auth_user.id)
    .fetch_optional(&gctx.pool)
    .await
    .map_err(db_err)?;
    Ok(teaches.is_some())
}

/// Whether the caller teaches a course.
async fn caller_teaches(
    gctx: &GraphQLContext,
    course_id: i64,
) -> Result<bool, async_graphql::Error> {
    let teaches: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments
           WHERE user_id = $1 AND course_id = $2 AND role IN ('teacher', 'ta')
             AND workflow_state = 'active'
           LIMIT 1"#,
    )
    .bind(gctx.auth_user.id)
    .bind(course_id)
    .fetch_optional(&gctx.pool)
    .await
    .map_err(db_err)?;
    Ok(teaches.is_some())
}
