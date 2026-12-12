//! Canvas' student-facing `GetStudentAssignment` operation, on the Rust port.
//!
//! The frontend operation is `ui/shared/assignments/graphql/student/Queries.js:96`
//! (`GetStudentAssignment`): it asks for one assignment and the caller's own
//! submission for it, with the `Assignment`, `Submission` and `Rubric`
//! fragments the student screen renders.
//!
//! Canvas declares the submission half of that screen on the
//! `SubmissionInterface` interface
//! (`app/graphql/interfaces/submission_interface.rb`), so the port carries the
//! same interface: the frontend document spreads
//! `fragment SubmissionInterface on SubmissionInterface` into its `Submission`
//! fragment, and GraphQL only accepts that spread when `Submission` is a
//! possible type of the interface.
//!
//! ## Where the values come from
//!
//! Every field below is answered from the port's own tables. The fields the
//! port cannot source are named in the module's own field docs and reported
//! with the port's deviations; none of them is invented.
//!
//! - `enteredGrade` — Canvas recomputes the grade from the entered score
//!   (`Submission#entered_grade`, `app/models/submission.rb:1908-1913`). The
//!   port stores Canvas' `submissions.grade` column and has no
//!   `score_to_grade`, so the port answers the stored grade when no late
//!   deduction applies and null when one does.
//! - `extraAttempts`, `proxySubmitter`, `sticker`, `customGradeStatus`,
//!   `originalityData`, `turnitinData` — Canvas columns
//!   (`submissions.extra_attempts`, `submissions.proxy_submitter_id`,
//!   `submissions.sticker`, `submissions.custom_grade_status`,
//!   `submissions.originality_data`) that star-lms' `submissions` table does
//!   not carry. The port answers null.
//! - `autoGradeResultPresent` — the port has no auto-grading, so no auto
//!   grade result exists and the port answers false.

use async_graphql::{Context, Interface, Result, ID};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::{
    entities_batch_f::TurnitinData,
    entities_modules_discussions_submissions::{AssessmentRequest, SubmissionDraft},
    files::File,
    graphql_enums_inputs::{
        DraftableSubmissionType, LatePolicyStatusType, SubmissionGradingStatus, SubmissionState,
        SubmissionType, URL,
    },
    outcomes_media::MediaObject,
    submission::Submission,
    GraphQLContext,
};

// ---------------------------------------------------------------------------
// SubmissionInterface
// ---------------------------------------------------------------------------

/// Canvas `SubmissionInterface` — the interface the frontend's `Submission`
/// fragment spreads (`app/graphql/interfaces/submission_interface.rb`).
///
/// Canvas' `Submission` is the only type that implements it, so the port's
/// enum carries the one variant. The interface's fields are resolved on the
/// concrete `Submission` through [`SubmissionInterfaceFields`]; the derive
/// calls them by name, which is why they are named `si_*` — the port's
/// `Submission` already owns the GraphQL names `attempt`, `score`, `state`
/// and the rest.
///
/// The `#[graphql(...)]` list below repeats `ty = "Option<String>"` for the
/// fields that share a type, and clippy reads a repeated meta item as a
/// duplicated attribute. The repetition is what async-graphql's interface
/// syntax needs — an interface cannot know the concrete type, so every
/// field names its own — so the lint is allowed here and nowhere else.
#[allow(clippy::duplicated_attributes)]
#[derive(Interface)]
#[graphql(
    name = "SubmissionInterface",
    field(name = "attempt", ty = "i32", method = "si_attempt"),
    field(name = "body", ty = "Option<String>", method = "si_body"),
    field(
        name = "deductedPoints",
        ty = "Option<f64>",
        method = "si_deducted_points"
    ),
    field(
        name = "enteredGrade",
        ty = "Option<String>",
        method = "si_entered_grade"
    ),
    field(
        name = "gradedAnonymously",
        ty = "Option<bool>",
        method = "si_graded_anonymously"
    ),
    field(
        name = "hideGradeFromStudent",
        ty = "Option<bool>",
        method = "si_hide_grade_from_student"
    ),
    field(
        name = "extraAttempts",
        ty = "Option<i32>",
        method = "si_extra_attempts"
    ),
    field(name = "grade", ty = "Option<String>", method = "si_grade"),
    field(name = "gradeHidden", ty = "bool", method = "si_grade_hidden"),
    field(
        name = "gradingStatus",
        ty = "Option<crate::graphql_enums_inputs::SubmissionGradingStatus>",
        method = "si_grading_status"
    ),
    field(
        name = "customGradeStatus",
        ty = "Option<String>",
        method = "si_custom_grade_status"
    ),
    field(
        name = "latePolicyStatus",
        ty = "Option<crate::graphql_enums_inputs::LatePolicyStatusType>",
        method = "si_late_policy_status"
    ),
    field(
        name = "mediaObject",
        ty = "Option<crate::outcomes_media::MediaObject>",
        method = "si_media_object"
    ),
    field(
        name = "originalityData",
        ty = "Option<async_graphql::Json<serde_json::Value>>",
        method = "si_originality_data"
    ),
    field(
        name = "proxySubmitter",
        ty = "Option<String>",
        method = "si_proxy_submitter"
    ),
    field(
        name = "resourceLinkLookupUuid",
        ty = "Option<String>",
        method = "si_resource_link_lookup_uuid"
    ),
    field(name = "score", ty = "Option<f64>", method = "si_score"),
    field(
        name = "state",
        ty = "crate::graphql_enums_inputs::SubmissionState",
        method = "si_state"
    ),
    field(name = "sticker", ty = "Option<String>", method = "si_sticker"),
    field(
        name = "submissionDraft",
        ty = "Option<crate::entities_modules_discussions_submissions::SubmissionDraft>",
        method = "si_submission_draft"
    ),
    field(
        name = "submissionStatus",
        ty = "Option<String>",
        method = "si_submission_status"
    ),
    field(
        name = "submissionType",
        ty = "Option<crate::graphql_enums_inputs::SubmissionType>",
        method = "si_submission_type"
    ),
    field(
        name = "submittedAt",
        ty = "Option<chrono::DateTime<chrono::Utc>>",
        method = "si_submitted_at"
    ),
    field(
        name = "turnitinData",
        ty = "Option<Vec<Option<crate::entities_batch_f::TurnitinData>>>",
        method = "si_turnitin_data"
    ),
    field(
        name = "feedbackForCurrentAttempt",
        ty = "bool",
        method = "si_feedback_for_current_attempt"
    ),
    field(
        name = "unreadCommentCount",
        ty = "i32",
        method = "si_unread_comment_count"
    ),
    field(
        name = "url",
        ty = "Option<crate::graphql_enums_inputs::URL>",
        method = "si_url"
    ),
    field(
        name = "assignedAssessments",
        ty = "Option<Vec<Option<crate::entities_modules_discussions_submissions::AssessmentRequest>>>",
        method = "si_assigned_assessments"
    ),
    field(
        name = "attachment",
        ty = "Option<crate::files::File>",
        method = "si_attachment"
    ),
    field(
        name = "attachments",
        ty = "Option<Vec<Option<crate::files::File>>>",
        method = "si_attachments"
    )
)]
pub enum SubmissionInterface {
    /// Canvas' only implementer of `SubmissionInterface`.
    Submission(Submission),
}

// ---------------------------------------------------------------------------
// The interface's fields, resolved on the concrete submission
// ---------------------------------------------------------------------------

/// The Canvas `SubmissionInterface` fields, resolved on the port's
/// `Submission`.
///
/// The `Interface` derive calls each method on the concrete type, so the
/// methods carry the `si_` prefix: the port's `Submission` already owns the
/// GraphQL names `attempt`, `body`, `score`, `grade`, `state`,
/// `submissionType` and `latePolicyStatus` for its own object fields.
pub(crate) trait SubmissionInterfaceFields {
    async fn si_attempt(&self, ctx: &Context<'_>) -> Result<i32, async_graphql::Error>;
    async fn si_body(&self, ctx: &Context<'_>) -> Result<Option<String>, async_graphql::Error>;
    async fn si_deducted_points(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<f64>, async_graphql::Error>;
    async fn si_entered_grade(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error>;
    async fn si_graded_anonymously(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<bool>, async_graphql::Error>;
    async fn si_hide_grade_from_student(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<bool>, async_graphql::Error>;
    async fn si_extra_attempts(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<i32>, async_graphql::Error>;
    async fn si_grade(&self, ctx: &Context<'_>) -> Result<Option<String>, async_graphql::Error>;
    async fn si_grade_hidden(&self, ctx: &Context<'_>) -> Result<bool, async_graphql::Error>;
    async fn si_grading_status(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<SubmissionGradingStatus>, async_graphql::Error>;
    async fn si_custom_grade_status(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error>;
    async fn si_late_policy_status(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<LatePolicyStatusType>, async_graphql::Error>;
    async fn si_media_object(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<MediaObject>, async_graphql::Error>;
    async fn si_originality_data(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<async_graphql::Json<serde_json::Value>>, async_graphql::Error>;
    async fn si_proxy_submitter(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error>;
    async fn si_resource_link_lookup_uuid(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error>;
    async fn si_score(&self, ctx: &Context<'_>) -> Result<Option<f64>, async_graphql::Error>;
    async fn si_state(&self, ctx: &Context<'_>) -> Result<SubmissionState, async_graphql::Error>;
    async fn si_sticker(&self, ctx: &Context<'_>) -> Result<Option<String>, async_graphql::Error>;
    async fn si_submission_draft(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<SubmissionDraft>, async_graphql::Error>;
    async fn si_submission_status(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error>;
    async fn si_submission_type(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<SubmissionType>, async_graphql::Error>;
    async fn si_submitted_at(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<DateTime<Utc>>, async_graphql::Error>;
    async fn si_turnitin_data(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<Option<TurnitinData>>>, async_graphql::Error>;
    async fn si_feedback_for_current_attempt(
        &self,
        ctx: &Context<'_>,
    ) -> Result<bool, async_graphql::Error>;
    async fn si_unread_comment_count(&self, ctx: &Context<'_>)
        -> Result<i32, async_graphql::Error>;
    async fn si_url(&self, ctx: &Context<'_>) -> Result<Option<URL>, async_graphql::Error>;
    async fn si_assigned_assessments(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<Option<AssessmentRequest>>>, async_graphql::Error>;
    async fn si_attachment(&self, ctx: &Context<'_>) -> Result<Option<File>, async_graphql::Error>;
    async fn si_attachments(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<Option<File>>>, async_graphql::Error>;
}

impl SubmissionInterfaceFields for Submission {
    async fn si_attempt(&self, _ctx: &Context<'_>) -> Result<i32, async_graphql::Error> {
        Ok(self.attempt)
    }

    async fn si_body(&self, _ctx: &Context<'_>) -> Result<Option<String>, async_graphql::Error> {
        Ok(self.body.clone())
    }

    async fn si_deducted_points(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<f64>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !self.viewer_may_read_grade(gctx).await? {
            return Ok(None);
        }
        Ok(self.deducted_points)
    }

    async fn si_entered_grade(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !self.viewer_may_read_grade(gctx).await? {
            return Ok(None);
        }
        // Canvas `Submission#entered_grade` (`app/models/submission.rb:1908-1913`):
        // the grade of the entered score. With no late deduction the entered
        // score is the score, so the stored grade is the entered grade; with a
        // deduction Canvas recomputes it through `score_to_grade`, which the
        // port does not have.
        let deducted = self.deducted_points.unwrap_or(0.0);
        if deducted == 0.0 {
            return Ok(self.grade.clone());
        }
        Ok(None)
    }

    async fn si_graded_anonymously(
        &self,
        _ctx: &Context<'_>,
    ) -> Result<Option<bool>, async_graphql::Error> {
        Ok(self.graded_anonymously)
    }

    async fn si_hide_grade_from_student(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<bool>, async_graphql::Error> {
        // Canvas `Submission.hideGradeFromStudent`
        // (`app/graphql/interfaces/submission_interface.rb:132-136`) is the
        // SUBMISSION's own property — `method: :hide_grade_from_student?` —
        // and it is the same for every reader: it says the grade is not
        // released to the student yet. It is NOT the reader's own right to
        // read the grade; that is `gradeHidden` (:312-315), which Canvas
        // answers with `!submission.user_can_read_grade?(current_user,
        // session)` and the port answers with `!viewer_may_read_grade`.
        let gctx = ctx.data::<GraphQLContext>()?;
        let facts = crate::submission::fetch_assignment_guard_facts(
            &gctx.pool,
            self.assignment_id_num()?,
            gctx.auth_user.id,
        )
        .await?;
        let Some(facts) = facts else {
            return Ok(None);
        };
        Ok(Some(
            self.canvas_hide_grade_from_student(facts.post_manually),
        ))
    }

    async fn si_extra_attempts(
        &self,
        _ctx: &Context<'_>,
    ) -> Result<Option<i32>, async_graphql::Error> {
        // Canvas `submissions.extra_attempts` has no column in star-lms.
        Ok(None)
    }

    async fn si_grade(&self, ctx: &Context<'_>) -> Result<Option<String>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !self.viewer_may_read_grade(gctx).await? {
            return Ok(None);
        }
        Ok(self.grade.clone())
    }

    async fn si_grade_hidden(&self, ctx: &Context<'_>) -> Result<bool, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(!self.viewer_may_read_grade(gctx).await?)
    }

    async fn si_grading_status(
        &self,
        _ctx: &Context<'_>,
    ) -> Result<Option<SubmissionGradingStatus>, async_graphql::Error> {
        // Canvas `Submission#grading_status`
        // (`app/models/submission.rb:3546-3558`): excused, then needs
        // review, then needs grading, then graded.
        //
        // `needs_grading?` (`app/models/submission.rb:412-421`) is about
        // the WORKFLOW, not the score: a submission that is submitted or
        // graded and whose grade does not match the current submission
        // still needs grading — so a submission that carries a score is
        // `needs_grading` too, and the recorded corpus says so. The port
        // already carries that rule.
        if self.excused.unwrap_or(false) {
            return Ok(Some(SubmissionGradingStatus::Excused));
        }
        if self.state == "pending_review" {
            return Ok(Some(SubmissionGradingStatus::NeedsReview));
        }
        if self.needs_grading() {
            return Ok(Some(SubmissionGradingStatus::NeedsGrading));
        }
        // Canvas `graded?` (`app/models/submission.rb:2850-2852`):
        // `excused || (!!score && workflow_state == "graded")`.
        if self.score.is_some() && self.state == "graded" {
            return Ok(Some(SubmissionGradingStatus::Graded));
        }
        Ok(None)
    }

    async fn si_custom_grade_status(
        &self,
        _ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error> {
        // Canvas answers the custom grade status's NAME and never a null:
        // `status&.name.to_s`
        // (`app/graphql/interfaces/submission_interface.rb:439-444`) turns a
        // submission with no custom grade status into the EMPTY STRING.
        // star-lms carries no custom grade status at all, so the port
        // answers the empty string too.
        Ok(Some(String::new()))
    }

    async fn si_late_policy_status(
        &self,
        _ctx: &Context<'_>,
    ) -> Result<Option<LatePolicyStatusType>, async_graphql::Error> {
        Ok(late_policy_status_from_str(
            self.late_policy_status.as_deref(),
        ))
    }

    async fn si_media_object(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<MediaObject>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(media_id) = self.media_comment_id.as_deref() else {
            return Ok(None);
        };
        crate::outcomes_media::fetch_media_object_for_caller(&gctx.pool, gctx, media_id).await
    }

    async fn si_originality_data(
        &self,
        _ctx: &Context<'_>,
    ) -> Result<Option<async_graphql::Json<serde_json::Value>>, async_graphql::Error> {
        // Canvas `submissions.originality_data` has no column in star-lms.
        Ok(None)
    }

    async fn si_proxy_submitter(
        &self,
        _ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error> {
        // Canvas `submissions.proxy_submitter_id` has no column in star-lms.
        Ok(None)
    }

    async fn si_resource_link_lookup_uuid(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let draft = fetch_draft_row(&gctx.pool, self.id_num()?, self.attempt).await?;
        Ok(draft.and_then(|d| d.resource_link_lookup_uuid))
    }

    async fn si_score(&self, ctx: &Context<'_>) -> Result<Option<f64>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !self.viewer_may_read_grade(gctx).await? {
            return Ok(None);
        }
        Ok(self.score)
    }

    async fn si_state(&self, _ctx: &Context<'_>) -> Result<SubmissionState, async_graphql::Error> {
        Ok(submission_state_from_workflow_state(&self.state))
    }

    async fn si_sticker(&self, _ctx: &Context<'_>) -> Result<Option<String>, async_graphql::Error> {
        // Canvas `submissions.sticker` has no column in star-lms.
        Ok(None)
    }

    async fn si_submission_draft(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<SubmissionDraft>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        // Canvas `Submission#submission_draft`
        // (`app/graphql/interfaces/submission_interface.rb:566-575`): the
        // draft belongs to the submitter, so nobody else sees it.
        if self.user_id_num()? != gctx.auth_user.id {
            return Ok(None);
        }
        let draft = fetch_draft_row(&gctx.pool, self.id_num()?, self.attempt).await?;
        Ok(draft.map(|d| d.into_submission_draft()))
    }

    async fn si_submission_status(
        &self,
        _ctx: &Context<'_>,
    ) -> Result<Option<String>, async_graphql::Error> {
        // Canvas `Submission#submission_status` (`app/models/submission.rb:3530-3544`).
        Ok(Some(submission_status_for(self).to_string()))
    }

    async fn si_submission_type(
        &self,
        _ctx: &Context<'_>,
    ) -> Result<Option<SubmissionType>, async_graphql::Error> {
        Ok(submission_type_from_str(self.submission_type.as_deref()))
    }

    async fn si_submitted_at(
        &self,
        _ctx: &Context<'_>,
    ) -> Result<Option<DateTime<Utc>>, async_graphql::Error> {
        Ok(Some(self.submitted_at))
    }

    async fn si_turnitin_data(
        &self,
        _ctx: &Context<'_>,
    ) -> Result<Option<Vec<Option<TurnitinData>>>, async_graphql::Error> {
        // Canvas reads the Turnitin report out of `originality_data`, which
        // star-lms' `submissions` table does not carry.
        Ok(None)
    }

    async fn si_feedback_for_current_attempt(
        &self,
        ctx: &Context<'_>,
    ) -> Result<bool, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let author_id = self.user_id_num()?;
        let row: Option<(bool,)> = sqlx::query_as(
            r#"
            SELECT EXISTS (
                SELECT 1 FROM submission_comments
                WHERE submission_id = $1
                  AND workflow_state = 'active'
                  AND author_id <> $2
            )
            "#,
        )
        .bind(self.id_num()?)
        .bind(author_id)
        .fetch_optional(&gctx.pool)
        .await
        .map_err(crate::db_err)?;
        Ok(row.map(|r| r.0).unwrap_or(false))
    }

    async fn si_unread_comment_count(
        &self,
        ctx: &Context<'_>,
    ) -> Result<i32, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let row: Option<(i64,)> = sqlx::query_as(
            r#"
            SELECT COUNT(*)
            FROM submission_comments c
            LEFT JOIN submission_comment_reads r
              ON r.submission_id = c.submission_id AND r.user_id = $2
            WHERE c.submission_id = $1
              AND c.workflow_state = 'active'
              AND (r.last_read_comment_id IS NULL OR c.id > r.last_read_comment_id)
            "#,
        )
        .bind(self.id_num()?)
        .bind(gctx.auth_user.id)
        .fetch_optional(&gctx.pool)
        .await
        .map_err(crate::db_err)?;
        Ok(row.map(|r| r.0).unwrap_or(0) as i32)
    }

    async fn si_url(&self, _ctx: &Context<'_>) -> Result<Option<URL>, async_graphql::Error> {
        Ok(self.url.clone().map(|text| URL { text }))
    }

    async fn si_assigned_assessments(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<Option<AssessmentRequest>>>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let rows = fetch_assessment_requests(&gctx.pool, self.id_num()?).await?;
        Ok(Some(rows.into_iter().map(Some).collect()))
    }

    async fn si_attachment(&self, ctx: &Context<'_>) -> Result<Option<File>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let files = fetch_submission_attachments(&gctx.pool, self.id_num()?).await?;
        Ok(files.into_iter().next())
    }

    async fn si_attachments(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<Option<File>>>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let files = fetch_submission_attachments(&gctx.pool, self.id_num()?).await?;
        Ok(Some(files.into_iter().map(Some).collect()))
    }
}

// ---------------------------------------------------------------------------
// The values behind the interface's fields
// ---------------------------------------------------------------------------

/// Canvas `SubmissionState` for a stored `workflow_state`.
pub(crate) fn submission_state_from_workflow_state(state: &str) -> SubmissionState {
    match state {
        "deleted" => SubmissionState::Deleted,
        "graded" => SubmissionState::Graded,
        "pending_review" => SubmissionState::PendingReview,
        "submitted" => SubmissionState::Submitted,
        "ungraded" => SubmissionState::Ungraded,
        _ => SubmissionState::Unsubmitted,
    }
}

/// Canvas `SubmissionType` for a stored `submission_type`.
pub(crate) fn submission_type_from_str(value: Option<&str>) -> Option<SubmissionType> {
    match value? {
        "ams" => Some(SubmissionType::Ams),
        "attendance" => Some(SubmissionType::Attendance),
        "basic_lti_launch" => Some(SubmissionType::BasicLtiLaunch),
        "discussion_topic" => Some(SubmissionType::DiscussionTopic),
        "external_tool" => Some(SubmissionType::ExternalTool),
        "media_recording" => Some(SubmissionType::MediaRecording),
        "none" => Some(SubmissionType::None),
        "not_graded" => Some(SubmissionType::NotGraded),
        "on_paper" => Some(SubmissionType::OnPaper),
        "online_quiz" => Some(SubmissionType::OnlineQuiz),
        "online_text_entry" => Some(SubmissionType::OnlineTextEntry),
        "online_upload" => Some(SubmissionType::OnlineUpload),
        "online_url" => Some(SubmissionType::OnlineUrl),
        "peer_review" => Some(SubmissionType::PeerReview),
        "student_annotation" => Some(SubmissionType::StudentAnnotation),
        "wiki_page" => Some(SubmissionType::WikiPage),
        _ => None,
    }
}

/// Canvas `LatePolicyStatusType` for a stored `late_policy_status`.
pub(crate) fn late_policy_status_from_str(value: Option<&str>) -> Option<LatePolicyStatusType> {
    match value? {
        "extended" => Some(LatePolicyStatusType::Extended),
        "late" => Some(LatePolicyStatusType::Late),
        "missing" => Some(LatePolicyStatusType::Missing),
        "none" => Some(LatePolicyStatusType::None),
        _ => None,
    }
}

/// Canvas `Submission#submission_status` (`app/models/submission.rb:3530-3544`).
fn submission_status_for(submission: &Submission) -> &'static str {
    if submission.needs_grading() && submission.grade_matches_current_submission == Some(false) {
        return "resubmitted";
    }
    if submission.state == "unsubmitted" {
        return "unsubmitted";
    }
    if submission.late {
        return "late";
    }
    "submitted"
}

// ---------------------------------------------------------------------------
// Fetchers
// ---------------------------------------------------------------------------

/// A `submission_drafts` row.
#[derive(Debug, Clone, sqlx::FromRow)]
struct DraftRow {
    id: i64,
    submission_id: i64,
    submission_attempt: i32,
    body: Option<String>,
    url: Option<String>,
    active_submission_type: Option<String>,
    media_object_id: Option<String>,
    context_external_tool_id: Option<i64>,
    lti_launch_url: Option<String>,
    resource_link_lookup_uuid: Option<String>,
}

impl DraftRow {
    /// The Canvas `SubmissionDraft` the port answers with.
    fn into_submission_draft(self) -> SubmissionDraft {
        SubmissionDraft {
            id: ID(self.id.to_string()),
            submission_id: ID(self.submission_id.to_string()),
            submission_attempt: Some(self.submission_attempt),
            body: self.body,
            url: self.url.map(|text| URL { text }),
            active_submission_type: self
                .active_submission_type
                .as_deref()
                .and_then(draftable_submission_type_from_str),
            context_external_tool_id: self.context_external_tool_id,
            media_object_id: self.media_object_id,
            lti_launch_url: self.lti_launch_url,
            resource_link_lookup_uuid: self.resource_link_lookup_uuid,
        }
    }
}

/// Canvas `DraftableSubmissionType` for a stored `active_submission_type`.
pub(crate) fn draftable_submission_type_from_str(value: &str) -> Option<DraftableSubmissionType> {
    match value {
        "online_text_entry" => Some(DraftableSubmissionType::OnlineTextEntry),
        "online_upload" => Some(DraftableSubmissionType::OnlineUpload),
        "media_recording" => Some(DraftableSubmissionType::MediaRecording),
        _ => None,
    }
}

/// Read the draft of one attempt of one submission.
async fn fetch_draft_row(
    pool: &PgPool,
    submission_id: i64,
    attempt: i32,
) -> Result<Option<DraftRow>, async_graphql::Error> {
    let row: Option<DraftRow> = sqlx::query_as(
        r#"
        SELECT id, submission_id, submission_attempt, body, url,
               active_submission_type, media_object_id, context_external_tool_id,
               lti_launch_url, resource_link_lookup_uuid::text
        FROM submission_drafts
        WHERE submission_id = $1 AND submission_attempt = $2
        ORDER BY id DESC
        LIMIT 1
        "#,
    )
    .bind(submission_id)
    .bind(attempt)
    .fetch_optional(pool)
    .await
    .map_err(crate::db_err)?;
    Ok(row)
}

/// The `assessment_requests` rows Canvas calls a submission's assigned
/// assessments (`app/models/submission.rb:2748-2750`).
async fn fetch_assessment_requests(
    pool: &PgPool,
    submission_id: i64,
) -> Result<Vec<AssessmentRequest>, async_graphql::Error> {
    let rows: Vec<(i64, i64, i64, String, String)> = sqlx::query_as(
        r#"
        SELECT ar.id, ar.user_id, ar.assessor_id, ar.asset_id::text, ar.workflow_state
        FROM assessment_requests ar
        WHERE ar.asset_id = $1 AND ar.asset_type = 'Submission'
        ORDER BY ar.id
        "#,
    )
    .bind(submission_id)
    .fetch_all(pool)
    .await
    .map_err(crate::db_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for (id, user_id, assessor_id, asset_id, workflow_state) in rows {
        let assessor = crate::fetch_user(pool, assessor_id)
            .await?
            .ok_or_else(|| async_graphql::Error::new("assessment request assessor is missing"))?;
        // Canvas `AssessmentRequest.anonymizedUser`
        // (`app/graphql/types/assessment_request_type.rb:58-65`) — the student
        // whose submission is reviewed. Canvas answers null when the
        // assignment runs anonymous peer reviews; star-lms has no
        // `assignments.anonymous_peer_reviews` column, so the port answers
        // the student.
        let anonymized_user = crate::fetch_user(pool, user_id).await?;
        out.push(AssessmentRequest {
            id: ID(id.to_string()),
            user: assessor,
            anonymized_user,
            anonymous_id: None,
            asset_id,
            asset_submission_type: None,
            workflow_state,
        });
    }
    Ok(out)
}

/// The `attachments` rows with these ids, as the port's `File`s.
///
/// Canvas' `File` is an attachment (`app/graphql/types/file_type.rb`), so
/// the port reads the `attachments` table and renders those rows as `File`s.
pub(crate) async fn fetch_attachment_files(
    pool: &PgPool,
    attachment_ids: &[i64],
) -> Result<Vec<File>, async_graphql::Error> {
    if attachment_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<AttachmentRow> = sqlx::query_as(
        r#"
        SELECT id, filename, display_name, content_type, size, folder_id,
               workflow_state, locked, lock_at, unlock_at, created_at, updated_at
        FROM attachments
        WHERE id = ANY($1)
        ORDER BY id
        "#,
    )
    .bind(attachment_ids.to_vec())
    .fetch_all(pool)
    .await
    .map_err(crate::db_err)?;
    Ok(rows.into_iter().map(|row| row.into_file()).collect())
}

/// The `attachments` rows of one submission, as Canvas `File`s.
async fn fetch_submission_attachments(
    pool: &PgPool,
    submission_id: i64,
) -> Result<Vec<File>, async_graphql::Error> {
    let rows: Vec<AttachmentRow> = sqlx::query_as(
        r#"
        SELECT id, filename, display_name, content_type, size, folder_id,
               workflow_state, locked, lock_at, unlock_at, created_at, updated_at
        FROM attachments
        WHERE context_type = 'Submission'
          AND context_id = $1
          AND (workflow_state IS NULL OR workflow_state <> 'deleted')
        ORDER BY id
        "#,
    )
    .bind(submission_id)
    .fetch_all(pool)
    .await
    .map_err(crate::db_err)?;

    Ok(rows.into_iter().map(|row| row.into_file()).collect())
}

/// An `attachments` row, read as the port's `File`.
#[derive(Debug, Clone, sqlx::FromRow)]
struct AttachmentRow {
    id: i64,
    filename: Option<String>,
    display_name: Option<String>,
    content_type: Option<String>,
    size: Option<i64>,
    folder_id: Option<i64>,
    workflow_state: Option<String>,
    locked: Option<bool>,
    lock_at: Option<chrono::NaiveDateTime>,
    unlock_at: Option<chrono::NaiveDateTime>,
    created_at: Option<chrono::NaiveDateTime>,
    updated_at: Option<chrono::NaiveDateTime>,
}

impl AttachmentRow {
    fn into_file(self) -> File {
        File {
            id: self.id,
            filename: self.filename.unwrap_or_default(),
            display_name: self.display_name.unwrap_or_default(),
            content_type: self.content_type.unwrap_or_default(),
            size: self.size.unwrap_or(0),
            folder_id: self.folder_id,
            workflow_state: self.workflow_state.unwrap_or_default(),
            locked: self.locked.unwrap_or(false),
            lock_at: self
                .lock_at
                .map(|at| DateTime::<Utc>::from_naive_utc_and_offset(at, Utc)),
            unlock_at: self
                .unlock_at
                .map(|at| DateTime::<Utc>::from_naive_utc_and_offset(at, Utc)),
            created_at: self
                .created_at
                .map(|at| DateTime::<Utc>::from_naive_utc_and_offset(at, Utc))
                .unwrap_or(DateTime::<Utc>::UNIX_EPOCH),
            updated_at: self
                .updated_at
                .map(|at| DateTime::<Utc>::from_naive_utc_and_offset(at, Utc))
                .unwrap_or(DateTime::<Utc>::UNIX_EPOCH),
        }
    }
}
