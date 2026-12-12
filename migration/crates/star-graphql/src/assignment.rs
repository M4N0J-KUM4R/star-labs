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
    grading_standards_account_notifications::GradingStandard,
    graphql_enums_inputs::{
        wildcard_pattern, AssignmentFilter, GradingType, SubmissionSearchFilterInput,
        SubmissionType,
    },
    groups::GroupSet,
    modules::Module,
    mutations::AssignmentState,
    root_types::{AssignmentGroup, Rubric, RubricAssociation},
    GraphQLContext, PageInfo, User, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE,
};

// ---------------------------------------------------------------------------
// Database row (runtime sqlx::query_as + FromRow, like every other crate)
// ---------------------------------------------------------------------------

/// The `assignments` columns the port reads. Every read of an assignment row
/// goes through this list, so the row struct and the SQL cannot drift apart.
pub(crate) const ASSIGNMENT_COLUMNS: &str = "id, course_id, title AS name, description, \
     points_possible::float8 AS points_possible, due_at, created_at, updated_at, \
     allowed_attempts, allowed_extensions, assignment_group_id, grading_type, \
     group_category_id, lock_at, unlock_at, submission_types, workflow_state, \
     position, grading_period_id, grading_standard_id, has_submitted_submissions, \
     omit_from_final_grade, moderated_grading, grades_published_at";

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
    /// Canvas `assignments.position` — the order the assignment is shown in
    /// its group.
    pub(crate) position: Option<i32>,
    /// Canvas `assignments.grading_period_id`.
    pub(crate) grading_period_id: Option<i64>,
    /// Canvas `assignments.grading_standard_id`.
    pub(crate) grading_standard_id: Option<i64>,
    /// Canvas `assignments.has_submitted_submissions` — the counter cache
    /// Canvas keeps for `Assignment.hasSubmittedSubmissions`.
    pub(crate) has_submitted_submissions: Option<bool>,
    /// Canvas `assignments.omit_from_final_grade`.
    pub(crate) omit_from_final_grade: Option<bool>,
    /// Canvas `assignments.moderated_grading`.
    pub(crate) moderated_grading: Option<bool>,
    /// Canvas `assignments.grades_published_at`.
    pub(crate) grades_published_at: Option<DateTime<Utc>>,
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
    /// Canvas `assignments.position` — the order the assignment is shown in
    /// its group (`app/graphql/types/assignment_type.rb:337-340`).
    pub position: Option<i32>,
    /// Canvas `assignments.grading_period_id`.
    pub grading_period_id: Option<i64>,
    /// Canvas `assignments.grading_standard_id`.
    pub grading_standard_id: Option<i64>,
    /// Canvas `assignments.has_submitted_submissions`.
    pub has_submitted_submissions: Option<bool>,
    /// Canvas `assignments.omit_from_final_grade`.
    pub omit_from_final_grade: Option<bool>,
    /// Canvas `assignments.moderated_grading`.
    pub moderated_grading: Option<bool>,
    /// Canvas `assignments.grades_published_at`.
    pub grades_published_at: Option<DateTime<Utc>>,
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
        self.allowed_extensions.as_deref().map(split_csv)
    }

    /// Canvas `Assignment.assignmentGroupId` — the id of the group the
    /// assignment is in (`app/graphql/types/assignment_type.rb`).
    async fn assignment_group_id(&self) -> Option<ID> {
        self.assignment_group_id.map(|id| ID(id.to_string()))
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
    /// Canvas reads `assignments.grade_group_students_individually`, and
    /// that column is `boolean NOT NULL DEFAULT false`
    /// (`db/migrate/20101210192618_init_canvas_db.rb:820`), so Canvas
    /// answers FALSE for every assignment that has not been set to grade
    /// its students one by one. The port's `assignments` table carries no
    /// such column, so no assignment it holds can have it set: the
    /// faithful answer is false, not null.
    async fn grade_group_students_individually(&self) -> Option<bool> {
        Some(false)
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
    async fn unlock_at(&self) -> Option<DateTime<Utc>> {
        self.unlock_at
    }

    /// Paginated submissions for this assignment (LIMIT first+1, ORDER BY
    /// id). Roster parity with `Course.enrollmentsConnection`: admins and
    /// course teachers see every submission, anyone else sees only their own.
    /// A student with no submission gets empty edges — star-lms stores no
    /// unsubmitted placeholder rows.
    /// Canvas `Assignment.submissionsConnection`
    /// (`app/graphql/types/assignment_type.rb:782-800`).
    ///
    /// Canvas takes a `SubmissionSearchFilterInput` and an `order_by`
    /// (`:784-785`); the port takes the filter and applies its `userId`
    /// (`:67-70` of `submission_search_filter_input_type.rb`).
    async fn submissions_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
        filter: Option<SubmissionSearchFilterInput>,
    ) -> Result<Option<SubmissionConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let filter_user_id = match filter.as_ref().and_then(|f| f.user_id.as_ref()) {
            Some(raw) => Some(
                raw.0
                    .parse::<i64>()
                    .map_err(|_| async_graphql::Error::new(format!("invalid user id: {raw:?}")))?,
            ),
            None => None,
        };
        Ok(Some(
            submission::fetch_visible_submission_page(
                &gctx.pool,
                gctx.auth_user.id,
                gctx.is_admin(),
                self.id,
                self.course_id,
                filter_user_id,
                first,
                after.as_deref(),
            )
            .await?,
        ))
    }

    // -- the grade summary's own fields --------------------------------------
    //
    // Canvas declares them on `Types::AssignmentType`
    // (`app/graphql/types/assignment_type.rb`).

    /// Canvas `Assignment.htmlUrl`
    /// (`app/graphql/types/assignment_type.rb:614-626`).
    ///
    /// Canvas renders an absolute URL from the REQUEST's host
    /// (`context[:request].host_with_port`); the port's GraphQL context
    /// carries no request host, so it answers null — a documented
    /// deviation, not a silent difference.
    async fn html_url(&self) -> Option<String> {
        None
    }

    /// Canvas `Assignment.gradesPublished`
    /// (`app/graphql/types/assignment_type.rb:691-694`).
    ///
    /// Canvas reads `assignment.grades_published?`
    /// (`app/models/abstract_assignment.rb:2901-2903`): true unless the
    /// assignment is moderated and its grades have not been published yet.
    async fn grades_published(&self) -> Option<bool> {
        Some(!self.moderated_grading.unwrap_or(false) || self.grades_published_at.is_some())
    }

    /// Canvas `Assignment.gradingPeriodId`
    /// (`app/graphql/types/assignment_type.rb:665-669`).
    async fn grading_period_id(&self) -> Option<ID> {
        self.grading_period_id.map(|id| ID(id.to_string()))
    }

    /// Canvas `Assignment.gradingStandard`
    /// (`app/graphql/types/assignment_type.rb:812-815`).
    async fn grading_standard(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<GradingStandard>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(standard_id) = self.grading_standard_id else {
            return Ok(None);
        };
        crate::grading_standards_account_notifications::fetch_grading_standard(
            &gctx.pool,
            standard_id,
        )
        .await
    }

    /// Canvas `Assignment.hasSubmittedSubmissions`
    /// (`app/graphql/types/assignment_type.rb:470-481`).
    async fn has_submitted_submissions(&self) -> Option<bool> {
        self.has_submitted_submissions
    }

    /// Canvas `Assignment.omitFromFinalGrade`
    /// (`app/graphql/types/assignment_type.rb:482-485`).
    async fn omit_from_final_grade(&self) -> Option<bool> {
        self.omit_from_final_grade
    }

    /// Canvas `Assignment.position`
    /// (`app/graphql/types/assignment_type.rb:337-340`).
    async fn position(&self) -> Option<i32> {
        self.position
    }

    /// Canvas `Assignment.scoreStatistic`
    /// (`app/graphql/types/assignment_type.rb:862-876`).
    ///
    /// Canvas answers the statistics only to a caller who may read the
    /// course as an admin or whose own submission is eligible
    /// (`:863-876`). The port stores no score statistics, so it answers
    /// null — a documented deviation.
    async fn score_statistic(
        &self,
    ) -> Option<crate::entities_modules_discussions_submissions::AssignmentScoreStatistic> {
        None
    }

    /// Canvas `Assignment.ltiAssetProcessorsConnection`
    /// (`app/graphql/types/assignment_type.rb:835-842`).
    ///
    /// Canvas answers null unless the account has the `lti_asset_processor`
    /// feature (`:838`); the port has no asset processors, so it answers
    /// null.
    async fn lti_asset_processors_connection(
        &self,
        first: Option<i32>,
        after: Option<String>,
    ) -> Option<LtiAssetProcessorConnection> {
        let _ = (first, after);
        None
    }

    /// Canvas `Assignment.suppressAssignment`
    /// (`app/graphql/types/assignment_type.rb:398-401`) — non-null.
    ///
    /// Canvas reads the assignment's own `suppress_assignment` column, which
    /// defaults to false; the port's `assignments` table has no such column
    /// (migration 0231 brought in the other Canvas assignment columns), so
    /// it answers false.
    async fn suppress_assignment(&self) -> bool {
        false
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
            lock_at: row.lock_at.map(|naive| naive.and_utc()),
            unlock_at: row.unlock_at.map(|naive| naive.and_utc()),
            submission_types: row.submission_types,
            workflow_state: row.workflow_state,
            position: row.position,
            grading_period_id: row.grading_period_id,
            grading_standard_id: row.grading_standard_id,
            has_submitted_submissions: row.has_submitted_submissions,
            omit_from_final_grade: row.omit_from_final_grade,
            moderated_grading: row.moderated_grading,
            grades_published_at: row.grades_published_at,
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
               a.position, a.grading_period_id, a.grading_standard_id,
               a.has_submitted_submissions, a.omit_from_final_grade,
               a.moderated_grading, a.grades_published_at,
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

// ---------------------------------------------------------------------------
// The grade summary's schema surface
// ---------------------------------------------------------------------------
//
// Canvas' `GetAssignments` document (ui/features/grade_summary/graphql/Assignments.ts,
// pinned at canvas-src @ 1c9f0bb) selects these types beside the assignment
// and the submission:
//
// - `AssignmentScoreStatistic` (app/graphql/types/assignment_type.rb:184-215)
// - `LtiAssetProcessor` (app/graphql/types/lti_asset_processor_type.rb)
// - `LtiAssetReport` (app/graphql/types/lti_asset_report_type.rb)
// - `RubricAssessment` / `RubricAssessmentRating`
//   (app/graphql/types/rubric_assessment_type.rb)
// - `SubmissionComment` (app/graphql/types/submission_comment_type.rb)
//
// The port stores no score statistics, no LTI asset processors or reports and
// no rubric assessments, so those connections are empty and those objects
// have no rows. The TYPES are still declared, with Canvas' field names and
// nullability, so the pinned document is ANSWERED rather than rejected.

/// Canvas GraphQL `LtiAssetProcessor`
/// (`app/graphql/types/lti_asset_processor_type.rb`).
#[derive(Debug, Clone)]
pub struct LtiAssetProcessor {
    pub id: ID,
    pub title: String,
    pub icon_or_tool_icon_url: Option<String>,
    pub external_tool_id: Option<i64>,
}

#[Object]
impl LtiAssetProcessor {
    /// Canvas `LtiAssetProcessor._id` — the legacy canvas id.
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        self.id.clone()
    }

    async fn title(&self) -> &str {
        &self.title
    }

    async fn icon_or_tool_icon_url(&self) -> Option<&str> {
        self.icon_or_tool_icon_url.as_deref()
    }

    /// Canvas `LtiAssetProcessor.externalTool` — the tool that owns the
    /// processor.
    async fn external_tool(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<crate::external_tools::ExternalTool>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(tool_id) = self.external_tool_id else {
            return Ok(None);
        };
        crate::external_tools::fetch_external_tool(&gctx.pool, tool_id).await
    }
}

/// Relay connection edge for `LtiAssetProcessor`.
#[derive(Debug, Clone, SimpleObject)]
pub struct LtiAssetProcessorEdge {
    pub cursor: String,
    pub node: LtiAssetProcessor,
}

/// Relay connection for `LtiAssetProcessor`.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct LtiAssetProcessorConnection {
    pub edges: Vec<LtiAssetProcessorEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl LtiAssetProcessorConnection {
    /// Canvas `LtiAssetProcessorConnection.nodes`.
    async fn nodes(&self) -> Option<Vec<Option<LtiAssetProcessor>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

/// Canvas GraphQL `LtiAssetReport`
/// (`app/graphql/types/lti_asset_report_type.rb`).
#[derive(Debug, Clone)]
pub struct LtiAssetReport {
    pub id: ID,
    pub comment: Option<String>,
    pub error_code: Option<String>,
    pub indication_alt: Option<String>,
    pub indication_color: Option<String>,
    pub launch_url_path: Option<String>,
    pub priority: Option<i32>,
    pub processing_progress: Option<String>,
    pub processor_id: Option<i64>,
    pub resubmit_available: Option<bool>,
    pub result: Option<String>,
    pub result_truncated: Option<bool>,
    pub title: Option<String>,
}

#[Object]
impl LtiAssetReport {
    /// Canvas `LtiAssetReport._id` — the legacy canvas id.
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        self.id.clone()
    }

    async fn comment(&self) -> Option<&str> {
        self.comment.as_deref()
    }

    async fn error_code(&self) -> Option<&str> {
        self.error_code.as_deref()
    }

    async fn indication_alt(&self) -> Option<&str> {
        self.indication_alt.as_deref()
    }

    async fn indication_color(&self) -> Option<&str> {
        self.indication_color.as_deref()
    }

    async fn launch_url_path(&self) -> Option<&str> {
        self.launch_url_path.as_deref()
    }

    async fn priority(&self) -> Option<i32> {
        self.priority
    }

    async fn processing_progress(&self) -> Option<&str> {
        self.processing_progress.as_deref()
    }

    async fn processor_id(&self) -> Option<ID> {
        self.processor_id.map(|id| ID(id.to_string()))
    }

    async fn resubmit_available(&self) -> Option<bool> {
        self.resubmit_available
    }

    async fn result(&self) -> Option<&str> {
        self.result.as_deref()
    }

    async fn result_truncated(&self) -> Option<bool> {
        self.result_truncated
    }

    async fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// Canvas `LtiAssetReport.asset` — the submission the report is about.
    async fn asset(&self) -> Option<LtiAssetReportAsset> {
        None
    }
}

/// Canvas GraphQL `LtiAssetReport.asset`.
#[derive(Debug, Clone)]
pub struct LtiAssetReportAsset {
    pub attachment_id: Option<ID>,
    pub submission_attempt: Option<i32>,
    pub attachment_name: Option<String>,
}

#[Object]
impl LtiAssetReportAsset {
    /// Canvas `LtiAssetReportAsset.attachmentId`.
    async fn attachment_id(&self) -> Option<ID> {
        self.attachment_id.clone()
    }

    /// Canvas `LtiAssetReportAsset.submissionAttempt`.
    async fn submission_attempt(&self) -> Option<i32> {
        self.submission_attempt
    }

    /// Canvas `LtiAssetReportAsset.attachmentName`.
    async fn attachment_name(&self) -> Option<&str> {
        self.attachment_name.as_deref()
    }

    /// Canvas `LtiAssetReportAsset.discussionEntryVersion` — the discussion
    /// entry the report is about.
    async fn discussion_entry_version(&self) -> Option<LtiAssetReportDiscussionEntryVersion> {
        None
    }
}

/// Canvas GraphQL `LtiAssetReport.asset.discussionEntryVersion`.
#[derive(Debug, Clone)]
pub struct LtiAssetReportDiscussionEntryVersion {
    pub id: ID,
    pub message_intro: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
}

#[Object]
impl LtiAssetReportDiscussionEntryVersion {
    /// Canvas `LtiAssetReportDiscussionEntryVersion._id`.
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        self.id.clone()
    }

    async fn message_intro(&self) -> Option<&str> {
        self.message_intro.as_deref()
    }

    async fn created_at(&self) -> Option<DateTime<Utc>> {
        self.created_at
    }
}

/// Relay connection edge for `LtiAssetReport`.
#[derive(Debug, Clone, SimpleObject)]
pub struct LtiAssetReportEdge {
    pub cursor: String,
    pub node: LtiAssetReport,
}

/// Relay connection for `LtiAssetReport`.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct LtiAssetReportConnection {
    pub edges: Vec<LtiAssetReportEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl LtiAssetReportConnection {
    /// Canvas `LtiAssetReportConnection.nodes`.
    async fn nodes(&self) -> Option<Vec<Option<LtiAssetReport>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

/// Relay connection edge for `RubricAssessment`.
#[derive(Debug, Clone, SimpleObject)]
pub struct RubricAssessmentEdge {
    pub cursor: String,
    pub node: crate::mutations_batch_c::RubricAssessment,
}

/// Relay connection for `RubricAssessment`.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct RubricAssessmentConnection {
    pub edges: Vec<RubricAssessmentEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl RubricAssessmentConnection {
    /// Canvas `RubricAssessmentConnection.nodes`.
    async fn nodes(&self) -> Option<Vec<Option<crate::mutations_batch_c::RubricAssessment>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

/// One assignment by its id — the `ModuleItem.content` lookup.
pub(crate) async fn fetch_assignment(
    pool: &PgPool,
    id: i64,
) -> Result<Option<Assignment>, async_graphql::Error> {
    let row: Option<AssignmentRow> = sqlx::query_as(&format!(
        "SELECT {ASSIGNMENT_COLUMNS} FROM assignments WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row.map(Assignment::from))
}

/// The empty rubric-assessments connection.
///
/// Canvas answers a connection with nothing in it, not a null one.
pub(crate) fn empty_rubric_assessments() -> RubricAssessmentConnection {
    RubricAssessmentConnection {
        edges: Vec::new(),
        page_info: PageInfo::new(false, false, None, None),
    }
}

/// Fetch the comments on a submission.
///
/// Canvas' `Submission.commentsConnection` returns the submission's visible
/// comments (`app/graphql/types/submission_comment_type.rb`); the port reads
/// them from `submission_comments` (migration 0026).
pub(crate) async fn fetch_submission_comments(
    pool: &PgPool,
    submission_id: i64,
) -> Result<SubmissionCommentConnection, async_graphql::Error> {
    #[derive(Debug, Clone, sqlx::FromRow)]
    struct CommentRow {
        id: i64,
        comment: Option<String>,
        author_id: Option<i64>,
        created_at: DateTime<Utc>,
    }

    let rows: Vec<CommentRow> = sqlx::query_as(
        r#"
        SELECT id, comment, author_id, created_at
        FROM submission_comments
        WHERE submission_id = $1 AND workflow_state = 'active'
        ORDER BY id
        "#,
    )
    .bind(submission_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let edges: Vec<SubmissionCommentEdge> = rows
        .into_iter()
        .map(|row| SubmissionCommentEdge {
            cursor: encode_cursor(row.id),
            node: crate::root_types::SubmissionComment {
                id: row.id,
                submission_id,
                author_id: row.author_id.unwrap_or_default(),
                comment: row.comment,
                created_at: row.created_at,
                updated_at: row.created_at,
            },
        })
        .collect();
    let start_cursor = edges.first().map(|edge| edge.cursor.clone());
    let end_cursor = edges.last().map(|edge| edge.cursor.clone());
    Ok(SubmissionCommentConnection {
        edges,
        page_info: PageInfo::new(false, false, start_cursor, end_cursor),
    })
}

/// Relay connection edge for `SubmissionComment`.
#[derive(Debug, Clone, SimpleObject)]
pub struct SubmissionCommentEdge {
    pub cursor: String,
    pub node: crate::root_types::SubmissionComment,
}

/// Relay connection for `SubmissionComment`.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct SubmissionCommentConnection {
    pub edges: Vec<SubmissionCommentEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl SubmissionCommentConnection {
    /// Canvas `SubmissionCommentConnection.nodes`.
    async fn nodes(&self) -> Option<Vec<Option<crate::root_types::SubmissionComment>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

// ---------------------------------------------------------------------------
// The grade summary's own field names on the port's existing types
// ---------------------------------------------------------------------------
//
// The port already carries a type for each of these Canvas names — the
// mutation payload's `RubricAssessment`, the rubric rating, the score
// statistic and the submission comment. They are the same Canvas TYPES, so
// they carry the field names the pinned document selects; the fields below
// are the ones the port's own rows do not carry, and they answer null (or
// an empty list) the way Canvas answers them when there is nothing to say.

/// Canvas' `RubricAssessment` field names
/// (`app/graphql/types/rubric_assessment_type.rb`).
#[ComplexObject]
impl crate::mutations_batch_c::RubricAssessment {
    /// Canvas `RubricAssessment._id` — the legacy canvas id.
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        self.id.clone()
    }

    /// Canvas `RubricAssessment.artifactAttempt`.
    ///
    /// The port's `rubric_assessments` row carries no attempt, so it answers
    /// null.
    async fn artifact_attempt(&self) -> Option<i32> {
        None
    }

    /// Canvas `RubricAssessment.assessmentType`.
    async fn assessment_type(&self) -> Option<String> {
        None
    }

    /// Canvas `RubricAssessment.assessor` — the user who assessed.
    async fn assessor(&self, ctx: &Context<'_>) -> Result<Option<User>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Ok(assessor_id) = self.assessor_id.0.parse::<i64>() else {
            return Ok(None);
        };
        crate::fetch_user(&gctx.pool, assessor_id).await
    }

    /// Canvas `RubricAssessment.assessmentRatings` — the criterion ratings.
    ///
    /// Canvas' field is `assessmentRatings`
    /// (`ui/shared/assignments/graphql/student/RubricAssessment.js:38`).
    async fn assessment_ratings(
        &self,
    ) -> Option<Vec<crate::entities_modules_discussions_submissions::RubricAssessmentRating>> {
        None
    }

    /// Canvas `RubricAssessment.rubricAssociation`.
    async fn rubric_association(&self) -> Option<RubricAssociation> {
        None
    }
}

/// Canvas' `RubricAssessmentRating` field names
/// (`app/graphql/types/rubric_assessment_rating_type.rb`).
#[ComplexObject]
impl crate::entities_modules_discussions_submissions::RubricAssessmentRating {
    /// Canvas `RubricAssessmentRating._id` — the legacy canvas id.
    #[graphql(name = "_id")]
    async fn _id(&self) -> Option<String> {
        self.rating_id.clone()
    }

    /// Canvas `RubricAssessmentRating.criterion` — the criterion rated.
    async fn criterion(&self) -> Option<crate::root_types::RubricCriterion> {
        None
    }

    /// Canvas `RubricAssessmentRating.comments`.
    async fn comments(&self) -> Option<&str> {
        None
    }

    /// Canvas `RubricAssessmentRating.commentsHtml`.
    async fn comments_html(&self) -> Option<&str> {
        None
    }

    /// Canvas `RubricAssessmentRating.description`.
    async fn description(&self) -> Option<&str> {
        None
    }

    /// Canvas `RubricAssessmentRating.outcome` — the outcome measured.
    async fn outcome(&self) -> Option<crate::root_types::LearningOutcome> {
        None
    }

    /// Canvas `RubricAssessmentRating.artifactAttempt`.
    async fn artifact_attempt(&self) -> Option<i32> {
        None
    }

    /// Canvas `RubricAssessmentRating.rubricAssessmentId`.
    async fn rubric_assessment_id(&self) -> Option<ID> {
        None
    }
}

/// Canvas' `AssignmentScoreStatistic` field names
/// (`app/graphql/types/assignment_type.rb:184-215`).
#[ComplexObject]
impl crate::entities_modules_discussions_submissions::AssignmentScoreStatistic {
    /// Canvas `AssignmentScoreStatistic.lowerQ`.
    async fn lower_q(&self) -> Option<f64> {
        None
    }

    /// Canvas `AssignmentScoreStatistic.maximum`.
    async fn maximum(&self) -> Option<f64> {
        None
    }

    /// Canvas `AssignmentScoreStatistic.median`.
    async fn median(&self) -> Option<f64> {
        None
    }

    /// Canvas `AssignmentScoreStatistic.minimum`.
    async fn minimum(&self) -> Option<f64> {
        None
    }

    /// Canvas `AssignmentScoreStatistic.upperQ`.
    async fn upper_q(&self) -> Option<f64> {
        None
    }
}
