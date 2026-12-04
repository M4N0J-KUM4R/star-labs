//! Assignment object type + `Course.assignmentsConnection` (issue #26), plus
//! the `Assignment.submissionsConnection` field (issue #48) whose Submission
//! type and page fetch live in `submission.rs`.
//!
//! Mirrors the conventions of the merged foundation slice in `lib.rs`:
//! camelCase field names via the SimpleObject derive (`courseId`,
//! `pointsPossible`, `dueAt`), relay-style connection with
//! `edges { cursor node }` + `pageInfo { hasNextPage endCursor }`, opaque
//! cursors, `LIMIT first+1` ordered by id.
//!
//! Authorization: visibility of the connection is inherited from
//! `course(id)` (enrolled users of any role, or admins; everyone else gets
//! a null course and never reaches this field). Inside the connection the
//! REST list handler's parity applies: star-assignments has no
//! published/unpublished filter on its list route because the schema has
//! no `workflow_state` on assignments, so the connection returns every
//! assignment of the course. Deviation documented in
//! `specs/gql/assignments.md`.

use async_graphql::{ComplexObject, Context, Object, SimpleObject, ID};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::submission::{self, SubmissionConnection};
use crate::{
    db_err, decode_cursor, encode_cursor,
    entities_modules_discussions_submissions::LockInfo,
    graphql_enums_inputs::{GradingType, SubmissionType},
    groups::GroupSet,
    modules::Module,
    root_types::{AssignmentGroup, Rubric, RubricAssociation},
    GraphQLContext, PageInfo, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE,
};

// ---------------------------------------------------------------------------
// Database row (runtime sqlx::query_as + FromRow, like every other crate)
// ---------------------------------------------------------------------------

/// The `assignments` columns the port reads. Every read of an assignment row
/// goes through this list, so the row struct and the SQL cannot drift apart.
pub(crate) const ASSIGNMENT_COLUMNS: &str = "id, course_id, title AS name, description, \
     points_possible::float8 AS points_possible, due_at, created_at, updated_at, \
     allowed_attempts, allowed_extensions, assignment_group_id, grading_type, \
     group_category_id, lock_at, unlock_at, submission_types";

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct AssignmentRow {
    pub(crate) id: i64,
    pub(crate) course_id: i64,
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) points_possible: f64,
    pub(crate) due_at: Option<DateTime<Utc>>,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
    /// Canvas `assignments.allowed_attempts`.
    pub(crate) allowed_attempts: Option<i32>,
    /// Canvas `assignments.allowed_extensions` — the comma-separated list of
    /// extensions the assignment accepts.
    pub(crate) allowed_extensions: Option<String>,
    /// Canvas `assignments.assignment_group_id`.
    pub(crate) assignment_group_id: Option<i64>,
    /// Canvas `assignments.grading_type`.
    pub(crate) grading_type: Option<String>,
    /// Canvas `assignments.group_category_id`.
    pub(crate) group_category_id: Option<i64>,
    /// Canvas `assignments.lock_at`.
    pub(crate) lock_at: Option<DateTime<Utc>>,
    /// Canvas `assignments.unlock_at`.
    pub(crate) unlock_at: Option<DateTime<Utc>>,
    /// Canvas `assignments.submission_types` — the comma-separated list of
    /// the submission types the assignment accepts.
    pub(crate) submission_types: Option<String>,
}

// ---------------------------------------------------------------------------
// GraphQL types
// ---------------------------------------------------------------------------

/// Canvas GraphQL `Assignment` (subset of `app/graphql/types/assignment_type.rb`).
/// Method names are camelCased by the Object derive: `id`, `courseId`,
/// `name`, `description`, `pointsPossible`, `dueAt`, `createdAt`, `updatedAt`,
/// `submissionsConnection`.
#[derive(Debug, Clone)]
pub struct Assignment {
    pub id: i64,
    pub course_id: i64,
    pub name: String,
    pub description: Option<String>,
    pub points_possible: f64,
    pub due_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Canvas `assignments.allowed_attempts`.
    pub allowed_attempts: Option<i32>,
    /// Canvas `assignments.allowed_extensions`.
    pub allowed_extensions: Option<String>,
    /// Canvas `assignments.assignment_group_id`.
    pub assignment_group_id: Option<i64>,
    /// Canvas `assignments.grading_type`.
    pub grading_type: Option<String>,
    /// Canvas `assignments.group_category_id`.
    pub group_category_id: Option<i64>,
    /// Canvas `assignments.lock_at`.
    pub lock_at: Option<DateTime<Utc>>,
    /// Canvas `assignments.unlock_at`.
    pub unlock_at: Option<DateTime<Utc>>,
    /// Canvas `assignments.submission_types`.
    pub submission_types: Option<String>,
}

#[Object]
impl Assignment {
    async fn id(&self) -> ID {
        ID(self.id.to_string())
    }

    /// Canvas `Assignment._id` — the legacy canvas id.
    ///
    /// Canvas declares it on `Types::AssignmentType` through
    /// `Interfaces::LegacyIDInterface` (`app/graphql/types/assignment_type.rb:32`),
    /// which is `field :_id, ID, "legacy canvas id", method: :id, null: false`
    /// (`app/graphql/interfaces/legacy_id_interface.rb:22`) — the plain local
    /// id, non-null (`schema.graphql`: `type Assignment implements ...
    /// LegacyIDInterface ... { _id: ID! }`). The port renders the plain local
    /// id on `Assignment.id` as well (the documented id deviation,
    /// `src/node.rs`).
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        ID(self.id.to_string())
    }

    async fn course_id(&self) -> ID {
        ID(self.course_id.to_string())
    }

    async fn name(&self) -> &str {
        &self.name
    }

    async fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    async fn points_possible(&self) -> f64 {
        self.points_possible
    }

    async fn due_at(&self) -> Option<DateTime<Utc>> {
        self.due_at
    }

    async fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    async fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }

    // -- the Canvas student-assignment fields ------------------------------
    //
    // Canvas declares them on `Types::AssignmentType`
    // (`app/graphql/types/assignment_type.rb`); the port answers the same
    // names and the same nullability.

    /// Canvas `Assignment.allowedAttempts`
    /// (`app/graphql/types/assignment_type.rb:572-581`).
    async fn allowed_attempts(&self) -> Option<i32> {
        self.allowed_attempts
    }

    /// Canvas `Assignment.allowedExtensions`
    /// (`app/graphql/types/assignment_type.rb:583-590`) — the extensions the
    /// assignment accepts. Canvas stores them comma-separated in
    /// `assignments.allowed_extensions`.
    async fn allowed_extensions(&self) -> Option<Vec<String>> {
        self.allowed_extensions
            .as_deref()
            .map(|value| split_csv(value))
    }

    /// Canvas `Assignment.assignmentGroup`
    /// (`app/graphql/types/assignment_type.rb:721`).
    async fn assignment_group(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<AssignmentGroup>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(group_id) = self.assignment_group_id else {
            return Ok(None);
        };
        crate::root_data::fetch_assignment_group(&gctx.pool, group_id).await
    }

    /// Canvas `Assignment.expectsSubmission`
    /// (`app/graphql/types/assignment_type.rb:496`) — Canvas derives it from
    /// the assignment's submission types
    /// (`app/models/abstract_assignment.rb:3646-3654`).
    async fn expects_submission(&self) -> Option<bool> {
        Some(expects_submission(self.submission_types.as_deref()))
    }

    /// Canvas `Assignment.gradeGroupStudentsIndividually`
    /// (`app/graphql/types/assignment_type.rb:487-490`).
    ///
    /// Canvas reads `assignments.grade_group_students_individually`; the
    /// port's `assignments` table has no such column, so the port answers
    /// null.
    async fn grade_group_students_individually(&self) -> Option<bool> {
        None
    }

    /// Canvas `Assignment.gradingType`
    /// (`app/graphql/types/assignment_type.rb:658`).
    async fn grading_type(&self) -> Option<GradingType> {
        grading_type_from_str(self.grading_type.as_deref())
    }

    /// Canvas `Assignment.groupCategoryId`
    /// (`app/graphql/types/assignment_type.rb:491`).
    async fn group_category_id(&self) -> Option<i32> {
        self.group_category_id.map(|id| id as i32)
    }

    /// Canvas `Assignment.groupSet`
    /// (`app/graphql/types/assignment_type.rb:777`).
    async fn group_set(&self, ctx: &Context<'_>) -> Result<Option<GroupSet>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(category_id) = self.group_category_id else {
            return Ok(None);
        };
        crate::groups::fetch_group_set(&gctx.pool, category_id).await
    }

    /// Canvas `Assignment.lockAt`
    /// (`app/graphql/types/assignment_type.rb:392-393`).
    async fn lock_at(&self) -> Option<DateTime<Utc>> {
        self.lock_at
    }

    /// Canvas `Assignment.lockInfo`
    /// (`app/graphql/types/assignment_type.rb:395`).
    async fn lock_info(&self) -> Option<LockInfo> {
        Some(LockInfo {
            can_view: Some(true),
            is_locked: is_locked(self.lock_at, self.unlock_at),
            lock_at: self.lock_at,
            unlock_at: self.unlock_at,
        })
    }

    /// Canvas `Assignment.modules`
    /// (`app/graphql/types/assignment_type.rb`) — the course modules that
    /// carry this assignment.
    async fn modules(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<Option<Module>>>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let module_ids = fetch_module_ids_for_assignment(&gctx.pool, self.id).await?;
        let mut modules = Vec::with_capacity(module_ids.len());
        for module_id in module_ids {
            if let Some(module) = crate::modules::fetch_module(&gctx.pool, module_id).await? {
                modules.push(Some(module));
            }
        }
        Ok(Some(modules))
    }

    /// Canvas `Assignment.nonDigitalSubmission`
    /// (`app/graphql/types/assignment_type.rb:501`) — Canvas derives it from
    /// the assignment's submission types
    /// (`app/models/abstract_assignment.rb:3656-3658`).
    async fn non_digital_submission(&self) -> Option<bool> {
        Some(non_digital_submission(self.submission_types.as_deref()))
    }

    /// Canvas `Assignment.originalityReportVisibility`
    /// (`app/graphql/types/assignment_type.rb:531`).
    ///
    /// Canvas reads it out of the assignment's Turnitin settings; the port's
    /// `assignments` table has no `turnitin_settings` column, so the port
    /// answers null.
    async fn originality_report_visibility(&self) -> Option<String> {
        None
    }

    /// Canvas `Assignment.rubric`
    /// (`app/graphql/types/assignment_type.rb:538`) — the rubric the
    /// assignment is associated with.
    async fn rubric(&self, ctx: &Context<'_>) -> Result<Option<Rubric>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(rubric_id) = fetch_rubric_id_for_assignment(&gctx.pool, self.id).await? else {
            return Ok(None);
        };
        crate::root_data::fetch_rubric(&gctx.pool, rubric_id).await
    }

    /// Canvas `Assignment.rubricAssociation`
    /// (`app/graphql/types/assignment_type.rb:543`).
    async fn rubric_association(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<RubricAssociation>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        crate::root_data::fetch_assignment_rubric_association(&gctx.pool, self.id).await
    }

    /// Canvas `Assignment.rubricSelfAssessmentEnabled`
    /// (`app/graphql/types/assignment_type.rb:764-766`).
    ///
    /// Canvas reads `assignments.rubric_self_assessment_enabled`; the port's
    /// `assignments` table has no such column, so the port answers null.
    async fn rubric_self_assessment_enabled(&self) -> Option<bool> {
        None
    }

    /// Canvas `Assignment.submissionTypes`
    /// (`app/graphql/types/assignment_type.rb:672-680`) — the submission
    /// types the assignment accepts.
    async fn submission_types(&self) -> Option<Vec<Option<SubmissionType>>> {
        let raw = self.submission_types.as_deref()?;
        Some(
            split_csv(raw)
                .iter()
                .map(|value| {
                    crate::student_assignment::submission_type_from_str(Some(value.as_str()))
                })
                .collect(),
        )
    }

    /// Canvas `Assignment.unlockAt`
    /// (`app/graphql/types/assignment_type.rb:393`).
    async fn unlock_at(&self) -> Option<DateTime<Utc>> {
        self.unlock_at
    }

    /// Paginated submissions for this assignment (LIMIT first+1, ORDER BY
    /// id). Roster parity with `Course.enrollmentsConnection`: admins and
    /// course teachers see every submission, anyone else sees only their own.
    /// A student with no submission gets empty edges — star-lms stores no
    /// unsubmitted placeholder rows.
    async fn submissions_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Result<Option<SubmissionConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            submission::fetch_visible_submission_page(
                &gctx.pool,
                gctx.auth_user.id,
                gctx.is_admin(),
                self.id,
                self.course_id,
                first,
                after.as_deref(),
            )
            .await?,
        ))
    }
}

/// Split a Canvas comma-separated column into its parts.
fn split_csv(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect()
}

/// Canvas `Assignment#expects_submission?`
/// (`app/models/abstract_assignment.rb:3646-3654`).
fn expects_submission(submission_types: Option<&str>) -> bool {
    let Some(submission_types) = submission_types else {
        return false;
    };
    if submission_types.is_empty() {
        return false;
    }
    // `expects_external_submission?` — `on_paper` and `external_tool`.
    if matches!(submission_types, "on_paper" | "external_tool") {
        return false;
    }
    !matches!(submission_types, "none" | "not_graded" | "wiki_page")
}

/// Canvas `Assignment#non_digital_submission?`
/// (`app/models/abstract_assignment.rb:3656-3658`).
fn non_digital_submission(submission_types: Option<&str>) -> bool {
    let Some(submission_types) = submission_types else {
        return false;
    };
    matches!(
        submission_types.trim(),
        "on_paper" | "none" | "not_graded" | ""
    )
}

/// Whether the assignment's lock window has closed.
///
/// Canvas locks an assignment after `lock_at` and unlocks it after
/// `unlock_at` (`app/graphql/types/assignment_type.rb:392-393`).
fn is_locked(lock_at: Option<DateTime<Utc>>, unlock_at: Option<DateTime<Utc>>) -> bool {
    let now = Utc::now();
    let locked = lock_at.map(|at| at <= now).unwrap_or(false);
    let unlocked = unlock_at.map(|at| at <= now).unwrap_or(false);
    locked && !unlocked
}

/// Canvas `GradingType` for a stored `grading_type`.
fn grading_type_from_str(value: Option<&str>) -> Option<GradingType> {
    match value? {
        "gpa_scale" => Some(GradingType::GpaScale),
        "letter_grade" => Some(GradingType::LetterGrade),
        "not_graded" => Some(GradingType::NotGraded),
        "pass_fail" => Some(GradingType::PassFail),
        "percent" => Some(GradingType::Percent),
        "points" => Some(GradingType::Points),
        _ => None,
    }
}

/// The course modules that carry an assignment.
async fn fetch_module_ids_for_assignment(
    pool: &PgPool,
    assignment_id: i64,
) -> Result<Vec<i64>, async_graphql::Error> {
    let rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        SELECT DISTINCT module_id
        FROM module_items
        WHERE item_type = 'assignment' AND item_id = $1
        ORDER BY module_id
        "#,
    )
    .bind(assignment_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    Ok(rows.into_iter().map(|row| row.0).collect())
}

/// The rubric an assignment is associated with (0071 rubric_associations).
async fn fetch_rubric_id_for_assignment(
    pool: &PgPool,
    assignment_id: i64,
) -> Result<Option<i64>, async_graphql::Error> {
    let row: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT rubric_id
        FROM rubric_associations
        WHERE association_type = 'Assignment' AND association_id = $1
        ORDER BY id
        LIMIT 1
        "#,
    )
    .bind(assignment_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row.map(|row| row.0))
}

/// The submission types an assignment accepts.
pub(crate) async fn fetch_assignment_submission_types(
    pool: &PgPool,
    assignment_id: i64,
) -> Result<Vec<String>, async_graphql::Error> {
    let row: Option<(Option<String>,)> =
        sqlx::query_as("SELECT submission_types FROM assignments WHERE id = $1")
            .bind(assignment_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
    Ok(row
        .and_then(|row| row.0)
        .map(|value| split_csv(&value))
        .unwrap_or_default())
}

impl From<AssignmentRow> for Assignment {
    fn from(row: AssignmentRow) -> Self {
        Assignment {
            id: row.id,
            course_id: row.course_id,
            name: row.name,
            description: row.description,
            points_possible: row.points_possible,
            due_at: row.due_at,
            created_at: row.created_at,
            updated_at: row.updated_at,
            allowed_attempts: row.allowed_attempts,
            allowed_extensions: row.allowed_extensions,
            assignment_group_id: row.assignment_group_id,
            grading_type: row.grading_type,
            group_category_id: row.group_category_id,
            lock_at: row.lock_at,
            unlock_at: row.unlock_at,
            submission_types: row.submission_types,
        }
    }
}

/// Relay connection edge: `edges { cursor node }`.
#[derive(Debug, Clone, SimpleObject)]
pub struct AssignmentEdge {
    pub cursor: String,
    pub node: Assignment,
}

/// Relay connection for assignments.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct AssignmentConnection {
    pub edges: Vec<AssignmentEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl AssignmentConnection {
    /// Canvas `AssignmentConnection.nodes` — `nodes: [Assignment]`
    /// (`schema.graphql`: `edges: [AssignmentEdge]`, `nodes: [Assignment]`,
    /// `pageInfo: PageInfo!`). Canvas' `nodes` is the same list as `edges`,
    /// so the port derives it from the edges and the two can never disagree.
    async fn nodes(&self) -> Option<Vec<Option<Assignment>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

// ---------------------------------------------------------------------------
// Connection fetch (same pagination shape as fetch_enrollment_page)
// ---------------------------------------------------------------------------

/// Fetch one page of a course's assignments: `LIMIT first+1` ordered by id
/// ascending, optionally resuming after a cursor. The extra row drives
/// `hasNextPage`.
pub(crate) async fn fetch_assignment_page(
    pool: &PgPool,
    course_id: i64,
    first: Option<i32>,
    after: Option<&str>,
) -> Result<AssignmentConnection, async_graphql::Error> {
    let page_size = first.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;
    let after_id = match after {
        None => None,
        Some(cursor) => {
            Some(decode_cursor(cursor).ok_or_else(|| async_graphql::Error::new("invalid cursor"))?)
        }
    };

    let sql = format!(
        r#"
        SELECT {columns}
        FROM assignments
        WHERE course_id = $1
          AND ($2::bigint IS NULL OR id > $2)
        ORDER BY id
        LIMIT $3
        "#,
        columns = ASSIGNMENT_COLUMNS
    );
    let mut rows: Vec<AssignmentRow> = sqlx::query_as(&sql)
        .bind(course_id)
        .bind(after_id)
        .bind((page_size + 1) as i64)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;

    let has_next_page = rows.len() > page_size;
    rows.truncate(page_size);

    let edges: Vec<AssignmentEdge> = rows
        .into_iter()
        .map(|row| {
            let cursor = encode_cursor(row.id);
            AssignmentEdge {
                cursor,
                node: row.into(),
            }
        })
        .collect();
    let end_cursor = edges.last().map(|edge| edge.cursor.clone());
    let start_cursor = edges.first().map(|edge| edge.cursor.clone());

    Ok(AssignmentConnection {
        edges,
        page_info: PageInfo::new(has_next_page, after.is_some(), start_cursor, end_cursor),
    })
}
