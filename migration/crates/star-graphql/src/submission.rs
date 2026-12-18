//! Submission object type + `Assignment.submissionsConnection` (issue #48).
//!
//! Mirrors the conventions of the merged foundation slice in `lib.rs` and the
//! assignment slice in `assignment.rs`: camelCase field names, relay-style
//! connection with `edges { cursor node }` + `pageInfo { hasNextPage
//! endCursor }`, opaque cursors, `LIMIT first+1` ordered by id.
//!
//! Canvas shape reference: `app/graphql/types/submission_type.rb` +
//! `interfaces/submission_interface.rb`. Omitted for missing columns and
//! documented in `specs/gql/submissions-discussions.md`: `enteredScore` /
//! `enteredGrade` (no columns), Canvas-computed fields (`late`, `missing`,
//! `secondsLate`, …), the object ref `assignment` and the comment/history
//! connections (later slices). `submissions.grader_id` exists but Canvas's
//! Submission type has no `graderId` field, so it is not exposed.
//!
//! `grade` and `user` are here now: `submissions.grade` is Canvas' own column
//! (migration 0231) and `submissions.user_id` points at the `users` row.
//! Both carry Canvas' guards — `Submission.grade` and `Submission.score` go
//! through `protect_submission_grades` (so a caller who may not read the grade
//! gets null), and `Submission.user` is hidden for an anonymised assignment.
//!
//! Authorization: the connection is only reachable through
//! `course(id) → assignmentsConnection` (enrolled users of any role, or
//! admins). Inside, the `enrollmentsConnection` roster rule applies: admins
//! and course teachers see every submission of the assignment, anyone else
//! (enrolled students, TAs) sees only their own. A student with no submission
//! gets empty edges — star-lms has no unsubmitted placeholder rows.

use async_graphql::{ComplexObject, Context, Object, SimpleObject, ID};
use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::PgPool;

use crate::{
    db_err, decode_cursor, encode_cursor,
    entities_batch_f::TurnitinData,
    entities_modules_discussions_submissions::{AssessmentRequest, SubmissionDraft},
    files::File,
    graphql_enums_inputs::{
        LatePolicyStatusType, SubmissionGradingStatus, SubmissionState, SubmissionType, URL,
    },
    outcomes_media::MediaObject,
    student_assignment::SubmissionInterfaceFields,
    GraphQLContext, PageInfo, User, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE,
};

// ---------------------------------------------------------------------------
// Database row (runtime sqlx::query_as + FromRow, like every other crate)
// ---------------------------------------------------------------------------

/// The `submissions` columns the port reads, in the order `SubmissionRow`
/// declares them. Every read of a submission row goes through this list, so
/// the row struct and the SQL cannot drift apart.
pub(crate) const SUBMISSION_COLUMNS: &str = "id, assignment_id, user_id, attempt, body, \
     score::float8 AS score, grade, submission_type, workflow_state, submitted_at, \
     graded_at, excused, late_policy_status, points_deducted::float8 AS points_deducted, \
     posted_at, grade_matches_current_submission, created_at, updated_at, \
     graded_anonymously, media_comment_id, url, anonymous_id, \
     student_entered_score::float8 AS student_entered_score, \
     CASE \
       WHEN excused IS TRUE THEN false \
       WHEN late_policy_status IS NOT NULL THEN (late_policy_status = 'late') \
       WHEN submitted_at IS NULL \
         OR (SELECT a.due_at FROM assignments a WHERE a.id = assignment_id) IS NULL \
         THEN false \
       ELSE submitted_at > (SELECT a.due_at FROM assignments a WHERE a.id = assignment_id) \
     END AS late";

/// Row of the `submissions` table (migrations 0001 + 0060 + 0231).
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct SubmissionRow {
    pub(crate) id: i64,
    pub(crate) assignment_id: i64,
    pub(crate) user_id: i64,
    pub(crate) attempt: i32,
    pub(crate) body: Option<String>,
    pub(crate) score: Option<f64>,
    /// Canvas' `submissions.grade` column (migration 0231) — the grade text,
    /// a string in Canvas too ("88", "A", "complete").
    pub(crate) grade: Option<String>,
    pub(crate) submission_type: Option<String>,
    pub(crate) workflow_state: String,
    pub(crate) submitted_at: DateTime<Utc>,
    pub(crate) graded_at: Option<DateTime<Utc>>,
    /// Canvas' `submissions.excused` column is nullable
    /// (`db/migrate/*_create_submissions.rb`); the port reads it raw.
    pub(crate) excused: Option<bool>,
    pub(crate) late_policy_status: Option<String>,
    pub(crate) points_deducted: Option<f64>,
    /// Canvas' `submissions.posted_at` (migration 0231) — when the grade was
    /// released to the student (`Submission#posted?`,
    /// `app/models/submission.rb:3271-3273`). The column is a naive
    /// `timestamp`, like Canvas' own column.
    pub(crate) posted_at: Option<NaiveDateTime>,
    /// Canvas' `submissions.grade_matches_current_submission` (migration
    /// 0231) — false when the shown grade belongs to an earlier attempt.
    pub(crate) grade_matches_current_submission: Option<bool>,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
    /// Canvas' `submissions.graded_anonymously` (migration 0231) — the
    /// grader graded the submission without the student's name.
    pub(crate) graded_anonymously: Option<bool>,
    /// Canvas' `submissions.media_comment_id` (migration 0231) — the media
    /// object the student recorded.
    pub(crate) media_comment_id: Option<String>,
    /// Canvas' `submissions.url` (migration 0231) — the submission's own
    /// url.
    pub(crate) url: Option<String>,
    /// Canvas' `Submission#late?` — whether the submission was late.
    ///
    /// Canvas computes it (`app/models/submission.rb:2816-2823`) and never
    /// answers null, so the port computes the same value from the same
    /// columns the REST submission shape uses.
    pub(crate) late: bool,
    /// Canvas' `submissions.anonymous_id` (migration 0080) — the anonymous
    /// id an anonymous peer review addresses the submission by.
    pub(crate) anonymous_id: Option<String>,
    /// Canvas' `submissions.student_entered_score` (migration 0248) — the
    /// score the student entered themselves.
    pub(crate) student_entered_score: Option<f64>,
}

// ---------------------------------------------------------------------------
// GraphQL types
// ---------------------------------------------------------------------------

/// Canvas GraphQL `Submission` (subset of `submission_type.rb` /
/// `submission_interface.rb`). Field names are camelCased: `id`,
/// `assignmentId`, `userId`, `attempt`, `body`, `score`, `grade`, `state`,
/// `submissionType`, `submittedAt`, `gradedAt`, `excused`, `latePolicyStatus`,
/// `deductedPoints`, `createdAt`, `updatedAt`, `user`.
///
/// The type is an `Object` impl rather than a `SimpleObject` derive because
/// `grade`, `score` and `user` are resolved against the caller's rights, not
/// against the row alone.
#[derive(Debug, Clone)]
pub struct Submission {
    pub id: ID,
    /// Canvas `Submission._id` — the legacy canvas id.
    pub _id: ID,
    pub assignment_id: ID,
    pub user_id: ID,
    pub attempt: i32,
    pub body: Option<String>,
    /// The raw score. `score` is only rendered when the caller may read the
    /// grade; see [`Submission::viewer_may_read_grade`].
    pub score: Option<f64>,
    /// The raw grade text. `grade` is only rendered when the caller may read
    /// the grade; see [`Submission::viewer_may_read_grade`].
    pub grade: Option<String>,
    /// Canvas renames the DB `workflow_state` to `state`
    /// (Canvas `SubmissionStateType`: submitted | pending_review | graded).
    pub state: String,
    pub submission_type: Option<String>,
    pub submitted_at: DateTime<Utc>,
    pub graded_at: Option<DateTime<Utc>>,
    pub excused: Option<bool>,
    pub late_policy_status: Option<String>,
    /// Canvas `deductedPoints` — the DB `points_deducted` late-policy column.
    pub deducted_points: Option<f64>,
    /// Canvas `submissions.posted_at` — when the grade was released. Canvas'
    /// Submission type has no `postedAt` field of its own, so this stays
    /// internal.
    pub posted_at: Option<NaiveDateTime>,
    /// Canvas `submissions.grade_matches_current_submission`. Internal, like
    /// `posted_at`.
    pub grade_matches_current_submission: Option<bool>,
    /// Canvas `submissions.graded_anonymously` — the grader graded the
    /// submission without the student's name.
    pub graded_anonymously: Option<bool>,
    /// Canvas `submissions.media_comment_id` — the media object the student
    /// recorded.
    pub media_comment_id: Option<String>,
    /// Canvas `submissions.url`.
    pub url: Option<String>,
    /// Canvas' `Submission#late?` — whether the submission was late.
    pub late: bool,
    /// Canvas `submissions.anonymous_id`.
    pub anonymous_id: Option<String>,
    /// Canvas `submissions.student_entered_score` (migration 0248) — the
    /// score the student entered themselves.
    pub student_entered_score: Option<f64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[Object]
impl Submission {
    async fn id(&self) -> ID {
        self.id.clone()
    }

    /// Canvas `Submission._id` — the legacy canvas id.
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        self._id.clone()
    }

    async fn assignment_id(&self) -> ID {
        self.assignment_id.clone()
    }

    async fn user_id(&self) -> ID {
        self.user_id.clone()
    }

    async fn attempt(&self) -> i32 {
        self.attempt
    }

    async fn body(&self) -> Option<&str> {
        self.body.as_deref()
    }

    /// Canvas `Submission.score` — `field :score, Float, null: true`
    /// (`app/graphql/interfaces/submission_interface.rb:256-259`).
    ///
    /// Canvas reads the score through `protect_submission_grades`
    /// (`app/graphql/interfaces/submission_interface.rb:116-121`), so a
    /// caller who may not read the grade gets null instead of the score.
    async fn score(&self, ctx: &Context<'_>) -> Result<Option<f64>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !self.viewer_may_read_grade(gctx).await? {
            return Ok(None);
        }
        Ok(self.score)
    }

    /// Canvas `Submission.grade` — `field :grade, String, null: true`
    /// (`app/graphql/interfaces/submission_interface.rb:261-264`).
    ///
    /// The value is Canvas' own `submissions.grade` column: the grade text a
    /// string in Canvas too ("88", "A", "complete"), written by the grade
    /// handler as the score in its text form
    /// (`app/models/abstract_assignment.rb:1793-1834`, `score_to_grade`).
    /// Canvas reads it through `protect_submission_grades`, so a caller who
    /// may not read the grade gets null.
    async fn grade(&self, ctx: &Context<'_>) -> Result<Option<String>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !self.viewer_may_read_grade(gctx).await? {
            return Ok(None);
        }
        Ok(self.grade.clone())
    }

    async fn state(&self) -> SubmissionState {
        crate::student_assignment::submission_state_from_workflow_state(&self.state)
    }

    async fn submission_type(&self) -> Option<SubmissionType> {
        crate::student_assignment::submission_type_from_str(self.submission_type.as_deref())
    }

    async fn submitted_at(&self) -> DateTime<Utc> {
        self.submitted_at
    }

    async fn graded_at(&self) -> Option<DateTime<Utc>> {
        self.graded_at
    }

    async fn excused(&self) -> Option<bool> {
        self.excused
    }

    async fn late_policy_status(&self) -> Option<LatePolicyStatusType> {
        crate::student_assignment::late_policy_status_from_str(self.late_policy_status.as_deref())
    }

    async fn deducted_points(&self) -> Option<f64> {
        self.deducted_points
    }

    // -- the Canvas `SubmissionInterface` fields ---------------------------
    //
    // Canvas declares these on the interface
    // (`app/graphql/interfaces/submission_interface.rb`); the port answers
    // the same names on the object itself, so the interface and the object
    // always say the same thing. The values live behind
    // `SubmissionInterfaceFields`.

    /// Canvas `Submission.enteredGrade`.
    async fn entered_grade(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error> {
        self.si_entered_grade(ctx).await
    }

    /// Canvas `Submission.gradedAnonymously`.
    async fn graded_anonymously(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<bool>, async_graphql::Error> {
        self.si_graded_anonymously(ctx).await
    }

    /// Canvas `Submission.hideGradeFromStudent`.
    async fn hide_grade_from_student(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<bool>, async_graphql::Error> {
        self.si_hide_grade_from_student(ctx).await
    }

    /// Canvas `Submission.extraAttempts`.
    async fn extra_attempts(&self, ctx: &Context<'_>) -> Result<Option<i32>, async_graphql::Error> {
        self.si_extra_attempts(ctx).await
    }

    /// Canvas `Submission.gradeHidden`.
    async fn grade_hidden(&self, ctx: &Context<'_>) -> Result<bool, async_graphql::Error> {
        self.si_grade_hidden(ctx).await
    }

    /// Canvas `Submission.gradingStatus`.
    async fn grading_status(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<SubmissionGradingStatus>, async_graphql::Error> {
        self.si_grading_status(ctx).await
    }

    /// Canvas `Submission.customGradeStatus`.
    async fn custom_grade_status(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error> {
        self.si_custom_grade_status(ctx).await
    }

    /// Canvas `Submission.late` — whether the submission was late
    /// (`app/graphql/interfaces/submission_interface.rb:384`,
    /// `method: :late?`). Canvas computes it and never answers null, so
    /// the field is not nullable either.
    async fn late(&self) -> bool {
        self.late
    }

    /// Canvas `Submission.gradingPeriodId`
    /// (`app/graphql/types/submission_type.rb:66-70`).
    ///
    /// The port's `submissions` table has no `grading_period_id` column
    /// (migration 0231 brought in the other Canvas submission columns), so
    /// it answers null.
    async fn grading_period_id(&self) -> Option<ID> {
        None
    }

    /// Canvas `Submission.hasUnreadRubricAssessment`
    /// (`app/graphql/interfaces/submission_interface.rb:154-157`).
    ///
    /// Canvas answers true when the submission has a rubric assessment the
    /// caller has not read; the port stores no rubric assessments, so it
    /// answers false.
    async fn has_unread_rubric_assessment(&self) -> bool {
        false
    }

    /// Canvas `Submission.readState`
    /// (`app/graphql/types/submission_type.rb:61-64`).
    ///
    /// Canvas reads `submission.read_state(current_user)`
    /// (`app/models/submission.rb:3118-3134`): the per-(submission, user)
    /// participation row wins (`ContentParticipation.submission_read_state`,
    /// `app/models/content_participation.rb:145-159`); otherwise an
    /// unpublished submission is "read", a submission with a grade or a
    /// score is "unread", a submission with somebody else's comment is
    /// "unread", and the rest is "read".
    async fn read_state(&self, ctx: &Context<'_>) -> Result<Option<String>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            self.si_read_state(&gctx.pool, gctx.auth_user.id).await?,
        ))
    }

    /// Canvas `Submission.studentEnteredScore`
    /// (`app/graphql/types/submission_type.rb:68`).
    async fn student_entered_score(&self) -> Option<f64> {
        self.student_entered_score
    }

    /// Canvas `Submission.commentsConnection` — the comments on the
    /// submission.
    async fn comments_connection(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<crate::assignment::SubmissionCommentConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            crate::assignment::fetch_submission_comments(&gctx.pool, self.id_num()?).await?,
        ))
    }

    /// Canvas `Submission.rubricAssessmentsConnection` — the rubric
    /// assessments on the submission.
    async fn rubric_assessments_connection(
        &self,
    ) -> Option<crate::assignment::RubricAssessmentConnection> {
        // Canvas answers an empty connection here, not a null one: the
        // connection exists and holds nothing
        // (`app/graphql/types/submission_type.rb`).
        Some(crate::assignment::empty_rubric_assessments())
    }

    /// Canvas `Submission.ltiAssetReportsConnection`
    /// (`app/graphql/types/submission_type.rb:127-144`).
    ///
    /// Canvas answers null unless the account has the `lti_asset_processor`
    /// feature (`:135`); the port stores no LTI asset reports, so it
    /// answers null.
    async fn lti_asset_reports_connection(
        &self,
        first: Option<i32>,
        latest: Option<bool>,
    ) -> Option<crate::assignment::LtiAssetReportConnection> {
        let _ = (first, latest);
        None
    }

    /// Canvas `Submission.mediaObject`.
    async fn media_object(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<MediaObject>, async_graphql::Error> {
        self.si_media_object(ctx).await
    }

    /// Canvas `Submission.originalityData`.
    async fn originality_data(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<async_graphql::Json<serde_json::Value>>, async_graphql::Error> {
        self.si_originality_data(ctx).await
    }

    /// Canvas `Submission.proxySubmitter`.
    async fn proxy_submitter(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error> {
        self.si_proxy_submitter(ctx).await
    }

    /// Canvas `Submission.resourceLinkLookupUuid`.
    async fn resource_link_lookup_uuid(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error> {
        self.si_resource_link_lookup_uuid(ctx).await
    }

    /// Canvas `Submission.sticker`.
    async fn sticker(&self, ctx: &Context<'_>) -> Result<Option<String>, async_graphql::Error> {
        self.si_sticker(ctx).await
    }

    /// Canvas `Submission.submissionDraft`.
    async fn submission_draft(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<SubmissionDraft>, async_graphql::Error> {
        self.si_submission_draft(ctx).await
    }

    /// Canvas `Submission.submissionStatus`.
    async fn submission_status(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error> {
        self.si_submission_status(ctx).await
    }

    /// Canvas `Submission.turnitinData`.
    async fn turnitin_data(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<Option<TurnitinData>>>, async_graphql::Error> {
        self.si_turnitin_data(ctx).await
    }

    /// Canvas `Submission.feedbackForCurrentAttempt`.
    async fn feedback_for_current_attempt(
        &self,
        ctx: &Context<'_>,
    ) -> Result<bool, async_graphql::Error> {
        self.si_feedback_for_current_attempt(ctx).await
    }

    /// Canvas `Submission.unreadCommentCount`.
    async fn unread_comment_count(&self, ctx: &Context<'_>) -> Result<i32, async_graphql::Error> {
        self.si_unread_comment_count(ctx).await
    }

    /// Canvas `Submission.url`.
    async fn url(&self, ctx: &Context<'_>) -> Result<Option<URL>, async_graphql::Error> {
        self.si_url(ctx).await
    }

    /// Canvas `Submission.assignedAssessments`.
    async fn assigned_assessments(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<Option<AssessmentRequest>>>, async_graphql::Error> {
        self.si_assigned_assessments(ctx).await
    }

    /// Canvas `Submission.attachment`.
    async fn attachment(&self, ctx: &Context<'_>) -> Result<Option<File>, async_graphql::Error> {
        self.si_attachment(ctx).await
    }

    /// Canvas `Submission.attachments`.
    async fn attachments(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<Option<File>>>, async_graphql::Error> {
        self.si_attachments(ctx).await
    }

    /// Canvas `Submission.autoGradeResultPresent`
    /// (`app/graphql/interfaces/submission_interface.rb:329`).
    ///
    /// Canvas answers whether an auto-grading result exists for the
    /// submission. The port has no auto-grading, so no auto grade result
    /// exists and the port answers false.
    async fn auto_grade_result_present(&self) -> bool {
        false
    }

    async fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    async fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }

    /// Canvas `Submission.user` — `field :user, Types::UserType, null: true`
    /// (`app/graphql/interfaces/submission_interface.rb:159-162`).
    ///
    /// Canvas resolves the submitter through `load_association(:user)` and
    /// hides them when the assignment anonymises its students and the caller
    /// is not the submitter (`Submission#can_read_submission_user_name?`,
    /// `app/models/submission.rb:761-769`). The port reads the same
    /// `assignments.anonymize_students` column; Canvas' two other anonymity
    /// switches (`new_quizzes_anonymous_participants` and
    /// `anonymous_peer_reviews`) have no column in star-lms.
    async fn user(&self, ctx: &Context<'_>) -> Result<Option<User>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let assignment_id = self.assignment_id_num()?;
        let owner_id = self.user_id_num()?;
        let facts =
            fetch_assignment_guard_facts(&gctx.pool, assignment_id, gctx.auth_user.id).await?;
        let Some(facts) = facts else {
            return Ok(None);
        };
        if owner_id != gctx.auth_user.id && facts.anonymize_students {
            return Ok(None);
        }
        crate::fetch_user(&gctx.pool, owner_id).await
    }
}

impl Submission {
    /// The numeric submission id, or a GraphQL error when the id is not one.
    pub(crate) fn id_num(&self) -> Result<i64, async_graphql::Error> {
        self.id
            .0
            .parse()
            .map_err(|_| async_graphql::Error::new("invalid submission id"))
    }

    /// The numeric assignment id, or a GraphQL error when the id is not one.
    pub(crate) fn assignment_id_num(&self) -> Result<i64, async_graphql::Error> {
        self.assignment_id
            .0
            .parse()
            .map_err(|_| async_graphql::Error::new("invalid assignment id"))
    }

    /// The numeric submitter id, or a GraphQL error when the id is not one.
    pub(crate) fn user_id_num(&self) -> Result<i64, async_graphql::Error> {
        self.user_id
            .0
            .parse()
            .map_err(|_| async_graphql::Error::new("invalid user id"))
    }

    /// Canvas `Submission#user_can_read_grade?`
    /// (`app/models/submission.rb:744-752`).
    ///
    /// ```ruby
    /// return true if assignment.user_can_read_grades?(user, session)
    /// return false if hide_grade_from_student?(for_plagiarism:)
    /// return true if user && user.id == user_id
    /// grants_right?(user, session, :read_grade)
    /// ```
    ///
    /// The last line is the submission's own `:read_grade` policy
    /// (`app/models/submission.rb:602-623`): its arms are the submitter who
    /// may not have the grade hidden, a caller who may manage grades, and
    /// `assignment.user_can_read_grades?`. The first two arms are covered
    /// above, so the port answers false there.
    pub(crate) async fn viewer_may_read_grade(
        &self,
        gctx: &GraphQLContext,
    ) -> Result<bool, async_graphql::Error> {
        let assignment_id = self.assignment_id_num()?;
        let facts =
            fetch_assignment_guard_facts(&gctx.pool, assignment_id, gctx.auth_user.id).await?;
        let Some(facts) = facts else {
            return Ok(false);
        };

        // Canvas `assignment.user_can_read_grades?(user, session)`
        // (`app/models/abstract_assignment.rb:2230-2235`): `view_all_grades`,
        // or `manage_grades` on a published assignment. The port reads both
        // course rights from the course role — `view_all_grades` and
        // `manage_grades` are the teacher role and the administrator
        // (`migration/crates/star-courses/src/lib.rs:2881-2882`) — so the
        // administrator and the course teacher answer true and every other
        // enrolled role answers false.
        if gctx.is_admin() || facts.viewer_teaches_course {
            return Ok(true);
        }

        // Canvas `hide_grade_from_student?`
        // (`app/models/submission.rb:3246-3254`).
        if self.canvas_hide_grade_from_student(facts.post_manually) {
            return Ok(false);
        }

        // Canvas: `return true if user && user.id == user_id`.
        Ok(self.user_id_num()? == gctx.auth_user.id)
    }

    /// Canvas `Submission#hide_grade_from_student?`
    /// (`app/models/submission.rb:3246-3254`).
    ///
    /// ```ruby
    /// if assignment.post_manually?
    ///   posted_at.blank?
    /// else
    ///   graded_or_resubmitted_without_posting?
    /// end
    /// ```
    ///
    /// `posted_at` is the submission's own column
    /// (`app/models/submission.rb:3271-3273`), and
    /// `graded_or_resubmitted_without_posting?` is `(graded? || resubmitted?)
    /// && !posted?`.
    pub(crate) fn canvas_hide_grade_from_student(&self, post_manually: bool) -> bool {
        let posted = self.posted_at.is_some();
        if post_manually {
            // `posted_at.blank?`
            return !posted;
        }
        // `(graded? || resubmitted?) && !posted?`
        let graded =
            self.excused.unwrap_or(false) || (self.score.is_some() && self.state == "graded");
        let resubmitted =
            self.needs_grading() && self.grade_matches_current_submission == Some(false);
        (graded || resubmitted) && !posted
    }

    /// Canvas `Submission#read_state(current_user)`
    /// (`app/models/submission.rb:3118-3134`).
    ///
    /// The port's `submission_reads` table (migration 0060) carries the
    /// per-(submission, user) participation row with Canvas' own polarity:
    /// `read_state` is `read` or `unread`, the same values Canvas stores in
    /// `content_participations.workflow_state`.
    async fn si_read_state(
        &self,
        pool: &sqlx::PgPool,
        viewer_id: i64,
    ) -> Result<String, async_graphql::Error> {
        let row: Option<(Option<String>, String)> = sqlx::query_as(
            r#"
            SELECT sr.read_state, a.workflow_state
            FROM submissions s
            JOIN assignments a ON a.id = s.assignment_id
            LEFT JOIN submission_reads sr
                   ON sr.submission_id = s.id AND sr.user_id = $2
            WHERE s.id = $1
            "#,
        )
        .bind(self.id_num()?)
        .bind(viewer_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;

        let Some((participation, assignment_state)) = row else {
            return Ok("read".to_string());
        };

        // Canvas: the participation row wins.
        // (`app/models/content_participation.rb:155-158`).
        if let Some(state) = participation {
            return Ok(if state == "unread" {
                "unread".to_string()
            } else {
                "read".to_string()
            });
        }

        // Canvas: `return "read" if assignment.deleted? || !posted? || !user_id`
        // (`app/models/submission.rb:3124`).
        if assignment_state == "deleted" || self.posted_at.is_none() {
            return Ok("read".to_string());
        }

        // Canvas: `return "unread" if grade || score`
        // (`app/models/submission.rb:3125`).
        if self.grade.is_some() || self.score.is_some() {
            return Ok("unread".to_string());
        }

        // Canvas: a comment by somebody else makes it unread
        // (`app/models/submission.rb:3127-3131`).
        let commented: Option<(i32,)> = sqlx::query_as(
            r#"
            SELECT 1 FROM submission_comments
            WHERE submission_id = $1 AND author_id <> $2
              AND workflow_state = 'active'
            LIMIT 1
            "#,
        )
        .bind(self.id_num()?)
        .bind(viewer_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;
        if commented.is_some() {
            return Ok("unread".to_string());
        }

        Ok("read".to_string())
    }

    /// Canvas `Submission#needs_grading?` (`app/models/submission.rb:412-420`).
    pub(crate) fn needs_grading(&self) -> bool {
        self.submission_type.is_some()
            && (self.state == "pending_review"
                || ((self.state == "submitted" || self.state == "graded")
                    && (self.score.is_none()
                        || self.grade_matches_current_submission != Some(true))))
    }
}

/// The assignment facts the grade and user guards read.
pub(crate) struct AssignmentGuardFacts {
    /// Canvas `Assignment.post_manually?` — the assignment releases its
    /// grades by hand, so an unposted grade stays hidden.
    pub(crate) post_manually: bool,
    /// Canvas `Assignment.anonymize_students?` — the assignment hides the
    /// names of its students.
    pub(crate) anonymize_students: bool,
    /// Whether the caller instructs the assignment's course: the port's
    /// stand-in for Canvas' `view_all_grades` / `manage_grades`.
    ///
    /// Canvas' TA and designer roles carry `manage_grades` as well, so a TA
    /// reads the grades the teacher reads — including a grade that has not
    /// been posted to the student yet.
    pub(crate) viewer_teaches_course: bool,
}

/// Read the assignment facts the grade and user guards need.
///
/// `post_manually` and `anonymize_students` are Canvas columns that
/// migration 0231 brought in as nullable, so they are coalesced to false —
/// the same value a Canvas row carries.
pub(crate) async fn fetch_assignment_guard_facts(
    pool: &PgPool,
    assignment_id: i64,
    viewer_id: i64,
) -> Result<Option<AssignmentGuardFacts>, async_graphql::Error> {
    let row: Option<(bool, bool, bool)> = sqlx::query_as(
        r#"
        SELECT COALESCE(a.post_manually, false),
               COALESCE(a.anonymize_students, false),
               EXISTS (
                   SELECT 1 FROM enrollments e
                   WHERE e.user_id = $2 AND e.course_id = a.course_id
                     AND e.role IN ('teacher', 'ta', 'designer')
                     AND e.workflow_state <> 'deleted'
               )
        FROM assignments a
        WHERE a.id = $1
        "#,
    )
    .bind(assignment_id)
    .bind(viewer_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(
        |(post_manually, anonymize_students, viewer_teaches_course)| AssignmentGuardFacts {
            post_manually,
            anonymize_students,
            viewer_teaches_course,
        },
    ))
}

impl From<SubmissionRow> for Submission {
    fn from(row: SubmissionRow) -> Self {
        Submission {
            id: ID(row.id.to_string()),
            _id: ID(row.id.to_string()),
            assignment_id: ID(row.assignment_id.to_string()),
            user_id: ID(row.user_id.to_string()),
            attempt: row.attempt,
            body: row.body,
            score: row.score,
            grade: row.grade,
            state: row.workflow_state,
            submission_type: row.submission_type,
            submitted_at: row.submitted_at,
            graded_at: row.graded_at,
            excused: row.excused,
            late_policy_status: row.late_policy_status,
            deducted_points: row.points_deducted,
            posted_at: row.posted_at,
            grade_matches_current_submission: row.grade_matches_current_submission,
            created_at: row.created_at,
            updated_at: row.updated_at,
            graded_anonymously: row.graded_anonymously,
            media_comment_id: row.media_comment_id,
            url: row.url,
            late: row.late,
            anonymous_id: row.anonymous_id,
            student_entered_score: row.student_entered_score,
        }
    }
}

/// Relay connection edge: `edges { cursor node }`.
#[derive(Debug, Clone, SimpleObject)]
pub struct SubmissionEdge {
    pub cursor: String,
    pub node: Submission,
}

/// Relay connection for submissions.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct SubmissionConnection {
    pub edges: Vec<SubmissionEdge>,
    pub page_info: PageInfo,
}

impl SubmissionConnection {
    /// The empty connection — what Canvas answers when the filter selects
    /// nothing the caller may read.
    pub(crate) fn empty() -> SubmissionConnection {
        SubmissionConnection {
            edges: Vec::new(),
            page_info: PageInfo::new(false, false, None, None),
        }
    }
}

#[ComplexObject]
impl SubmissionConnection {
    /// Canvas `SubmissionConnection.nodes` — `nodes: [Submission]`.
    ///
    /// Canvas declares `nodes` on every relay connection
    /// (`schema.graphql`: `edges: [SubmissionEdge]`, `nodes: [Submission]`,
    /// `pageInfo: PageInfo!`) and its `nodes` is the same list as
    /// `edges`, so the port derives it from the edges.
    async fn nodes(&self) -> Option<Vec<Option<Submission>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

// ---------------------------------------------------------------------------
// Connection fetch (same pagination shape as fetch_assignment_page)
// ---------------------------------------------------------------------------

/// Resolve one page of an assignment's submissions for a viewer, applying the
/// `enrollmentsConnection` roster rule: admins and course teachers see every
/// submission, anyone else sees only their own.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn fetch_visible_submission_page(
    pool: &PgPool,
    viewer_id: i64,
    viewer_is_admin: bool,
    assignment_id: i64,
    course_id: i64,
    filter_user_id: Option<i64>,
    first: Option<i32>,
    after: Option<&str>,
) -> Result<SubmissionConnection, async_graphql::Error> {
    // Canvas scopes a student to their own submissions
    // (`app/graphql/types/assignment_type.rb:782-800`), so a filter for
    // somebody else answers nothing for a caller who may not read them. A
    // caller who may read the grades — the teacher AND the TA, which is
    // Canvas' `view_all_grades` (`permissions_registry.rb:1959-1963`) and
    // `manage_grades` (:1094-1098) — reads the students' submissions.
    let scoped_to_self =
        !viewer_is_admin && !crate::user_instructs_course(pool, viewer_id, course_id).await?;
    let user_id = if scoped_to_self {
        match filter_user_id {
            Some(requested) if requested != viewer_id => {
                return Ok(SubmissionConnection::empty());
            }
            _ => Some(viewer_id),
        }
    } else {
        filter_user_id
    };

    fetch_submission_page(pool, assignment_id, user_id, first, after).await
}

/// Fetch one page of an assignment's submissions: `LIMIT first+1` ordered by
/// id ascending, optionally scoped to one user, optionally resuming after a
/// cursor. The extra row drives `hasNextPage`. No `workflow_state` filter:
/// Canvas's default states exist to exclude unsubmitted placeholders, which
/// star-lms does not store (REST parity with the star-assignments handlers).
pub(crate) async fn fetch_submission_page(
    pool: &PgPool,
    assignment_id: i64,
    user_id: Option<i64>,
    first: Option<i32>,
    after: Option<&str>,
) -> Result<SubmissionConnection, async_graphql::Error> {
    let page_size = first.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;
    let after_id = match after {
        None => None,
        Some(cursor) => {
            Some(decode_cursor(cursor).ok_or_else(|| async_graphql::Error::new("invalid cursor"))?)
        }
    };

    let sql = format!(
        "SELECT {SUBMISSION_COLUMNS} FROM submissions \
         WHERE assignment_id = $1 \
           AND ($2::bigint IS NULL OR user_id = $2) \
           AND ($3::bigint IS NULL OR id > $3) \
         ORDER BY id \
         LIMIT $4"
    );
    let mut rows: Vec<SubmissionRow> = sqlx::query_as(&sql)
        .bind(assignment_id)
        .bind(user_id)
        .bind(after_id)
        .bind((page_size + 1) as i64)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;

    let has_next_page = rows.len() > page_size;
    rows.truncate(page_size);

    let edges: Vec<SubmissionEdge> = rows
        .into_iter()
        .map(|row| {
            let cursor = encode_cursor(row.id);
            SubmissionEdge {
                cursor,
                node: row.into(),
            }
        })
        .collect();
    let start_cursor = edges.first().map(|edge| edge.cursor.clone());
    let end_cursor = edges.last().map(|edge| edge.cursor.clone());

    Ok(SubmissionConnection {
        edges,
        page_info: PageInfo::new(has_next_page, after.is_some(), start_cursor, end_cursor),
    })
}

// ---------------------------------------------------------------------------
// Permission helpers
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Single-record fetch (Canvas `Query.node` / `Query.legacyNode`)
// ---------------------------------------------------------------------------

/// Canvas `Query.node(type: Submission)` — a submission by legacy id.
pub(crate) async fn fetch_submission(
    pool: &PgPool,
    id: i64,
) -> Result<Option<Submission>, async_graphql::Error> {
    let sql = format!("SELECT {SUBMISSION_COLUMNS} FROM submissions WHERE id = $1");
    let row: Option<SubmissionRow> = sqlx::query_as(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;

    Ok(row.map(Into::into))
}

/// Canvas `Query.submission(assignmentId:, userId:)` — the user's latest
/// submission for an assignment.
pub(crate) async fn fetch_submission_by_assignment_and_user(
    pool: &PgPool,
    assignment_id: i64,
    user_id: i64,
) -> Result<Option<Submission>, async_graphql::Error> {
    let sql = format!(
        "SELECT {SUBMISSION_COLUMNS} FROM submissions \
         WHERE assignment_id = $1 AND user_id = $2 \
         ORDER BY attempt DESC, id DESC \
         LIMIT 1"
    );
    let row: Option<SubmissionRow> = sqlx::query_as(&sql)
        .bind(assignment_id)
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;

    Ok(row.map(Into::into))
}
