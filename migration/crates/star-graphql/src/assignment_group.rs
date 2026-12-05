//! AssignmentGroup object type + `Course.assignmentGroupsConnection`
//! (GraphQL parity gap completion).
//!
//! Mirrors Canvas `app/graphql/types/assignment_group_type.rb` /
//! `assignment_group_rules_type.rb` and the `assignmentGroupsConnection`
//! field on `course_type.rb`. Schema backing is migrations 0025
//! (`assignment_groups`) + 0049 (`assignment_group_rules`: one row per
//! group with `drop_lowest` / `drop_highest` / `never_drop` ids, LEFT
//! JOINed so groups without a rules row resolve `rules` to null, like
//! Canvas's nil `AssignmentGroup#rules`).
//!
//! Conventions are those of `assignment.rs`: camelCase field names,
//! relay-style connection with `edges { cursor node }` +
//! `pageInfo { hasNextPage endCursor }`, opaque cursors, `LIMIT first+1`
//! ordered by position then id (Canvas orders assignment groups by
//! position; id is the stable tiebreaker).
//!
//! Authorization: visibility is inherited from `course(id)` — anyone who
//! can resolve the course sees its assignment groups, matching the
//! star-assignment-groups REST index (groups only have
//! `available|deleted` states and deleted ones are filtered here, like
//! Canvas's `AssignmentGroup.active` scope).

use async_graphql::{ComplexObject, SimpleObject, ID};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::{db_err, decode_cursor, encode_cursor, PageInfo, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE};

// ---------------------------------------------------------------------------
// Database row (LEFT JOIN: groups without a rules row still surface)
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

// ---------------------------------------------------------------------------
// GraphQL types
// ---------------------------------------------------------------------------

/// Canvas GraphQL `AssignmentGroupRules`
/// (`app/graphql/types/assignment_group_rules_type.rb`): `dropLowest`,
/// `dropHighest`, `neverDrop` (id list). Members resolve to null when the
/// group has no `assignment_group_rules` row; a row with default zeroes
/// resolves `dropLowest`/`dropHighest` to 0 (Canvas serializes the raw
/// integers; only the row's absence is null).
#[derive(Debug, Clone, SimpleObject)]
pub struct AssignmentGroupRules {
    pub drop_lowest: Option<i32>,
    pub drop_highest: Option<i32>,
    pub never_drop: Option<Vec<ID>>,
}

// NOTE: the `AssignmentGroup` object itself lives in `root_types.rs` — it is
// the only `AssignmentGroup` in the schema (it also answers
// `Query.assignmentGroup` and the `Node` interface), and it carries the
// `rules` payload built from the `assignment_group_rules` columns above.

/// Relay connection edge: `edges { cursor node }`.
#[derive(Debug, Clone, SimpleObject)]
pub struct AssignmentGroupEdge {
    pub cursor: String,
    pub node: crate::root_types::AssignmentGroup,
}

/// Relay connection for assignment groups.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct AssignmentGroupConnection {
    pub edges: Vec<AssignmentGroupEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl AssignmentGroupConnection {
    /// Canvas `AssignmentGroupConnection.nodes` — `nodes: [crate::root_types::AssignmentGroup]`.
    ///
    /// Canvas declares `nodes` on every relay connection
    /// (`schema.graphql`: `edges: [AssignmentGroupEdge]`, `nodes: [crate::root_types::AssignmentGroup]`,
    /// `pageInfo: PageInfo!`) and its `nodes` is the same list as
    /// `edges`, so the port derives it from the edges.
    async fn nodes(&self) -> Option<Vec<Option<crate::root_types::AssignmentGroup>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

// ---------------------------------------------------------------------------
// Connection fetch
// ---------------------------------------------------------------------------

/// Fetch one page of a course's assignment groups: `LIMIT first+1` ordered
/// by position ascending then id (Canvas `AssignmentGroup.natural_order`),
/// optionally resuming after a cursor. The extra row drives `hasNextPage`.
pub(crate) async fn fetch_assignment_group_page(
    pool: &PgPool,
    course_id: i64,
    first: Option<i32>,
    after: Option<&str>,
) -> Result<AssignmentGroupConnection, async_graphql::Error> {
    let page_size = first.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;
    let after_id = match after {
        None => None,
        Some(cursor) => {
            Some(decode_cursor(cursor).ok_or_else(|| async_graphql::Error::new("invalid cursor"))?)
        }
    };

    let mut rows: Vec<AssignmentGroupRow> = sqlx::query_as(
        r#"
        SELECT g.id, g.course_id, g.name, g.position,
               g.group_weight::float8 AS group_weight,
               g.workflow_state,
               r.drop_lowest, r.drop_highest, r.never_drop,
               g.created_at, g.updated_at
        FROM assignment_groups g
        LEFT JOIN assignment_group_rules r ON r.assignment_group_id = g.id
        WHERE g.course_id = $1
          AND g.workflow_state <> 'deleted'
          AND ($2::bigint IS NULL OR g.id > $2)
        ORDER BY g.position, g.id
        LIMIT $3
        "#,
    )
    .bind(course_id)
    .bind(after_id)
    .bind((page_size + 1) as i64)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let has_next_page = rows.len() > page_size;
    rows.truncate(page_size);

    let edges: Vec<AssignmentGroupEdge> = rows
        .into_iter()
        .map(|row| {
            let id = row.id;
            AssignmentGroupEdge {
                cursor: encode_cursor(id),
                node: crate::root_types::AssignmentGroup {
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
                },
            }
        })
        .collect();

    let start_cursor = edges.first().map(|e| e.cursor.clone());
    let end_cursor = edges.last().map(|e| e.cursor.clone());
    Ok(AssignmentGroupConnection {
        edges,
        page_info: PageInfo::new(has_next_page, after.is_some(), start_cursor, end_cursor),
    })
}

// ---------------------------------------------------------------------------
// `Course.assignmentGroups`
// ---------------------------------------------------------------------------

/// A course's available assignment groups.
///
/// Canvas `Course.assignmentGroups`
/// (`app/graphql/types/course_type.rb:174-181`) answers the course's
/// assignment groups whose workflow state is `available`.
pub(crate) async fn fetch_course_assignment_groups(
    pool: &PgPool,
    course_id: i64,
) -> Result<Vec<crate::root_types::AssignmentGroup>, async_graphql::Error> {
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
        ORDER BY g.position, g.id
        "#,
    )
    .bind(course_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    Ok(rows
        .into_iter()
        .map(|row| crate::root_types::AssignmentGroup {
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

impl crate::Course {
    /// Canvas `Course.assignmentGroups`
    /// (`app/graphql/types/course_type.rb:174-181`).
    /// Live once the coordinator's `#[Object] impl Course` carries the
    /// `assignmentGroups` field.
    #[allow(dead_code)]
    pub(crate) async fn course_assignment_groups(
        &self,
        gctx: &crate::GraphQLContext,
    ) -> Result<Vec<crate::root_types::AssignmentGroup>, async_graphql::Error> {
        fetch_course_assignment_groups(&gctx.pool, self.id).await
    }
}
