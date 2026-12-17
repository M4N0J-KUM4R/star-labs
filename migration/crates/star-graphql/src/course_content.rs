//! Canvas' course-content LIST forms on `Course`, and the section
//! connection the pinned `GetCourseQuery` selects.
//!
//! The pinned frontend operation `GetCourseQuery`
//! (`ui/features/discussion_topic_edit_v2/graphql/Queries.js:34-40`, with
//! `Course.fragment` from `ui/features/discussion_topic_edit_v2/graphql/
//! Course.js`) selects the list forms NEXT TO the connection forms the port
//! already answered:
//!
//! ```graphql
//! fragment EditV2Course on Course {
//!   _id
//!   id
//!   name
//!   groupSets { ...EditV2GroupSet }
//!   assignmentGroupsConnection { nodes { ...EditV2AssignmentGroup } }
//!   assignmentGroups { ...EditV2AssignmentGroup }
//!   usersConnection(filter: {enrollmentTypes: StudentEnrollment,
//!                             enrollmentStates: active}) { nodes { _id name } }
//!   groupSetsConnection { nodes { ...EditV2GroupSet } }
//!   sectionsConnection { nodes { _id name } }
//! }
//! ```
//!
//! Canvas' field sets, all from `app/graphql/types/course_type.rb`:
//!
//! * `assignmentGroups` (`:174-181`) — `[AssignmentGroupType]`, resolved
//!   from `object.assignment_groups` with `workflow_state: "available"`;
//!   the association is ordered by `assignment_groups.position` and then
//!   the unicode collation of the name (`app/models/course.rb:217`).
//! * `groupSets` (`:537-543`) — `[GroupSetType]`, resolved through
//!   `get_group_sets` (`:509-528`).
//! * `sectionsConnection` (`:246-261`) — `SectionType.connection_type`
//!   over `course.active_course_sections` (`app/models/course.rb:96`,
//!   `workflow_state: "active"`), ordered by the unicode collation of the
//!   name, narrowed by the `CourseSectionsFilter` (`:133-141`).
//! * `outcomeProficiency` (`:218-223`) — `OutcomeProficiencyType`, read
//!   from `course.resolved_outcome_proficiency`
//!   (`app/models/course.rb:4864-4866`).
//!
//! The port keeps its own conventions where Canvas' are not reproducible:
//! the cursor is the port's opaque row-id cursor and the name order uses
//! the database's own collation, because the port's Postgres carries no
//! `ucs_basic` collation to spell Canvas'
//! `AssignmentGroup.best_unicode_collation_key` with.

use async_graphql::{ComplexObject, Context, Error, SimpleObject};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::graphql_enums_inputs::CourseSectionsFilter;
use crate::groups::{GroupSet, GroupSetConnection, GroupSetEdge};
use crate::root_types::AssignmentGroup;
use crate::terms_sections::CourseSection;
use crate::{db_err, decode_cursor, encode_cursor, PageInfo, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE};

// ---------------------------------------------------------------------------
// Section connection
// ---------------------------------------------------------------------------

/// Canvas `SectionType.connection_type`'s edge — `SectionEdge`.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(name = "SectionEdge")]
pub struct SectionEdge {
    pub cursor: String,
    pub node: CourseSection,
}

/// Canvas `SectionType.connection_type` — `SectionConnection`.
///
/// Canvas declares `edges: [SectionEdge]`, `nodes: [Section]` and
/// `pageInfo: PageInfo!` on every relay connection; the port's `nodes` is
/// the same list as its `edges`, like every other connection in the crate.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(name = "SectionConnection")]
#[graphql(complex)]
pub struct SectionConnection {
    pub edges: Vec<SectionEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl SectionConnection {
    /// Canvas `SectionConnection.nodes` — `nodes: [Section]`.
    async fn nodes(&self) -> Option<Vec<Option<CourseSection>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, sqlx::FromRow)]
struct AssignmentGroupRow {
    id: i64,
    course_id: i64,
    name: String,
    position: i32,
    group_weight: f64,
    workflow_state: String,
    drop_lowest: Option<i32>,
    drop_highest: Option<i32>,
    never_drop: Option<Vec<i64>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct GroupSetRow {
    id: i64,
    name: String,
    self_signup: Option<String>,
    group_limit: Option<i32>,
    auto_leader: Option<String>,
    non_collaborative: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct CourseSectionRow {
    id: i64,
    course_id: i64,
    name: String,
    start_at: Option<DateTime<Utc>>,
    end_at: Option<DateTime<Utc>>,
    workflow_state: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Course.assignmentGroups
// ---------------------------------------------------------------------------

/// Canvas `Course.assignmentGroups`
/// (`app/graphql/types/course_type.rb:174-181`).
///
/// Canvas resolves it from `object.assignment_groups` — the association is
/// ordered by `assignment_groups.position` and then the unicode collation
/// of the name (`app/models/course.rb:217`) — and keeps only the groups
/// whose `workflow_state` is `"available"`. The port's assignment groups
/// carry only `available` and `deleted` (`0025_assignment_groups.sql`), so
/// this is the same set Canvas sees.
///
/// The list form is not paginated in Canvas, so the port reads the whole
/// set; the connection form keeps the port's page.
pub(crate) async fn fetch_course_assignment_groups(
    pool: &PgPool,
    course_id: i64,
) -> Result<Vec<AssignmentGroup>, Error> {
    let rows: Vec<AssignmentGroupRow> = sqlx::query_as(
        r#"
        SELECT g.id, g.course_id, g.name, g.position,
               g.group_weight::float8 AS group_weight,
               g.workflow_state,
               r.drop_lowest, r.drop_highest, r.never_drop,
               g.created_at, g.updated_at
        FROM assignment_groups g
        LEFT JOIN assignment_group_rules r ON r.assignment_group_id = g.id
        WHERE g.course_id = $1
          AND g.workflow_state = 'available'
        ORDER BY g.position, g.name, g.id
        "#,
    )
    .bind(course_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    Ok(rows
        .into_iter()
        .map(|row| AssignmentGroup {
            id: row.id,
            course_id: row.course_id,
            name: row.name,
            position: row.position,
            group_weight: row.group_weight,
            workflow_state: row.workflow_state,
            drop_lowest: row.drop_lowest,
            drop_highest: row.drop_highest,
            never_drop: row.never_drop,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Course.groupSets
// ---------------------------------------------------------------------------

/// Canvas `Course.groupSets` (`app/graphql/types/course_type.rb:537-543`),
/// resolved through `get_group_sets` (`app/graphql/types/course_type.rb:
/// 509-528`).
///
/// Canvas' gate and its filter, in Canvas' own order:
///
/// * `can_manage_groups` is a course right
///   (`manage_groups_add` / `manage_groups_manage` / `manage_groups_delete`,
///   `app/models/role_override.rb:82`); `can_manage_tags` is its tag
///   counterpart (`:107`). A caller with NEITHER gets `[]` — the field is
///   empty, not null.
/// * The base set is `GroupCategory.where(context: course, role: nil).active`
///   (`app/models/group_category.rb:113`) — the `role: nil` is what keeps
///   TAGS out of the course's group sets.
/// * A caller with `manage_groups` gets the COLLABORATIVE sets
///   (`group_category.rb:114`); a caller with `manage_tags` only gets the
///   non-collaborative ones, and `[]` unless `include_non_collaborative`
///   is true (`course_type.rb:517-523`).
///
/// The port has no tag-management surface, so `can_manage_tags` is false
/// and the port's rule is Canvas' `manage_groups` branch: the
/// collaborative sets for a caller who may manage groups, `[]` for
/// everybody else. The gate itself is applied by the caller, because
/// Canvas applies it before the query runs.
pub(crate) async fn fetch_course_group_sets(
    pool: &PgPool,
    course_id: i64,
    include_non_collaborative: bool,
) -> Result<Vec<GroupSet>, Error> {
    let rows: Vec<GroupSetRow> = sqlx::query_as(
        r#"
        SELECT id, name, self_signup, group_limit,
               auto_leader, non_collaborative, created_at, updated_at
        FROM group_categories
        WHERE course_id = $1
          AND workflow_state <> 'deleted'
          AND role IS NULL
          AND non_collaborative = FALSE
        ORDER BY id
        "#,
    )
    .bind(course_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    // `include_non_collaborative` is Canvas' argument
    // (`course_type.rb:539-541`). It only widens the answer for a caller
    // who holds `manage_tags` and NOT `manage_groups`
    // (`course_type.rb:517-523`); Canvas' `manage_groups` branch keeps the
    // collaborative sets whatever the argument says (`course_type.rb:520-
    // 521`). The port's caller can only hold `manage_groups`, so the
    // argument cannot change the answer — exactly as in Canvas.
    let _ = include_non_collaborative;

    Ok(rows
        .into_iter()
        .map(|row| GroupSet {
            id: row.id,
            name: row.name,
            self_signup: row.self_signup,
            group_limit: row.group_limit,
            auto_leader: row.auto_leader,
            non_collaborative: row.non_collaborative,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
        .collect())
}

/// The EMPTY group-set connection — Canvas' answer to a caller with no
/// `manage_groups_*` right.
///
/// Canvas' `get_group_sets` returns `[]` (`course_type.rb:513-515`), and a
/// relay connection over an empty collection answers no edges and no
/// cursors. `has_previous_page` follows the port's own rule: a connection
/// entered with an `after` cursor may have items before the window.
pub(crate) fn empty_group_set_connection(resumed: bool) -> GroupSetConnection {
    GroupSetConnection {
        edges: Vec::new(),
        page_info: PageInfo::new(false, resumed, None, None),
    }
}

/// Keep only the COLLABORATIVE group sets of a connection.
///
/// Canvas' `get_group_sets` hands a course manager the collaborative group
/// sets (`group_category.rb:114`) — the non-collaborative ones are the
/// account's TAGS, which `role: nil` already excludes from the course's
/// sets (`course_type.rb:510`). The port's connection fetch reads the
/// course's group categories without that filter, so the filter is applied
/// here, where the connection is handed back.
pub(crate) fn keep_collaborative_group_sets(
    connection: GroupSetConnection,
    include_non_collaborative: bool,
) -> GroupSetConnection {
    // The same rule as the list form: `include_non_collaborative` reaches
    // only Canvas' `manage_tags` branch (`course_type.rb:517-523`), and the
    // port's caller can only hold `manage_groups`.
    let _ = include_non_collaborative;

    let edges: Vec<GroupSetEdge> = connection
        .edges
        .into_iter()
        .filter(|edge| !edge.node.non_collaborative)
        .collect();
    GroupSetConnection {
        edges,
        page_info: connection.page_info,
    }
}

// ---------------------------------------------------------------------------
// Course.sectionsConnection
// ---------------------------------------------------------------------------

/// Canvas `Course.sectionsConnection`
/// (`app/graphql/types/course_type.rb:246-261`).
///
/// Canvas resolves it over `course.active_course_sections`
/// (`app/models/course.rb:96`, `workflow_state: "active"`), ordered by the
/// unicode collation of the name, and narrows it with the
/// `CourseSectionsFilter` when the caller passes one.
///
/// The filter's `assignment_id` names an assignment of THIS course: Canvas
/// looks it up in `assignment_scope_for_context(course).active`
/// (`app/models/abstract_assignment.rb:3517`, `where.not(workflow_state:
/// "deleted")`) and raises `assignment not found` when it is not there
/// (`course_type.rb:259-261`). When the assignment is
/// `only_visible_to_overrides?`, Canvas keeps only the sections of the
/// students its overrides assign (`app/models/abstract_assignment.rb:
/// 132-133`).
pub(crate) async fn fetch_course_sections(
    pool: &PgPool,
    course_id: i64,
    filter: Option<&CourseSectionsFilter>,
    first: Option<i32>,
    after: Option<&str>,
) -> Result<SectionConnection, Error> {
    let page_size = first.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;
    let after_id = match after {
        None => None,
        Some(cursor) => Some(decode_cursor(cursor).ok_or_else(|| Error::new("invalid cursor"))?),
    };

    // The filter's assignment narrows the sections to the students it
    // assigns; Canvas applies the narrowing only when the assignment is
    // visible to its overrides alone.
    let narrowed_to: Option<Vec<i64>> = match filter.and_then(|f| f.assignment_id.as_ref()) {
        None => None,
        Some(assignment_id) => {
            // Canvas prepares the argument with
            // `GraphQLHelpers.relay_or_legacy_id_prepare_func("Assignment")`
            // (`app/graphql/types/course_type.rb:137-139`), so the filter
            // carries a relay id or a legacy id and both name the same
            // assignment.
            let assignment_id =
                crate::node::parse_relay_or_legacy_id(&assignment_id.0, "Assignment")?;
            sections_for_assignment(pool, course_id, assignment_id).await?
        }
    };

    let mut rows: Vec<CourseSectionRow> = sqlx::query_as(
        r#"
        SELECT id, course_id, name, start_at, end_at,
               workflow_state, created_at, updated_at
        FROM course_sections
        WHERE course_id = $1
          AND workflow_state = 'active'
          AND ($2::bigint IS NULL OR id > $2)
          AND ($3::bigint[] IS NULL OR id = ANY($3))
        ORDER BY name, id
        LIMIT $4
        "#,
    )
    .bind(course_id)
    .bind(after_id)
    .bind(narrowed_to)
    .bind((page_size + 1) as i64)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let has_next_page = rows.len() > page_size;
    rows.truncate(page_size);

    let edges: Vec<SectionEdge> = rows
        .into_iter()
        .map(|row| SectionEdge {
            cursor: encode_cursor(row.id),
            node: CourseSection {
                id: row.id,
                course_id: row.course_id,
                name: row.name,
                start_at: row.start_at,
                end_at: row.end_at,
                workflow_state: row.workflow_state,
                created_at: row.created_at,
                updated_at: row.updated_at,
            },
        })
        .collect();

    let start_cursor = edges.first().map(|e| e.cursor.clone());
    let end_cursor = edges.last().map(|e| e.cursor.clone());
    Ok(SectionConnection {
        edges,
        page_info: PageInfo::new(has_next_page, after.is_some(), start_cursor, end_cursor),
    })
}

/// The sections of the students an assignment assigns — Canvas'
/// `assignment.sections_for_assigned_students`
/// (`app/models/abstract_assignment.rb:132-133`).
///
/// Canvas spells that name out as a chain of three `has_many :through`
/// scopes:
///
/// * `assigned_students` — the users with a SUBMISSION on the assignment
///   (`app/models/abstract_assignment.rb:131`), not the users an override
///   names;
/// * `enrollments_for_assigned_students` — those users' enrollments that
///   are `active` (Canvas' `Enrollment.active` is
///   `workflow_state <> 'deleted'`, `app/models/enrollment.rb:293`),
///   `not_fake` (`type <> 'StudentViewEnrollment'`, `:353`) and in the
///   submission's course (`:132`);
/// * `sections_for_assigned_students` — the `active` (`<>'deleted'`,
///   `app/models/course_section.rb:429`) course sections of those
///   enrollments, distinct (`:133`).
///
/// The port's enrollments carry no `type` column, so there is no
/// `StudentViewEnrollment` to exclude and Canvas' `not_fake` is vacuous
/// here.
///
/// Returns `None` when the assignment is not in this course: Canvas raises
/// `assignment not found` there (`app/graphql/types/course_type.rb:259-261`).
/// Returns `None` — no narrowing — when the assignment is visible to more
/// than its overrides, which is Canvas'
/// `if assignment.only_visible_to_overrides?` guard.
async fn sections_for_assignment(
    pool: &PgPool,
    course_id: i64,
    assignment_id: i64,
) -> Result<Option<Vec<i64>>, Error> {
    // The column is nullable in the port (`0231_canvas_authored_column_
    // parity.sql`), and Canvas' own default is false.
    let row: Option<(Option<bool>,)> = sqlx::query_as(
        r#"
        SELECT only_visible_to_overrides
        FROM assignments
        WHERE id = $1 AND course_id = $2 AND workflow_state <> 'deleted'
        "#,
    )
    .bind(assignment_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let Some((only_visible_to_overrides,)) = row else {
        return Err(Error::new("assignment not found"));
    };
    if !only_visible_to_overrides.unwrap_or(false) {
        return Ok(None);
    }

    // The students the assignment assigns — the ones with a SUBMISSION on
    // it — and the ACTIVE sections they are enrolled in.
    let section_ids: Vec<i64> = sqlx::query_scalar(
        r#"
        SELECT DISTINCT cs.id
        FROM submissions s
        JOIN enrollments e
          ON e.user_id = s.user_id
         AND e.course_id = $1
         AND e.workflow_state <> 'deleted'
        JOIN course_sections cs
          ON cs.id = e.course_section_id
         AND cs.course_id = $1
         AND cs.workflow_state <> 'deleted'
        WHERE s.assignment_id = $2
        "#,
    )
    .bind(course_id)
    .bind(assignment_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    Ok(Some(section_ids))
}

// ---------------------------------------------------------------------------
// Resolver helpers
// ---------------------------------------------------------------------------

/// Whether the caller holds one of the course's `manage_groups_*` rights.
///
/// Canvas' `get_group_sets` (`app/graphql/types/course_type.rb:509-515`)
/// asks the course for `manage_groups_add` / `manage_groups_manage` /
/// `manage_groups_delete` (`app/models/role_override.rb:82`). The port's
/// GraphQL layer has no permission engine, so the right is the course's
/// teacher right — the same proxy the rest of the crate uses for a course
/// manager — with the global admin on top.
pub(crate) async fn caller_may_manage_groups(
    ctx: &Context<'_>,
    course_id: i64,
) -> Result<bool, Error> {
    let gctx = ctx.data::<crate::GraphQLContext>()?;
    if gctx.is_admin() {
        return Ok(true);
    }
    crate::user_teaches_course(&gctx.pool, gctx.auth_user.id, course_id).await
}
