//! Enrollment term and course section read types + root queries (issue #27).
//!
//! Mirrors the conventions of the foundation slice in `lib.rs`: camelCase
//! field names via the `#[Object]` derive (`startAt`, `endAt`, `courseId`,
//! `createdAt`, `updatedAt`), the Canvas `state` renaming of the DB
//! `workflow_state` column (like `Course.state`), and null on unknown or
//! unauthorized ids.
//!
//! Canvas shape references: `app/graphql/types/term_type.rb` and
//! `section_type.rb` in canvas-lms. SIS fields (`sisTermId`, `sisId`) and
//! roster aggregates (`userCount`, `students`, `allStudents`, `gradesPosted`,
//! `gradesPresent`) are omitted — the star-lms schema has no columns for
//! them (documented in `specs/gql/terms-sections.md`).
//!
//! Authorization:
//! - `enrollmentTerm(id)` is readable by any authenticated caller (Canvas's
//!   GraphQL API serves terms to authenticated users; the REST route is
//!   account-admin-only — documented deviation, see the spec). Unknown ids
//!   resolve to null.
//! - `courseSection(id)` mirrors `course(id)`: enrolled users of the course
//!   (any role), teachers of the course, and admins; null otherwise.
//!
//! Authentication itself is enforced before execution by the router's
//! `AuthUser` extractor (HTTP 401), so every resolver here can assume an
//! authenticated caller.

use async_graphql::{ComplexObject, Object, SimpleObject, ID};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::{decode_cursor, encode_cursor, PageInfo, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE};

// ---------------------------------------------------------------------------
// Database rows (runtime sqlx::query_as + FromRow, like every other crate)
// ---------------------------------------------------------------------------

/// Row of the `terms` table (migration 0034). The table is named `terms`, not
/// `enrollment_terms`; `start_at`/`end_at` are nullable.
#[derive(Debug, Clone, sqlx::FromRow)]
struct TermRow {
    id: i64,
    name: String,
    start_at: Option<DateTime<Utc>>,
    end_at: Option<DateTime<Utc>>,
    workflow_state: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

/// Row of the `course_sections` table (migrations 0034/0047).
#[derive(Debug, Clone, sqlx::FromRow)]
struct SectionRow {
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
// GraphQL types
// ---------------------------------------------------------------------------

/// Canvas GraphQL `EnrollmentTerm` (subset of `app/graphql/types/term_type.rb`).
/// Method names are camelCased by the Object derive: `id`, `name`, `startAt`,
/// `endAt`, `state`, `createdAt`, `updatedAt`.
pub struct EnrollmentTerm {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) start_at: Option<DateTime<Utc>>,
    pub(crate) end_at: Option<DateTime<Utc>>,
    pub(crate) workflow_state: String,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
}

#[Object(name = "Term")]
impl EnrollmentTerm {
    async fn id(&self) -> ID {
        ID(self.id.to_string())
    }

    async fn name(&self) -> &str {
        &self.name
    }

    async fn start_at(&self) -> Option<DateTime<Utc>> {
        self.start_at
    }

    async fn end_at(&self) -> Option<DateTime<Utc>> {
        self.end_at
    }

    /// Canvas renames the DB `workflow_state` to `state`.
    async fn state(&self) -> &str {
        &self.workflow_state
    }

    async fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    async fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }
}

/// Canvas GraphQL `Section` (subset of `app/graphql/types/section_type.rb`).
/// Method names are camelCased by the Object derive: `id`, `name`, `courseId`,
/// `startAt`, `endAt`, `state`, `createdAt`, `updatedAt`.
///
/// `Debug` and `Clone` because the Section travels in the
/// `PostAssignmentGrades` payload (`app/graphql/mutations/post_assignment_grades.rb:32`).
#[derive(Debug, Clone)]
pub struct CourseSection {
    pub(crate) id: i64,
    pub(crate) course_id: i64,
    pub(crate) name: String,
    pub(crate) start_at: Option<DateTime<Utc>>,
    pub(crate) end_at: Option<DateTime<Utc>>,
    pub(crate) workflow_state: String,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
}

#[Object(name = "Section")]
impl CourseSection {
    async fn id(&self) -> ID {
        ID(self.id.to_string())
    }

    /// Canvas `Section._id` — the legacy canvas id.
    ///
    /// Canvas declares it on `Types::SectionType` through
    /// `Interfaces::LegacyIDInterface`
    /// (`app/graphql/interfaces/legacy_id_interface.rb:22`). The port
    /// renders the plain local id, the documented id deviation
    /// (`src/node.rs`).
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        ID(self.id.to_string())
    }

    async fn name(&self) -> &str {
        &self.name
    }

    async fn course_id(&self) -> ID {
        ID(self.course_id.to_string())
    }

    async fn start_at(&self) -> Option<DateTime<Utc>> {
        self.start_at
    }

    async fn end_at(&self) -> Option<DateTime<Utc>> {
        self.end_at
    }

    /// Canvas renames the DB `workflow_state` to `state`.
    async fn state(&self) -> &str {
        &self.workflow_state
    }

    async fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    async fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }
}

// ---------------------------------------------------------------------------
// Query resolvers (called from the Query root in lib.rs)
// ---------------------------------------------------------------------------

/// `enrollmentTerm(id: ID!)` — any authenticated caller may read the term
/// shape; no role check. Unknown ids resolve to null, like Canvas.
pub(crate) async fn fetch_term(
    pool: &PgPool,
    id: i64,
) -> Result<Option<EnrollmentTerm>, async_graphql::Error> {
    let row: Option<TermRow> = sqlx::query_as(
        r#"
        SELECT id, name, start_at, end_at, workflow_state, created_at, updated_at
        FROM terms
        WHERE id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(|row| EnrollmentTerm {
        id: row.id,
        name: row.name,
        start_at: row.start_at,
        end_at: row.end_at,
        workflow_state: row.workflow_state,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }))
}

/// `courseSection(id: ID!)` — visible to users enrolled in the section's
/// course (any role), teachers of the course, and admins; everyone else
/// gets null, mirroring `course(id)` visibility.
pub(crate) async fn fetch_section(
    pool: &PgPool,
    user_id: i64,
    is_admin: bool,
    id: i64,
) -> Result<Option<CourseSection>, async_graphql::Error> {
    let row: Option<SectionRow> = sqlx::query_as(
        r#"
        SELECT id, course_id, name, start_at, end_at, workflow_state, created_at, updated_at
        FROM course_sections
        WHERE id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let Some(row) = row else {
        return Ok(None);
    };

    if !is_admin
        && !user_enrolled_in_course(pool, user_id, row.course_id).await?
        && !user_teaches_course(pool, user_id, row.course_id).await?
    {
        return Ok(None);
    }

    Ok(Some(CourseSection {
        id: row.id,
        course_id: row.course_id,
        name: row.name,
        start_at: row.start_at,
        end_at: row.end_at,
        workflow_state: row.workflow_state,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }))
}

// ---------------------------------------------------------------------------
// Permission helpers
// ---------------------------------------------------------------------------

/// Map a database failure to a GraphQL error. Same body as `db_err` in
/// `lib.rs`; kept as a private copy so this slice does not depend on lib.rs
/// visibility churn from the parallel gql-foundation branches.
fn db_err(e: sqlx::Error) -> async_graphql::Error {
    eprintln!("database error: {e}");
    async_graphql::Error::new("database error")
}

// Copied verbatim from lib.rs (user_enrolled_in_course / user_teaches_course)
// to keep the lib.rs diff of this slice minimal across the parallel
// gql-foundation branches.
async fn user_enrolled_in_course(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
) -> Result<bool, async_graphql::Error> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments
           WHERE user_id = $1 AND course_id = $2 AND workflow_state != 'deleted'
           LIMIT 1"#,
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row.is_some())
}

async fn user_teaches_course(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
) -> Result<bool, async_graphql::Error> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments
           WHERE user_id = $1 AND course_id = $2 AND role = 'teacher'
             AND workflow_state != 'deleted'
           LIMIT 1"#,
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row.is_some())
}

// ---------------------------------------------------------------------------
// Single-record fetch (Canvas `Query.node` / `Query.legacyNode`)
// ---------------------------------------------------------------------------

/// Canvas `Query.node(type: Section)` — a course section by legacy id.
///
/// Unlike [`fetch_section`] this does not apply the course visibility gate;
/// the `Node` resolver applies the permission check itself.
pub(crate) async fn fetch_section_unchecked(
    pool: &PgPool,
    id: i64,
) -> Result<Option<CourseSection>, async_graphql::Error> {
    let row: Option<SectionRow> = sqlx::query_as(
        r#"
        SELECT id, course_id, name, start_at, end_at, workflow_state, created_at, updated_at
        FROM course_sections
        WHERE id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(|row| CourseSection {
        id: row.id,
        course_id: row.course_id,
        name: row.name,
        start_at: row.start_at,
        end_at: row.end_at,
        workflow_state: row.workflow_state,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }))
}

// ---------------------------------------------------------------------------
// `Course.sectionsConnection`
// ---------------------------------------------------------------------------

/// Relay connection edge: `edges { cursor node }`.
#[derive(Debug, Clone, SimpleObject)]
pub struct CourseSectionEdge {
    pub cursor: String,
    pub node: CourseSection,
}

/// Canvas `Course.sectionsConnection` — the relay connection of a course's
/// sections (`app/graphql/types/course_type.rb:246-261`).
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct CourseSectionConnection {
    pub edges: Vec<CourseSectionEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl CourseSectionConnection {
    /// Canvas `CourseSectionConnection.nodes` — the same list as `edges`.
    async fn nodes(&self) -> Option<Vec<Option<CourseSection>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

/// One page of a course's sections.
///
/// Canvas answers `course.active_course_sections` ordered by the section
/// name (`app/graphql/types/course_type.rb:255-261`); the port orders by id
/// like every other connection in the schema (the documented cursor
/// deviation).
pub(crate) async fn fetch_course_sections_page(
    pool: &PgPool,
    course_id: i64,
    first: Option<i32>,
    after: Option<&str>,
) -> Result<CourseSectionConnection, async_graphql::Error> {
    let page_size = first.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;
    let after_id = match after {
        None => None,
        Some(cursor) => {
            Some(decode_cursor(cursor).ok_or_else(|| async_graphql::Error::new("invalid cursor"))?)
        }
    };

    let mut rows: Vec<SectionRow> = sqlx::query_as(
        r#"
        SELECT id, course_id, name, start_at, end_at, workflow_state,
               created_at, updated_at
        FROM course_sections
        WHERE course_id = $1
          AND workflow_state <> 'deleted'
          AND ($2::bigint IS NULL OR id > $2)
        ORDER BY id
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

    let edges: Vec<CourseSectionEdge> = rows
        .into_iter()
        .map(|row| {
            let id = row.id;
            CourseSectionEdge {
                cursor: encode_cursor(id),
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
            }
        })
        .collect();

    let start_cursor = edges.first().map(|edge| edge.cursor.clone());
    let end_cursor = edges.last().map(|edge| edge.cursor.clone());
    Ok(CourseSectionConnection {
        edges,
        page_info: PageInfo::new(has_next_page, after.is_some(), start_cursor, end_cursor),
    })
}

impl crate::Course {
    /// Canvas `Course.sectionsConnection`
    /// (`app/graphql/types/course_type.rb:246-261`).
    /// Live once the coordinator's `#[Object] impl Course` carries the
    /// `sectionsConnection` field.
    #[allow(dead_code)]
    pub(crate) async fn course_sections_connection(
        &self,
        gctx: &crate::GraphQLContext,
        first: Option<i32>,
        after: Option<String>,
    ) -> Result<crate::terms_sections::CourseSectionConnection, async_graphql::Error> {
        fetch_course_sections_page(&gctx.pool, self.id, first, after.as_deref()).await
    }
}
