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
use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::PgPool;

use crate::submission::{self, SubmissionConnection};
use crate::{
    db_err, encode_cursor,
    entities_modules_discussions_submissions::LockInfo,
    graphql_enums_inputs::{wildcard_pattern, AssignmentFilter, GradingType, SubmissionType},
    groups::GroupSet,
    modules::Module,
    mutations::AssignmentState,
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
     group_category_id, lock_at, unlock_at, submission_types, workflow_state";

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
    ///
    /// The column is a `timestamp` without a time zone (0231), so the port
    /// reads it as a naive instant and reads it as UTC.
    pub(crate) lock_at: Option<NaiveDateTime>,
    /// Canvas `assignments.unlock_at`.
    ///
    /// The column is a `timestamp` without a time zone (0231), so the port
    /// reads it as a naive instant and reads it as UTC.
    pub(crate) unlock_at: Option<NaiveDateTime>,
    /// Canvas `assignments.submission_types` — the comma-separated list of
    /// the submission types the assignment accepts.
    pub(crate) submission_types: Option<String>,
    /// Canvas `assignments.workflow_state` — `published`, `unpublished` or
    /// `deleted`. Canvas' `Assignment#published?` is the workflow state
    /// (`gems/workflow/lib/workflow.rb:143-150`), so this column is the
    /// port's answer for both `Assignment.published` and `Assignment.state`.
    pub(crate) workflow_state: String,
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
    /// Canvas `assignments.workflow_state` — `published`, `unpublished` or
    /// `deleted`.
    pub workflow_state: String,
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

    /// Canvas `Assignment.dueAt`
    /// (`app/graphql/types/assignment_type.rb:391`).
    ///
    /// Canvas declares it through the `self.overridden_field` macro
    /// (`:369-389`), which adds the `applyOverrides` argument (default
    /// true) and answers the OVERRIDDEN date unless the caller asks for the
    /// raw one and may see it.
    async fn due_at(
        &self,
        ctx: &Context<'_>,
        apply_overrides: Option<bool>,
    ) -> Result<Option<DateTime<Utc>>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        self.overridden_date(gctx, apply_overrides.unwrap_or(true), OverrideDate::DueAt)
            .await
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
        self.allowed_extensions.as_deref().map(split_csv)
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
    /// (`app/graphql/types/assignment_type.rb:392`).
    ///
    /// Declared through the same `self.overridden_field` macro
    /// (`:369-389`) as `dueAt`, so it carries the `applyOverrides`
    /// argument too.
    async fn lock_at(
        &self,
        ctx: &Context<'_>,
        apply_overrides: Option<bool>,
    ) -> Result<Option<DateTime<Utc>>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        self.overridden_date(gctx, apply_overrides.unwrap_or(true), OverrideDate::LockAt)
            .await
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

    /// Canvas `Assignment.assignmentOverrides`
    /// (`app/graphql/types/assignment_type.rb:741-750`) — the overrides of
    /// the assignment, each with the student set it applies to.
    async fn assignment_overrides(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<AssignmentOverrideConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let overrides = fetch_assignment_overrides(&gctx.pool, self.id).await?;
        let edges = overrides
            .into_iter()
            .map(|node| AssignmentOverrideEdge {
                cursor: encode_cursor(node.row_id),
                node,
            })
            .collect::<Vec<AssignmentOverrideEdge>>();
        let start_cursor = edges.first().map(|edge| edge.cursor.clone());
        let end_cursor = edges.last().map(|edge| edge.cursor.clone());
        Ok(Some(AssignmentOverrideConnection {
            edges,
            page_info: PageInfo::new(false, false, start_cursor, end_cursor),
        }))
    }

    /// Canvas `Assignment.published`
    /// (`app/graphql/types/assignment_type.rb:716-719`) — `assignment.published?`.
    ///
    /// Canvas' `published?` is the workflow state check the `workflow` gem
    /// derives from the state machine (`gems/workflow/lib/workflow.rb:143-150`):
    /// it is true when `workflow_state` is `published`. The port reads the same
    /// column (`assignments.workflow_state`, 0110).
    async fn published(&self) -> Option<bool> {
        Some(self.workflow_state == "published")
    }

    /// Canvas `Assignment.state`
    /// (`app/graphql/types/assignment_type.rb:588`) — `method: :workflow_state`,
    /// non-null, typed as Canvas' `AssignmentStateType`.
    async fn state(&self) -> AssignmentState {
        AssignmentState::from_workflow_state(&self.workflow_state)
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
    ///
    /// Declared through the same `self.overridden_field` macro
    /// (`:369-389`) as `dueAt`, so it carries the `applyOverrides`
    /// argument too.
    async fn unlock_at(
        &self,
        ctx: &Context<'_>,
        apply_overrides: Option<bool>,
    ) -> Result<Option<DateTime<Utc>>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        self.overridden_date(
            gctx,
            apply_overrides.unwrap_or(true),
            OverrideDate::UnlockAt,
        )
        .await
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

/// Which of the three override-aware dates a caller asked for.
#[derive(Debug, Clone, Copy)]
enum OverrideDate {
    DueAt,
    LockAt,
    UnlockAt,
}

impl Assignment {
    /// The date Canvas answers for `dueAt` / `lockAt` / `unlockAt`.
    ///
    /// Canvas declares all three through the `self.overridden_field` macro
    /// (`app/graphql/types/assignment_type.rb:369-389`):
    ///
    /// ```text
    /// if !apply_overrides && course.grants_any_right?(current_user, *RoleOverride::GRANULAR_MANAGE_ASSIGNMENT_PERMISSIONS)
    ///   assignment.send(field_name)
    /// else
    ///   Loaders::OverrideAssignmentLoader.for(current_user).load(assignment).then(&field_name)
    /// end
    /// ```
    ///
    /// So the raw date comes back only when the caller asks for it
    /// (`applyOverrides: false`) AND may manage assignments granularly;
    /// otherwise the answer is the OVERRIDDEN date — the date of the first
    /// override that applies to the caller, and the assignment's own date
    /// when no override sets it.
    async fn overridden_date(
        &self,
        gctx: &GraphQLContext,
        apply_overrides: bool,
        which: OverrideDate,
    ) -> Result<Option<DateTime<Utc>>, async_graphql::Error> {
        let own = match which {
            OverrideDate::DueAt => self.due_at,
            OverrideDate::LockAt => self.lock_at,
            OverrideDate::UnlockAt => self.unlock_at,
        };
        if !apply_overrides && caller_may_manage_assignment_dates(gctx, self.course_id).await? {
            return Ok(own);
        }
        let Some(override_row) =
            fetch_override_for_user(&gctx.pool, self.id, gctx.auth_user.id).await?
        else {
            return Ok(own);
        };
        let overridden = match which {
            OverrideDate::DueAt => override_row.due_at,
            OverrideDate::LockAt => override_row.lock_at,
            OverrideDate::UnlockAt => override_row.unlock_at,
        };
        Ok(overridden.or(own))
    }
}

/// The dates one override sets — the override rows the port reads.
#[derive(Debug, Clone, sqlx::FromRow)]
struct OverrideDatesRow {
    due_at: Option<DateTime<Utc>>,
    lock_at: Option<DateTime<Utc>>,
    unlock_at: Option<DateTime<Utc>>,
}

/// The first override of an assignment that applies to a user.
///
/// Canvas `AssignmentOverrideApplicator.overrides_for_assignment_and_user`
/// (`app/models/assignment_override_applicator.rb`) answers the first
/// override whose set covers the user: the ad-hoc student list, the course
/// section, or the group.
async fn fetch_override_for_user(
    pool: &PgPool,
    assignment_id: i64,
    user_id: i64,
) -> Result<Option<OverrideDatesRow>, async_graphql::Error> {
    let row: Option<OverrideDatesRow> = sqlx::query_as(
        r#"
        SELECT due_at, lock_at, unlock_at
        FROM assignment_overrides
        WHERE assignment_id = $1
          AND workflow_state <> 'deleted'
          AND (
            $2 = ANY(student_ids)
            OR course_section_id IN (
                SELECT course_section_id FROM enrollments
                WHERE user_id = $2 AND course_section_id IS NOT NULL
                  AND workflow_state <> 'deleted'
            )
            OR group_id IN (
                SELECT group_id FROM group_memberships
                WHERE user_id = $2 AND workflow_state = 'accepted'
            )
          )
        ORDER BY id
        LIMIT 1
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row)
}

/// Whether the caller may see an assignment's RAW dates.
///
/// Canvas gates this on the granular manage-assignment permissions
/// (`app/graphql/types/assignment_type.rb:383-385`,
/// `RoleOverride::GRANULAR_MANAGE_ASSIGNMENT_PERMISSIONS`); the port
/// collapses them onto the teacher/admin check the rest of the schema
/// uses.
async fn caller_may_manage_assignment_dates(
    gctx: &GraphQLContext,
    course_id: i64,
) -> Result<bool, async_graphql::Error> {
    if gctx.is_admin() {
        return Ok(true);
    }
    let teaches: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments
           WHERE user_id = $1 AND course_id = $2 AND role = 'teacher'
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

/// Canvas `TextHelper.round_if_whole` (`lib/text_helper.rb:257-263`) — a
/// float that is a whole number renders as the integer, anything else keeps
/// its own value.
pub(crate) fn round_if_whole(value: f64) -> f64 {
    if value.is_finite() && value == value.trunc() {
        value.trunc()
    } else {
        value
    }
}

/// Canvas `AbstractAssignment#score_to_grade`
/// (`app/models/abstract_assignment.rb:1793-1833`) — the grade TEXT a score
/// turns into, and the text Canvas stores in `submissions.grade`.
///
/// Canvas recomputes the grade whenever the score changes
/// (`app/models/submission.rb:1744-1753`):
///
/// ```text
/// if score_changed? || grade_changed?
///   self.grade = assignment.score_to_grade(score, grade)
/// end
/// self.grade = nil unless score
/// ```
///
/// The rules, one per `grading_type`:
///
/// - `percent` — `"<percentage>%"`, the percentage rounded to two decimals
///   (`score_to_grade_percent`, `app/models/abstract_assignment.rb:1774-1781`);
/// - `pass_fail` — `"complete"` or `"incomplete"`;
/// - `letter_grade` / `gpa_scale` — the grading standard's scheme
///   (`GradingStandard#score_to_grade`,
///   `app/models/grading_standard.rb:198-208`);
/// - anything else (`points`, `not_graded`, and the unset default Canvas
///   fills in with `"points"` at `app/models/abstract_assignment.rb:1771`) —
///   the score itself.
///
/// `scheme` is the assignment's grading standard, as `(grade name, minimum
/// score as a 0.0-1.0 fraction)` rows. Without one, a letter grade falls
/// back to the percentage — a documented deviation, because Canvas would
/// reach for the course's or the site's default standard.
pub(crate) fn score_to_grade(
    score: f64,
    given_grade: Option<&str>,
    grading_type: Option<&str>,
    points_possible: f64,
    scheme: Option<&[(String, f64)]>,
) -> String {
    match grading_type.unwrap_or("points") {
        "percent" => {
            let percent = if points_possible > 0.0 {
                // Canvas: `(score / points_possible * 100.0).round(2)`.
                ((score / points_possible) * 100.0 * 100.0).round() / 100.0
            } else {
                score
            };
            format!("{}%", round_if_whole(percent))
        }
        "pass_fail" => {
            let passed = if points_possible > 0.0 {
                score > 0.0
            } else {
                matches!(given_grade, Some("complete") | Some("pass"))
            };
            if passed {
                "complete".to_string()
            } else {
                "incomplete".to_string()
            }
        }
        "letter_grade" | "gpa_scale" => {
            if points_possible > 0.0 {
                let percentage = (score / points_possible) * 100.0;
                match scheme {
                    Some(entries) if !entries.is_empty() => scheme_grade(entries, percentage),
                    _ => round_if_whole(percentage).to_string(),
                }
            } else {
                given_grade.unwrap_or("").to_string()
            }
        }
        _ => round_if_whole(score).to_string(),
    }
}

/// Canvas `GradingStandard#score_to_grade`
/// (`app/models/grading_standard.rb:198-208`) — the scheme's grade for a
/// percentage: the highest grade whose lower bound the percentage reaches,
/// and the lowest grade when it reaches none.
///
/// The scheme rows carry their lower bound as a 0.0-1.0 fraction (the
/// port's `grading_scheme_entries.min_score`); Canvas compares against
/// `lower_bound * 100`.
fn scheme_grade(entries: &[(String, f64)], percentage: f64) -> String {
    let mut ordered: Vec<&(String, f64)> = entries.iter().collect();
    ordered.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut best: Option<&(String, f64)> = None;
    let mut best_value = f64::NEG_INFINITY;
    for entry in ordered {
        // Canvas: `(score >= lower_bound * 100) ? lower_bound : -lower_bound`.
        let value = if percentage >= entry.1 * 100.0 {
            entry.1
        } else {
            -entry.1
        };
        if value > best_value {
            best_value = value;
            best = Some(entry);
        }
    }
    best.map(|(name, _)| name.clone()).unwrap_or_default()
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
            lock_at: row.lock_at.map(|naive| naive.and_utc()),
            unlock_at: row.unlock_at.map(|naive| naive.and_utc()),
            submission_types: row.submission_types,
            workflow_state: row.workflow_state,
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

/// The order key of one assignment row.
///
/// Canvas orders a course's assignments by the assignment group's position,
/// then the assignment's own position, then its id
/// (`apply_assignment_order`, `app/graphql/interfaces/assignments_connection_interface.rb:104-118`).
/// The port keeps the same order, so its relay cursor carries the whole key
/// rather than only the id.
///
/// A missing position sorts last, the way Postgres orders NULLs in an
/// ascending sort — the same as Rails' `reorder(:group_position, :position, :id)`.
#[derive(Debug, Clone, Copy)]
struct AssignmentOrderKey {
    group_position: i64,
    position: i64,
    id: i64,
}

/// The bias that keeps a (possibly negative) position non-negative, so the
/// cursor can be written as plain hex.
const POSITION_BIAS: i64 = 2_147_483_648;
/// The position a row without one sorts at: `i32::MAX`.
const POSITION_MISSING: i64 = 2_147_483_647;

/// One row of the course's assignment connection: the assignment itself plus
/// the two position columns the connection orders by.
#[derive(Debug, Clone, sqlx::FromRow)]
struct AssignmentPageRow {
    #[sqlx(flatten)]
    assignment: AssignmentRow,
    /// `COALESCE(assignment_groups.position, i32::MAX) + bias`.
    order_group_position: i64,
    /// `COALESCE(assignments.position, i32::MAX) + bias`.
    order_position: i64,
}

/// Encode the order key of an assignment row as the connection's opaque
/// relay cursor.
fn encode_assignment_cursor(key: &AssignmentOrderKey) -> String {
    format!(
        "{:08x}{:08x}{:016x}",
        key.group_position as u32, key.position as u32, key.id as u64
    )
}

/// Decode a relay cursor written by [`encode_assignment_cursor`].
fn decode_assignment_cursor(cursor: &str) -> Option<AssignmentOrderKey> {
    if cursor.len() != 32 {
        return None;
    }
    let group_position = u32::from_str_radix(&cursor[0..8], 16).ok()? as i64;
    let position = u32::from_str_radix(&cursor[8..16], 16).ok()? as i64;
    let id = u64::from_str_radix(&cursor[16..32], 16).ok()? as i64;
    Some(AssignmentOrderKey {
        group_position,
        position,
        id,
    })
}

/// An empty page of the assignment connection, the answer Canvas gives when
/// the caller may not read the scoped user's submissions.
fn empty_assignment_connection(resumed: bool) -> AssignmentConnection {
    AssignmentConnection {
        edges: Vec::new(),
        page_info: PageInfo::new(false, resumed, None, None),
    }
}

/// Whether the caller may read the submissions of `scoped_user` in this
/// course.
///
/// Canvas `can_current_user_read_given_user_submissions`
/// (`app/graphql/interfaces/assignments_connection_interface.rb:91-97`): the
/// caller may read their own submissions, may read anyone's when they hold
/// `:read_as_admin` or `:manage_grades` in the course, or may read the
/// submissions of a student they observe. The port models the first two; the
/// observer case is not modelled (the port has no observer enrollment link).
pub(crate) async fn caller_can_read_user_submissions(
    pool: &PgPool,
    course_id: i64,
    caller_id: i64,
    scoped_user_id: i64,
    caller_is_admin: bool,
) -> Result<bool, async_graphql::Error> {
    if caller_id == scoped_user_id || caller_is_admin {
        return Ok(true);
    }
    has_course_right(pool, course_id, caller_id, &["teacher", "ta"]).await
}

/// Whether the user holds one of the course roles that grants
/// `:manage_grades` / `:read_as_admin`.
///
/// Canvas grants `:manage_grades` to `TeacherEnrollment`
/// (`config/initializers/permissions_registry.rb`) and `:read_as_admin` to
/// account admins; the port's admin flag covers the latter.
pub(crate) async fn has_course_right(
    pool: &PgPool,
    course_id: i64,
    user_id: i64,
    roles: &[&str],
) -> Result<bool, async_graphql::Error> {
    let row: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM enrollments \
         WHERE user_id = $1 AND course_id = $2 AND role = ANY($3) \
           AND workflow_state != 'deleted' \
         LIMIT 1",
    )
    .bind(user_id)
    .bind(course_id)
    .bind(roles)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row.is_some())
}

/// Whether the caller may view the course as `scoped_user`.
///
/// Canvas `User#can_current_user_view_as_user`
/// (`app/models/user.rb:2790-2809`): a user may always view the course as
/// themselves; anyone else needs the course's `:read_as_admin` right — which
/// Canvas grants to the Teacher, TA and Designer enrollments and to account
/// admins (`app/models/course.rb:2198`, `:2232`) — or the observer rights.
/// The port models the first two; the observer case is not modelled.
pub(crate) async fn caller_can_view_as_user(
    pool: &PgPool,
    course_id: i64,
    caller_id: i64,
    scoped_user_id: i64,
) -> Result<bool, async_graphql::Error> {
    if caller_id == scoped_user_id {
        return Ok(true);
    }
    if has_course_right(pool, course_id, caller_id, &["teacher", "ta", "designer"]).await? {
        return Ok(true);
    }
    let row: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM users WHERE id = $1 AND role = 'admin' LIMIT 1")
            .bind(caller_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
    Ok(row.is_some())
}

/// Whether the caller may view the course's unpublished items.
///
/// Canvas grants the course's `:view_unpublished_items` right to the Teacher,
/// TA and Designer enrollments and to account admins
/// (`app/models/course.rb:2198`, `:2232`).
pub(crate) async fn caller_can_view_unpublished_items(
    pool: &PgPool,
    course_id: i64,
    caller_id: i64,
) -> Result<bool, async_graphql::Error> {
    if has_course_right(pool, course_id, caller_id, &["teacher", "ta", "designer"]).await? {
        return Ok(true);
    }
    let row: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM users WHERE id = $1 AND role = 'admin' LIMIT 1")
            .bind(caller_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
    Ok(row.is_some())
}

/// Whether the scoped user may see unpublished assignments.
///
/// Canvas `Assignments::ScopedToUser`
/// (`app/models/assignments/scoped_to_user.rb:9-20`): the scope is
/// `context.active_assignments` (every assignment that is not deleted), and
/// it is narrowed to the published ones unless the *scoped* user holds
/// `:read_as_admin` or one of the `:manage_assignments_*` rights. Canvas
/// grants those to the Teacher, TA and Designer enrollments
/// (`config/initializers/permissions_registry.rb:895-906`).
pub(crate) async fn scoped_user_sees_unpublished(
    pool: &PgPool,
    course_id: i64,
    scoped_user_id: i64,
) -> Result<bool, async_graphql::Error> {
    let manages = has_course_right(
        pool,
        course_id,
        scoped_user_id,
        &["teacher", "ta", "designer"],
    )
    .await?;
    if manages {
        return Ok(true);
    }
    let row: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM users WHERE id = $1 AND role = 'admin' LIMIT 1")
            .bind(scoped_user_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
    Ok(row.is_some())
}

/// The grading period the course is currently in, and whether the course has
/// grading periods at all.
///
/// Canvas `Loaders::CurrentGradingPeriodLoader`
/// (`app/graphql/loaders/current_grading_period_loader.rb:22-36`): the
/// current period is the active period whose date range holds now
/// (`GradingPeriod#current?`, `app/models/grading_period.rb:124-126`).
async fn current_grading_period(
    pool: &PgPool,
    course_id: i64,
) -> Result<(Option<i64>, bool), async_graphql::Error> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT gp.id FROM grading_period_groups gpg \
         JOIN grading_periods gp ON gp.grading_period_group_id = gpg.id \
         WHERE gpg.course_id = $1 \
           AND gpg.workflow_state = 'active' \
           AND gp.workflow_state = 'active' \
           AND gp.start_date <= now() AND gp.end_date > now() \
         LIMIT 1",
    )
    .bind(course_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let has_grading_periods: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM grading_period_groups gpg \
         JOIN grading_periods gp ON gp.grading_period_group_id = gpg.id \
         WHERE gpg.course_id = $1 \
           AND gpg.workflow_state = 'active' \
           AND gp.workflow_state = 'active' \
         LIMIT 1",
    )
    .bind(course_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok((row.map(|row| row.0), has_grading_periods.is_some()))
}

// ---------------------------------------------------------------------------
// Assignment overrides
// ---------------------------------------------------------------------------

/// Canvas `AssignmentOverride`
/// (`app/graphql/types/assignment_override_type.rb`).
///
/// Canvas declares the field on the assignment as
/// `field :assignment_overrides, AssignmentOverrideType.connection_type, null: true`
/// (`app/graphql/types/assignment_type.rb:741-750`).
#[derive(Debug, Clone)]
pub struct AssignmentOverride {
    pub(crate) row_id: i64,
    pub(crate) title: String,
    pub(crate) due_at: Option<DateTime<Utc>>,
    pub(crate) lock_at: Option<DateTime<Utc>>,
    pub(crate) unlock_at: Option<DateTime<Utc>>,
    /// Canvas `AssignmentOverride.set` — the students this override applies
    /// to.
    pub(crate) set: Option<AssignmentOverrideSet>,
    pub(crate) created_at: Option<DateTime<Utc>>,
    pub(crate) updated_at: Option<DateTime<Utc>>,
}

#[Object]
impl AssignmentOverride {
    /// Canvas `AssignmentOverride.id` — the plain local id (the documented id
    /// deviation, `src/node.rs`).
    async fn id(&self) -> ID {
        ID(self.row_id.to_string())
    }

    /// Canvas `AssignmentOverride._id` — the legacy canvas id
    /// (`Interfaces::LegacyIDInterface`,
    /// `app/graphql/interfaces/legacy_id_interface.rb:22`).
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        ID(self.row_id.to_string())
    }

    /// Canvas `AssignmentOverride.title`.
    async fn title(&self) -> &str {
        &self.title
    }

    /// Canvas `AssignmentOverride.dueAt`.
    async fn due_at(&self) -> Option<DateTime<Utc>> {
        self.due_at
    }

    /// Canvas `AssignmentOverride.lockAt`.
    async fn lock_at(&self) -> Option<DateTime<Utc>> {
        self.lock_at
    }

    /// Canvas `AssignmentOverride.unlockAt`.
    async fn unlock_at(&self) -> Option<DateTime<Utc>> {
        self.unlock_at
    }

    /// Canvas `AssignmentOverride.set` — "This object specifies what students
    /// this override applies to".
    async fn set(&self) -> Option<&AssignmentOverrideSet> {
        self.set.as_ref()
    }

    /// Canvas `AssignmentOverride.createdAt`.
    async fn created_at(&self) -> Option<DateTime<Utc>> {
        self.created_at
    }

    /// Canvas `AssignmentOverride.updatedAt`.
    async fn updated_at(&self) -> Option<DateTime<Utc>> {
        self.updated_at
    }
}

/// Canvas `AssignmentOverrideSet` — the union of the kinds of student set an
/// override can apply to (`schema.graphql`: `union AssignmentOverrideSet =
/// AdhocStudents | Course | Group | Noop | Section`).
#[derive(Debug, Clone, async_graphql::Union)]
pub enum AssignmentOverrideSet {
    /// Canvas `AdhocStudents` — the ad-hoc students of the override.
    AdhocStudents(AdhocStudents),
    /// Canvas `Course` — every student of the course.
    Course(crate::Course),
    /// Canvas `Group` — the members of the group.
    Group(crate::groups::Group),
    /// Canvas `Noop` — the override applies to nobody.
    Noop(crate::graphql_enums_inputs::Noop),
    /// Canvas `Section` — the students of the section.
    Section(crate::terms_sections::CourseSection),
}

/// Canvas `AdhocStudents` (`schema.graphql`: `type AdhocStudents { students:
/// [User!] }`).
#[derive(Debug, Clone, SimpleObject)]
pub struct AdhocStudents {
    pub students: Vec<crate::User>,
}

/// Canvas `AssignmentOverrideEdge` — the relay edge of the override
/// connection.
#[derive(Debug, Clone, SimpleObject)]
pub struct AssignmentOverrideEdge {
    pub cursor: String,
    pub node: AssignmentOverride,
}

/// Canvas `AssignmentOverrideConnection` — the relay connection of the
/// assignment's overrides.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct AssignmentOverrideConnection {
    pub edges: Vec<AssignmentOverrideEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl AssignmentOverrideConnection {
    /// Canvas `AssignmentOverrideConnection.nodes` — `nodes: [AssignmentOverride]`.
    ///
    /// Canvas declares `nodes` on every relay connection and its `nodes` is
    /// the same list as `edges`, so the port derives it from the edges.
    async fn nodes(&self) -> Option<Vec<Option<AssignmentOverride>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

/// The override rows of one assignment.
#[derive(Debug, Clone, sqlx::FromRow)]
struct OverrideRow {
    id: i64,
    title: String,
    due_at: Option<DateTime<Utc>>,
    lock_at: Option<DateTime<Utc>>,
    unlock_at: Option<DateTime<Utc>>,
    student_ids: Vec<i64>,
    course_section_id: Option<i64>,
    group_id: Option<i64>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

/// The overrides of one assignment, with their student sets.
///
/// Canvas `Assignment.assignment_overrides` is
/// `AssignmentOverrideApplicator.overrides_for_assignment_and_user`
/// (`app/graphql/types/assignment_type.rb:741-750`): the overrides that
/// apply to the caller. The port answers the assignment's active overrides,
/// which is what the caller sees for their own overrides.
async fn fetch_assignment_overrides(
    pool: &PgPool,
    assignment_id: i64,
) -> Result<Vec<AssignmentOverride>, async_graphql::Error> {
    let rows: Vec<OverrideRow> = sqlx::query_as(
        r#"
        SELECT id, title, due_at, lock_at, unlock_at, student_ids,
               course_section_id, group_id, created_at, updated_at
        FROM assignment_overrides
        WHERE assignment_id = $1
          AND workflow_state <> 'deleted'
        ORDER BY id
        "#,
    )
    .bind(assignment_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut overrides = Vec::with_capacity(rows.len());
    for row in rows {
        let set = if let Some(section_id) = row.course_section_id {
            match crate::terms_sections::fetch_section_unchecked(pool, section_id).await? {
                Some(section) => Some(AssignmentOverrideSet::Section(section)),
                None => Some(AssignmentOverrideSet::Noop(
                    crate::graphql_enums_inputs::Noop { noop: true },
                )),
            }
        } else if let Some(group_id) = row.group_id {
            match crate::groups::fetch_group(pool, group_id).await? {
                Some(group) => Some(AssignmentOverrideSet::Group(group)),
                None => Some(AssignmentOverrideSet::Noop(
                    crate::graphql_enums_inputs::Noop { noop: true },
                )),
            }
        } else if !row.student_ids.is_empty() {
            let mut students = Vec::with_capacity(row.student_ids.len());
            for student_id in &row.student_ids {
                if let Some(student) = crate::fetch_user(pool, *student_id).await? {
                    students.push(student);
                }
            }
            Some(AssignmentOverrideSet::AdhocStudents(AdhocStudents {
                students,
            }))
        } else {
            Some(AssignmentOverrideSet::Noop(
                crate::graphql_enums_inputs::Noop { noop: true },
            ))
        };

        overrides.push(AssignmentOverride {
            row_id: row.id,
            title: row.title,
            due_at: row.due_at,
            lock_at: row.lock_at,
            unlock_at: row.unlock_at,
            set,
            created_at: Some(row.created_at),
            updated_at: Some(row.updated_at),
        });
    }
    Ok(overrides)
}

/// Fetch one page of a course's assignments.
///
/// Canvas `Course.assignmentsConnection`
/// (`app/graphql/interfaces/assignments_connection_interface.rb:80-113`):
/// the filter is Canvas' `AssignmentFilter`, the scope is
/// `assignments_scope` (`:27-79`) and the order is `apply_assignment_order`
/// (`:104-118`).
///
/// The filter rules the port reproduces:
/// - `userId` scopes the list to that user; a caller who may not read that
///   user's submissions gets an empty list
///   (`can_current_user_read_given_user_submissions`, `:91-97`);
/// - `searchTerm` narrows the title with Canvas' wildcard
///   (`Assignment.wildcard`, `config/initializers/active_record.rb:377-397`);
/// - `submissionTypes` keeps the assignments whose submission types overlap;
/// - `gradingPeriodId` keeps the assignments of that grading period.
///
/// Documented deviations (reported to the coordinator):
/// - Canvas joins `submissions` for the grading-period filter
///   (`:71-75`); the port's `submissions` table has no `grading_period_id`
///   column, so the port filters on `assignments.grading_period_id`.
/// - Canvas's `apply_assignment_order` INNER-joins the assignment group, so
///   Canvas never lists a group-less assignment; the port LEFT-joins, so a
///   group-less assignment is still listed (sorted last).
pub(crate) async fn fetch_assignment_page(
    pool: &PgPool,
    course_id: i64,
    first: Option<i32>,
    after: Option<&str>,
    filter: Option<&AssignmentFilter>,
    caller_id: i64,
    caller_is_admin: bool,
) -> Result<AssignmentConnection, async_graphql::Error> {
    let page_size = first.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;
    let after_key = match after {
        None => None,
        Some(cursor) => Some(
            decode_assignment_cursor(cursor)
                .ok_or_else(|| async_graphql::Error::new("invalid cursor"))?,
        ),
    };

    // Canvas' `scoped_user` is the current user unless the filter names one
    // (`app/graphql/interfaces/assignments_connection_interface.rb:28`).
    let scoped_user_id = match filter.and_then(|f| f.user_id.as_ref()) {
        None => caller_id,
        Some(raw) => raw
            .parse::<i64>()
            .map_err(|_| async_graphql::Error::new("user not found"))?,
    };

    // Canvas returns nothing when the caller may not read the scoped user's
    // submissions (`app/graphql/interfaces/assignments_connection_interface.rb:31-34`).
    if !caller_can_read_user_submissions(
        pool,
        course_id,
        caller_id,
        scoped_user_id,
        caller_is_admin,
    )
    .await?
    {
        return Ok(empty_assignment_connection(after.is_some()));
    }

    let sees_unpublished = scoped_user_sees_unpublished(pool, course_id, scoped_user_id).await?;

    // Canvas' grading-period rule
    // (`app/graphql/interfaces/assignments_connection_interface.rb:88-113`).
    //
    // Canvas passes the filter's grading period when the filter names one,
    // and otherwise the course's *current* grading period — and answers with
    // nothing when the course has grading periods but none of them is
    // current.
    let filter_grading_period = filter.and_then(|f| f.grading_period_id.as_ref());
    let grading_period_id = match filter_grading_period {
        Some(raw) => Some(
            raw.parse::<i64>()
                .map_err(|_| async_graphql::Error::new("grading period not found"))?,
        ),
        None => {
            let (current, has_grading_periods) = current_grading_period(pool, course_id).await?;
            if has_grading_periods {
                // Outside every grading period Canvas answers with nothing.
                if current.is_none() {
                    return Ok(empty_assignment_connection(after.is_some()));
                }
                current
            } else {
                None
            }
        }
    };

    let search_pattern = filter
        .and_then(|f| f.search_term.as_ref())
        .filter(|term| !term.trim().is_empty())
        .map(|term| wildcard_pattern(term));
    let submission_types: Option<Vec<String>> = filter
        .and_then(|f| f.submission_types.as_ref())
        .map(|types| types.iter().map(|ty| ty.as_str().to_string()).collect());

    let sql = format!(
        r#"
        SELECT a.id, a.course_id, a.title AS name, a.description,
               a.points_possible::float8 AS points_possible, a.due_at,
               a.created_at, a.updated_at, a.allowed_attempts,
               a.allowed_extensions, a.assignment_group_id, a.grading_type,
               a.group_category_id, a.lock_at, a.unlock_at, a.submission_types,
               a.workflow_state,
               COALESCE(ag.position, {missing})::bigint + {bias} AS order_group_position,
               COALESCE(a.position, {missing})::bigint + {bias} AS order_position
        FROM assignments a
        LEFT JOIN assignment_groups ag ON ag.id = a.assignment_group_id
        WHERE a.course_id = $1
          AND a.workflow_state <> 'deleted'
          AND ($2::text IS NULL OR a.workflow_state = $2)
          AND ($3::text IS NULL OR a.title ILIKE $3)
          AND (
                $4::text[] IS NULL
                OR string_to_array(
                     CASE WHEN COALESCE(a.submission_types, '') = ''
                          THEN 'none' ELSE a.submission_types END,
                     ',')::text[] && $4::text[]
              )
          AND ($5::bigint IS NULL OR a.grading_period_id = $5)
          AND (
                $6::bigint IS NULL
                OR (
                     COALESCE(ag.position, {missing})::bigint + {bias},
                     COALESCE(a.position, {missing})::bigint + {bias},
                     a.id
                   ) > ($6::bigint, $7::bigint, $8::bigint)
              )
        ORDER BY COALESCE(ag.position, {missing})::bigint + {bias},
                 COALESCE(a.position, {missing})::bigint + {bias},
                 a.id
        LIMIT $9
        "#,
        missing = POSITION_MISSING,
        bias = POSITION_BIAS,
    );

    let mut rows: Vec<AssignmentPageRow> = sqlx::query_as(&sql)
        .bind(course_id)
        .bind(if sees_unpublished {
            None
        } else {
            Some("published")
        })
        .bind(search_pattern)
        .bind(submission_types)
        .bind(grading_period_id)
        .bind(after_key.map(|key| key.group_position))
        .bind(after_key.map(|key| key.position))
        .bind(after_key.map(|key| key.id))
        .bind((page_size + 1) as i64)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;

    let has_next_page = rows.len() > page_size;
    rows.truncate(page_size);

    let edges: Vec<AssignmentEdge> = rows
        .into_iter()
        .map(|row| {
            let key = AssignmentOrderKey {
                group_position: row.order_group_position,
                position: row.order_position,
                id: row.assignment.id,
            };
            AssignmentEdge {
                cursor: encode_assignment_cursor(&key),
                node: row.assignment.into(),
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
