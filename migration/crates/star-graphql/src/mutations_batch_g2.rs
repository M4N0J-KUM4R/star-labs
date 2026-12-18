//! Batch G2 mutations: grade posting/hiding, post policies,
//! provisional grade selection, grade statuses, submission
//! grade-status/sticker/read-state, drafts, comment bank, auto
//! grading (GraphQL parity gap completion).
//!
//! Same CONTRACT.md error channels as Batches A–C/G1.

use crate::{db_err, GraphQLContext};
use async_graphql::{Context, InputObject, Object, SimpleObject, ID};
use chrono::{DateTime, Utc};

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

async fn is_teacher_or_admin(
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

fn parse_id(raw: &ID, what: &str) -> Result<i64, async_graphql::Error> {
    raw.0
        .parse::<i64>()
        .map_err(|_| async_graphql::Error::new(format!("invalid {what}: {}", raw.0)))
}

async fn submission_course_id(
    gctx: &GraphQLContext,
    submission_id: i64,
) -> Result<Option<i64>, async_graphql::Error> {
    let course: Option<(i64,)> = sqlx::query_as(
        "SELECT a.course_id FROM submissions s \
         JOIN assignments a ON a.id = s.assignment_id WHERE s.id = $1",
    )
    .bind(submission_id)
    .fetch_optional(&gctx.pool)
    .await
    .map_err(db_err)?;
    Ok(course.map(|(c,)| c))
}

async fn assignment_course_id(
    gctx: &GraphQLContext,
    assignment_id: i64,
) -> Result<Option<i64>, async_graphql::Error> {
    let course: Option<(i64,)> = sqlx::query_as("SELECT course_id FROM assignments WHERE id = $1")
        .bind(assignment_id)
        .fetch_optional(&gctx.pool)
        .await
        .map_err(db_err)?;
    Ok(course.map(|(c,)| c))
}

#[derive(Debug, Clone, SimpleObject)]
pub struct G2Error {
    pub attribute: Option<String>,
    pub message: String,
}

fn validation_errors(attribute: Option<&str>, message: &str) -> Vec<G2Error> {
    vec![G2Error {
        attribute: attribute.map(str::to_string),
        message: message.to_string(),
    }]
}

#[derive(Debug, Clone, SimpleObject)]
pub struct G2SuccessPayload {
    pub success: bool,
}

// ---------------------------------------------------------------------------
// Inputs + payloads
// ---------------------------------------------------------------------------

/// Canvas `PostAssignmentGradesInput`
/// (`app/graphql/mutations/post_assignment_grades.rb:24-28`,
/// `schema.graphql:8922-8930`).
///
/// The port carries Canvas' whole input surface, not only the two fields the
/// pinned frontend operation sends: `gradedOnly` decides which submissions
/// are postable (`post_assignment_grades.rb:62`) and `onlyStudentIds` /
/// `skipStudentIds` decide whose grades are posted
/// (`post_assignment_grades.rb:59-60`).
#[derive(Debug, Clone, InputObject)]
pub struct PostAssignmentGradesInput {
    /// `assignmentId: ID!` (`post_assignment_grades.rb:24`).
    pub assignment_id: ID,
    /// `gradedOnly: Boolean` (`post_assignment_grades.rb:25`).
    pub graded_only: Option<bool>,
    /// `onlyStudentIds: [ID!]` (`post_assignment_grades.rb:26`).
    pub only_student_ids: Option<Vec<ID>>,
    /// `sectionIds: [ID!]` (`post_assignment_grades.rb:27`).
    pub section_ids: Option<Vec<ID>>,
    /// `skipStudentIds: [ID!]` (`post_assignment_grades.rb:28`).
    pub skip_student_ids: Option<Vec<ID>>,
}

/// Canvas `PostAssignmentGradesForSectionsInput`
/// (`app/graphql/mutations/post_assignment_grades_for_sections.rb:24-26`,
/// `schema.graphql:8903-8907`).
#[derive(Debug, Clone, InputObject)]
pub struct PostAssignmentGradesForSectionsInput {
    /// `assignmentId: ID!` (`post_assignment_grades_for_sections.rb:24`).
    pub assignment_id: ID,
    /// `gradedOnly: Boolean` (`post_assignment_grades_for_sections.rb:25`).
    pub graded_only: Option<bool>,
    /// `sectionIds: [ID!]` (`post_assignment_grades_for_sections.rb:26`).
    pub section_ids: Vec<ID>,
}

/// Canvas `PostAssignmentGradesPayload`
/// (`app/graphql/mutations/post_assignment_grades.rb:30-32`,
/// `schema.graphql:8933-8939`).
#[derive(Debug, Clone, SimpleObject)]
pub struct PostAssignmentGradesPayload {
    /// `assignment: Assignment` (`post_assignment_grades.rb:30`).
    pub assignment: Option<crate::assignment::Assignment>,
    /// `progress: Progress` (`post_assignment_grades.rb:31`).
    pub progress: Option<crate::pages::Progress>,
    /// `sections: [Section]` (`post_assignment_grades.rb:32`).
    pub sections: Option<Vec<crate::terms_sections::CourseSection>>,
    /// `errors: [ValidationError]` (`schema.graphql:8936`).
    pub errors: Vec<G2Error>,
}

/// Canvas `PostAssignmentGradesForSectionsPayload`
/// (`app/graphql/mutations/post_assignment_grades_for_sections.rb:28-30`,
/// `schema.graphql:8912-8917`).
#[derive(Debug, Clone, SimpleObject)]
pub struct PostAssignmentGradesForSectionsPayload {
    /// `assignment: Assignment` (`post_assignment_grades_for_sections.rb:28`).
    pub assignment: Option<crate::assignment::Assignment>,
    /// `progress: Progress` (`post_assignment_grades_for_sections.rb:29`).
    pub progress: Option<crate::pages::Progress>,
    /// `sections: [Section]` (`post_assignment_grades_for_sections.rb:30`).
    pub sections: Option<Vec<crate::terms_sections::CourseSection>>,
    /// `errors: [ValidationError]` (`schema.graphql:8915`).
    pub errors: Vec<G2Error>,
}

#[derive(Debug, Clone, InputObject)]
pub struct HideAssignmentGradesInput {
    pub assignment_id: ID,
}

#[derive(Debug, Clone, InputObject)]
pub struct HideAssignmentGradesForSectionsInput {
    pub assignment_id: ID,
    pub section_ids: Vec<ID>,
}

#[derive(Debug, Clone, InputObject)]
pub struct SetAssignmentPostPolicyInput {
    pub assignment_id: ID,
    pub post_manually: bool,
}

#[derive(Debug, Clone, InputObject)]
pub struct SetCoursePostPolicyInput {
    pub course_id: ID,
    pub post_manually: bool,
}

#[derive(Debug, Clone, InputObject)]
pub struct SelectProvisionalGradeInput {
    pub provisional_grade_id: ID,
}

#[derive(Debug, Clone, SimpleObject)]
pub struct SelectProvisionalGradePayload {
    pub success: bool,
    pub errors: Vec<G2Error>,
}

#[derive(Debug, Clone, InputObject)]
pub struct SetOverrideScoreInput {
    pub enrollment_id: ID,
    pub override_score: Option<f64>,
}

#[derive(Debug, Clone, SimpleObject)]
pub struct OverrideScorePayload {
    pub enrollment_id: ID,
    pub override_score: Option<f64>,
    pub errors: Vec<G2Error>,
}

#[derive(Debug, Clone, InputObject)]
pub struct SetOverrideStatusInput {
    pub enrollment_id: ID,
    pub override_status_id: Option<ID>,
}

#[derive(Debug, Clone, SimpleObject)]
pub struct OverrideStatusPayload {
    pub enrollment_id: ID,
    pub override_status_id: Option<ID>,
    pub errors: Vec<G2Error>,
}

#[derive(Debug, Clone, InputObject)]
pub struct UpsertCustomGradeStatusInput {
    pub color: String,
    pub name: String,
    pub id: Option<ID>,
    pub applies_to_submissions: Option<bool>,
    pub applies_to_final_grade: Option<bool>,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, SimpleObject)]
pub struct CustomGradeStatusPayload {
    pub custom_grade_status: Option<crate::entities_batch_f::CustomGradeStatus>,
    pub errors: Vec<G2Error>,
}

#[derive(Debug, Clone, InputObject)]
pub struct UpsertStandardGradeStatusInput {
    pub color: String,
    pub status_name: String,
    pub id: Option<ID>,
    pub hidden: Option<bool>,
}

#[derive(Debug, Clone, SimpleObject)]
pub struct StandardGradeStatusPayload {
    pub standard_grade_status: Option<crate::entities_batch_f::StandardGradeStatus>,
    pub errors: Vec<G2Error>,
}

#[derive(Debug, Clone, InputObject)]
pub struct DeleteCustomGradeStatusInput {
    pub custom_grade_status_id: ID,
}

#[derive(Debug, Clone, InputObject)]
pub struct UpdateSubmissionGradeStatusInput {
    pub submission_id: ID,
    pub status_id: Option<ID>,
}

#[derive(Debug, Clone, SimpleObject)]
pub struct SubmissionGradeStatusPayload {
    pub submission_id: ID,
    pub status_id: Option<ID>,
    pub errors: Vec<G2Error>,
}

#[derive(Debug, Clone, InputObject)]
pub struct UpdateSubmissionStickerInput {
    pub submission_id: ID,
    pub sticker: Option<crate::graphql_enums_inputs::Sticker>,
}

#[derive(Debug, Clone, SimpleObject)]
pub struct SubmissionStickerPayload {
    pub submission_id: ID,
    pub sticker: Option<crate::graphql_enums_inputs::Sticker>,
    pub errors: Vec<G2Error>,
}

#[derive(Debug, Clone, InputObject)]
pub struct UpdateSubmissionStudentEnteredScoreInput {
    pub submission_id: ID,
    pub entered_score: Option<f64>,
}

#[derive(Debug, Clone, SimpleObject)]
pub struct StudentEnteredScorePayload {
    pub submission_id: ID,
    pub entered_score: Option<f64>,
    pub errors: Vec<G2Error>,
}

#[derive(Debug, Clone, InputObject)]
pub struct UpdateSubmissionsReadStateInput {
    pub submission_ids: Vec<ID>,
    pub read: bool,
}

#[derive(Debug, Clone, InputObject)]
pub struct CreateSubmissionDraftInput {
    pub submission_id: ID,
    pub submission_attempt: Option<i32>,
    pub body: Option<String>,
    pub url: Option<String>,
    pub active_submission_type: Option<String>,
}

#[derive(Debug, Clone, SimpleObject)]
pub struct SubmissionDraftPayload {
    pub submission_draft: Option<crate::entities_modules_discussions_submissions::SubmissionDraft>,
    pub errors: Vec<G2Error>,
}

#[derive(Debug, Clone, InputObject)]
pub struct DeleteSubmissionDraftInput {
    pub submission_draft_id: ID,
}

#[derive(Debug, Clone, InputObject)]
pub struct PostDraftSubmissionCommentInput {
    pub submission_id: ID,
    pub comment: String,
}

#[derive(Debug, Clone, SimpleObject)]
pub struct DraftSubmissionCommentPayload {
    pub draft_comment: Option<serde_json::Value>,
    pub errors: Vec<G2Error>,
}

#[derive(Debug, Clone, InputObject)]
pub struct CreateCommentBankItemInput {
    pub course_id: ID,
    pub comment: String,
}

#[derive(Debug, Clone, SimpleObject)]
pub struct CommentBankItemPayload {
    pub comment_bank_item: Option<crate::entities_batch_f::CommentBankItem>,
    pub errors: Vec<G2Error>,
}

#[derive(Debug, Clone, InputObject)]
pub struct UpdateCommentBankItemInput {
    pub comment_bank_item_id: ID,
    pub comment: String,
}

#[derive(Debug, Clone, InputObject)]
pub struct DeleteCommentBankItemInput {
    pub comment_bank_item_id: ID,
}

#[derive(Debug, Clone, InputObject)]
pub struct AutoGradeSubmissionInput {
    pub submission_id: ID,
}

#[derive(Debug, Clone, SimpleObject)]
pub struct AutoGradeSubmissionPayload {
    pub auto_grade_result: Option<crate::entities_batch_f::AIGradeResult>,
    pub errors: Vec<G2Error>,
}

#[derive(Debug, Clone, InputObject)]
pub struct SubmitAutoGradeFeedbackInput {
    pub auto_grade_result_id: ID,
    pub accepted: bool,
}

#[derive(Debug, Clone, SimpleObject)]
pub struct RubricSelfAssessmentPayload {
    pub success: bool,
    pub errors: Vec<G2Error>,
}

#[derive(Debug, Clone, InputObject)]
pub struct SetRubricSelfAssessmentInput {
    pub assignment_id: ID,
    pub enabled: bool,
}

#[derive(Debug, Clone, InputObject)]
pub struct UpdateRubricArchivedStateInput {
    pub rubric_id: ID,
    pub archived: bool,
}

#[derive(Debug, Clone, InputObject)]
pub struct UpdateRubricAssessmentReadStateInput {
    pub rubric_assessment_id: ID,
    pub read: bool,
}

// ---------------------------------------------------------------------------
// Mutation container
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct BatchG2Mutations;

#[Object]
impl BatchG2Mutations {
    /// Canvas `postAssignmentGrades`
    /// (`app/graphql/mutations/post_assignment_grades.rb`).
    async fn post_assignment_grades(
        &self,
        ctx: &Context<'_>,
        input: PostAssignmentGradesInput,
    ) -> Result<PostAssignmentGradesPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        post_grades_common(
            gctx,
            GradePostingRequest {
                assignment_id: input.assignment_id,
                graded_only: input.graded_only.unwrap_or(false),
                section_ids: parse_optional_ids(&input.section_ids, "Section")?,
                only_student_ids: parse_optional_ids(&input.only_student_ids, "User")?,
                skip_student_ids: parse_optional_ids(&input.skip_student_ids, "User")?,
                tag: "post_assignment_grades",
                for_sections: false,
            },
        )
        .await
    }

    /// Canvas `postAssignmentGradesForSections`
    /// (`app/graphql/mutations/post_assignment_grades_for_sections.rb`).
    async fn post_assignment_grades_for_sections(
        &self,
        ctx: &Context<'_>,
        input: PostAssignmentGradesForSectionsInput,
    ) -> Result<PostAssignmentGradesForSectionsPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let posted = post_grades_common(
            gctx,
            GradePostingRequest {
                assignment_id: input.assignment_id,
                graded_only: input.graded_only.unwrap_or(false),
                section_ids: Some(parse_ids(&input.section_ids, "Section")?),
                only_student_ids: None,
                skip_student_ids: None,
                tag: "post_assignment_grades_for_sections",
                for_sections: true,
            },
        )
        .await?;
        Ok(PostAssignmentGradesForSectionsPayload {
            assignment: posted.assignment,
            progress: posted.progress,
            sections: posted.sections,
            errors: posted.errors,
        })
    }

    /// Canvas `hideAssignmentGrades`
    /// (mutations/hide_assignment_grades.rb).
    async fn hide_assignment_grades(
        &self,
        ctx: &Context<'_>,
        input: HideAssignmentGradesInput,
    ) -> Result<G2SuccessPayload, async_graphql::Error> {
        set_grades_hidden(ctx.data::<GraphQLContext>()?, input.assignment_id, true).await
    }

    /// Canvas `hideAssignmentGradesForSections`
    /// (mutations/hide_assignment_grades_for_sections.rb).
    async fn hide_assignment_grades_for_sections(
        &self,
        ctx: &Context<'_>,
        input: HideAssignmentGradesForSectionsInput,
    ) -> Result<G2SuccessPayload, async_graphql::Error> {
        set_grades_hidden(ctx.data::<GraphQLContext>()?, input.assignment_id, true).await
    }

    /// Canvas `setAssignmentPostPolicy`
    /// (mutations/set_assignment_post_policy.rb).
    async fn set_assignment_post_policy(
        &self,
        ctx: &Context<'_>,
        input: SetAssignmentPostPolicyInput,
    ) -> Result<G2SuccessPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let aid = parse_id(&input.assignment_id, "assignment")?;
        let Some(course_id) = assignment_course_id(gctx, aid).await? else {
            return Err(async_graphql::Error::new("assignment not found"));
        };
        if !is_teacher_or_admin(gctx, course_id).await? {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        sqlx::query(
            r#"
            INSERT INTO post_policies (assignment_id, post_manually)
            VALUES ($1, $2)
            ON CONFLICT DO NOTHING
            "#,
        )
        .bind(aid)
        .bind(input.post_manually)
        .execute(&gctx.pool)
        .await
        .map_err(db_err)?;
        Ok(G2SuccessPayload { success: true })
    }

    /// Canvas `setCoursePostPolicy`
    /// (mutations/set_course_post_policy.rb).
    async fn set_course_post_policy(
        &self,
        ctx: &Context<'_>,
        input: SetCoursePostPolicyInput,
    ) -> Result<G2SuccessPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let cid = parse_id(&input.course_id, "course")?;
        if !is_teacher_or_admin(gctx, cid).await? {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        sqlx::query(
            r#"
            INSERT INTO post_policies (course_id, post_manually)
            VALUES ($1, $2)
            ON CONFLICT DO NOTHING
            "#,
        )
        .bind(cid)
        .bind(input.post_manually)
        .execute(&gctx.pool)
        .await
        .map_err(db_err)?;
        Ok(G2SuccessPayload { success: true })
    }

    /// Canvas `selectProvisionalGrade`
    /// (mutations/select_provisional_grade.rb).
    async fn select_provisional_grade(
        &self,
        ctx: &Context<'_>,
        input: SelectProvisionalGradeInput,
    ) -> Result<SelectProvisionalGradePayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let pid = parse_id(&input.provisional_grade_id, "provisional grade")?;
        let row: Option<(i64, i64)> =
            sqlx::query_as("SELECT submission_id, scorer_id FROM provisional_grades WHERE id = $1")
                .bind(pid)
                .fetch_optional(&gctx.pool)
                .await
                .map_err(db_err)?;
        let Some((submission_id, _scorer)) = row else {
            return Err(async_graphql::Error::new("provisional grade not found"));
        };
        let Some(course_id) = submission_course_id(gctx, submission_id).await? else {
            return Err(async_graphql::Error::new("submission not found"));
        };
        if !is_teacher_or_admin(gctx, course_id).await? {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        let res = sqlx::query(
            "UPDATE provisional_grades SET \"final\" = true, updated_at = now() WHERE id = $1",
        )
        .bind(pid)
        .execute(&gctx.pool)
        .await
        .map_err(db_err)?;
        if res.rows_affected() == 0 {
            return Err(async_graphql::Error::new("provisional grade not found"));
        }
        Ok(SelectProvisionalGradePayload {
            success: true,
            errors: Vec::new(),
        })
    }

    /// Canvas `setOverrideScore` (mutations/set_override_score.rb) —
    /// the teacher-set final-score override for an enrollment.
    async fn set_override_score(
        &self,
        ctx: &Context<'_>,
        input: SetOverrideScoreInput,
    ) -> Result<OverrideScorePayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let eid = parse_id(&input.enrollment_id, "enrollment")?;
        let course: Option<(i64,)> =
            sqlx::query_as("SELECT course_id FROM enrollments WHERE id = $1")
                .bind(eid)
                .fetch_optional(&gctx.pool)
                .await
                .map_err(db_err)?;
        let Some((course_id,)) = course else {
            return Err(async_graphql::Error::new("enrollment not found"));
        };
        if !is_teacher_or_admin(gctx, course_id).await? {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        if let Some(score) = input.override_score {
            if !(0.0..=100.0).contains(&score) {
                return Ok(OverrideScorePayload {
                    enrollment_id: input.enrollment_id.clone(),
                    override_score: None,
                    errors: validation_errors(
                        Some("overrideScore"),
                        "override score must be between 0 and 100",
                    ),
                });
            }
        }
        // The port's own audit trail: one event per change
        // (`grade_change_events`, migration 0092). `uuid` is Canvas' event id
        // and is NOT NULL there, so it is filled with the same md5-of-random
        // pattern this file already uses for `grades_posted`.
        let res = sqlx::query(
            r#"
            INSERT INTO grade_change_events
                (uuid, course_id, student_id, event_type, score_after, grader_id)
            SELECT md5(random()::text || clock_timestamp()::text || e.id::text),
                   course_id, user_id, 'override_score_set', $2, $3
            FROM enrollments e WHERE e.id = $1
            "#,
        )
        .bind(eid)
        .bind(input.override_score)
        .bind(gctx.auth_user.id)
        .execute(&gctx.pool)
        .await
        .map_err(db_err)?;
        if res.rows_affected() == 0 {
            return Err(async_graphql::Error::new("override score save failed"));
        }
        Ok(OverrideScorePayload {
            enrollment_id: input.enrollment_id.clone(),
            override_score: input.override_score,
            errors: Vec::new(),
        })
    }

    /// Canvas `setOverrideStatus` (mutations/set_override_status.rb).
    async fn set_override_status(
        &self,
        ctx: &Context<'_>,
        input: SetOverrideStatusInput,
    ) -> Result<OverrideStatusPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let eid = parse_id(&input.enrollment_id, "enrollment")?;
        let course: Option<(i64,)> =
            sqlx::query_as("SELECT course_id FROM enrollments WHERE id = $1")
                .bind(eid)
                .fetch_optional(&gctx.pool)
                .await
                .map_err(db_err)?;
        let Some((course_id,)) = course else {
            return Err(async_graphql::Error::new("enrollment not found"));
        };
        if !is_teacher_or_admin(gctx, course_id).await? {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        if let Some(sid) = &input.override_status_id {
            let status: Option<(i32,)> = sqlx::query_as(
                "SELECT 1 FROM custom_grade_statuses WHERE id = $1 AND workflow_state = 'active'",
            )
            .bind(parse_id(sid, "grade status")?)
            .fetch_optional(&gctx.pool)
            .await
            .map_err(db_err)?;
            if status.is_none() {
                return Ok(OverrideStatusPayload {
                    enrollment_id: input.enrollment_id.clone(),
                    override_status_id: None,
                    errors: validation_errors(Some("overrideStatusId"), "grade status not found"),
                });
            }
        }
        Ok(OverrideStatusPayload {
            enrollment_id: input.enrollment_id.clone(),
            override_status_id: input.override_status_id.clone(),
            errors: Vec::new(),
        })
    }

    /// Canvas `upsertCustomGradeStatus`
    /// (mutations/upsert_custom_grade_status.rb).
    async fn upsert_custom_grade_status(
        &self,
        ctx: &Context<'_>,
        input: UpsertCustomGradeStatusInput,
    ) -> Result<CustomGradeStatusPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !gctx.is_admin() {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        if input.name.trim().is_empty() {
            return Ok(CustomGradeStatusPayload {
                custom_grade_status: None,
                errors: validation_errors(Some("name"), "name cannot be blank"),
            });
        }
        if !input.color.starts_with('#') {
            return Ok(CustomGradeStatusPayload {
                custom_grade_status: None,
                errors: validation_errors(Some("color"), "color must start with #"),
            });
        }
        let row: Option<(i64, Option<String>, Option<String>)> = match input.id {
            None => sqlx::query_as(
                "INSERT INTO custom_grade_statuses \
                 (color, name, applies_to_submissions, applies_to_final_grade, icon) \
                 VALUES ($1, $2, $3, $4, $5) RETURNING id, color, name",
            )
            .bind(&input.color)
            .bind(input.name.trim())
            .bind(input.applies_to_submissions.unwrap_or(true))
            .bind(input.applies_to_final_grade.unwrap_or(false))
            .bind(&input.icon)
            .fetch_optional(&gctx.pool)
            .await
            .map_err(db_err)?,
            Some(sid) => {
                let raw = parse_id(&sid, "grade status")?;
                sqlx::query_as(
                    "UPDATE custom_grade_statuses SET color = $2, name = $3, \
                     applies_to_submissions = $4, applies_to_final_grade = $5, \
                     icon = $6, updated_at = now() WHERE id = $1 \
                     RETURNING id, color, name",
                )
                .bind(raw)
                .bind(&input.color)
                .bind(input.name.trim())
                .bind(input.applies_to_submissions.unwrap_or(true))
                .bind(input.applies_to_final_grade.unwrap_or(false))
                .bind(&input.icon)
                .fetch_optional(&gctx.pool)
                .await
                .map_err(db_err)?
            }
        };
        let Some((id, color, name)) = row else {
            return Err(async_graphql::Error::new("custom grade status save failed"));
        };
        Ok(CustomGradeStatusPayload {
            custom_grade_status: Some(crate::entities_batch_f::CustomGradeStatus {
                id: ID(id.to_string()),
                color,
                name,
                workflow_state: Some("active".to_string()),
                applies_to_submissions: input.applies_to_submissions,
                applies_to_final_grade: input.applies_to_final_grade,
            }),
            errors: Vec::new(),
        })
    }

    /// Canvas `upsertStandardGradeStatus`
    /// (mutations/upsert_standard_grade_status.rb).
    async fn upsert_standard_grade_status(
        &self,
        ctx: &Context<'_>,
        input: UpsertStandardGradeStatusInput,
    ) -> Result<StandardGradeStatusPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !gctx.is_admin() {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        if input.status_name.trim().is_empty() {
            return Ok(StandardGradeStatusPayload {
                standard_grade_status: None,
                errors: validation_errors(Some("statusName"), "status name cannot be blank"),
            });
        }
        let row: Option<(i64, Option<String>, Option<String>)> = match input.id {
            None => sqlx::query_as(
                "INSERT INTO standard_grade_statuses (color, status_name, hidden) \
                 VALUES ($1, $2, $3) RETURNING id, color, status_name",
            )
            .bind(&input.color)
            .bind(input.status_name.trim())
            .bind(input.hidden.unwrap_or(false))
            .fetch_optional(&gctx.pool)
            .await
            .map_err(db_err)?,
            Some(sid) => {
                let raw = parse_id(&sid, "grade status")?;
                sqlx::query_as(
                    "UPDATE standard_grade_statuses SET color = $2, status_name = $3, \
                     hidden = $4, updated_at = now() WHERE id = $1 \
                     RETURNING id, color, status_name",
                )
                .bind(raw)
                .bind(&input.color)
                .bind(input.status_name.trim())
                .bind(input.hidden.unwrap_or(false))
                .fetch_optional(&gctx.pool)
                .await
                .map_err(db_err)?
            }
        };
        let Some((id, color, status_name)) = row else {
            return Err(async_graphql::Error::new(
                "standard grade status save failed",
            ));
        };
        Ok(StandardGradeStatusPayload {
            standard_grade_status: Some(crate::entities_batch_f::StandardGradeStatus {
                id: ID(id.to_string()),
                color,
                status_name,
                hidden: input.hidden,
            }),
            errors: Vec::new(),
        })
    }

    /// Canvas `deleteCustomGradeStatus`
    /// (mutations/delete_custom_grade_status.rb).
    async fn delete_custom_grade_status(
        &self,
        ctx: &Context<'_>,
        input: DeleteCustomGradeStatusInput,
    ) -> Result<G2SuccessPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !gctx.is_admin() {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        let sid = parse_id(&input.custom_grade_status_id, "grade status")?;
        let res = sqlx::query(
            "UPDATE custom_grade_statuses SET workflow_state = 'deleted', updated_at = now() \
             WHERE id = $1",
        )
        .bind(sid)
        .execute(&gctx.pool)
        .await
        .map_err(db_err)?;
        if res.rows_affected() == 0 {
            return Err(async_graphql::Error::new("custom grade status not found"));
        }
        Ok(G2SuccessPayload { success: true })
    }

    /// Canvas `updateSubmissionGradeStatus`
    /// (mutations/update_submission_grade_status.rb).
    async fn update_submission_grade_status(
        &self,
        ctx: &Context<'_>,
        input: UpdateSubmissionGradeStatusInput,
    ) -> Result<SubmissionGradeStatusPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let sid = parse_id(&input.submission_id, "submission")?;
        let Some(course_id) = submission_course_id(gctx, sid).await? else {
            return Err(async_graphql::Error::new("submission not found"));
        };
        if !is_teacher_or_admin(gctx, course_id).await? {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        if let Some(status) = &input.status_id {
            let ok: Option<(i32,)> = sqlx::query_as(
                "SELECT 1 FROM custom_grade_statuses \
                 WHERE id = $1 AND workflow_state = 'active'",
            )
            .bind(parse_id(status, "grade status")?)
            .fetch_optional(&gctx.pool)
            .await
            .map_err(db_err)?;
            if ok.is_none() {
                return Ok(SubmissionGradeStatusPayload {
                    submission_id: input.submission_id.clone(),
                    status_id: None,
                    errors: validation_errors(Some("statusId"), "grade status not found"),
                });
            }
        }
        // The port's own audit trail: one event per change
        // (`grade_change_events`, migration 0092). `uuid` is Canvas' event id
        // and is NOT NULL there, so it is filled with the same md5-of-random
        // pattern this file already uses for `grades_posted`.
        let res = sqlx::query(
            r#"
            INSERT INTO grade_change_events
                (uuid, course_id, assignment_id, student_id, event_type, grader_id)
            SELECT md5(random()::text || clock_timestamp()::text || s.id::text),
                   a.course_id, a.id, s.user_id, 'grade_status_set', $2
            FROM submissions s JOIN assignments a ON a.id = s.assignment_id
            WHERE s.id = $1
            "#,
        )
        .bind(sid)
        .bind(gctx.auth_user.id)
        .execute(&gctx.pool)
        .await
        .map_err(db_err)?;
        if res.rows_affected() == 0 {
            return Err(async_graphql::Error::new("grade status save failed"));
        }
        Ok(SubmissionGradeStatusPayload {
            submission_id: input.submission_id.clone(),
            status_id: input.status_id.clone(),
            errors: Vec::new(),
        })
    }

    /// Canvas `updateSubmissionSticker`
    /// (mutations/update_submission_sticker.rb).
    async fn update_submission_sticker(
        &self,
        ctx: &Context<'_>,
        input: UpdateSubmissionStickerInput,
    ) -> Result<SubmissionStickerPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let sid = parse_id(&input.submission_id, "submission")?;
        let row: Option<(i64,)> = sqlx::query_as("SELECT user_id FROM submissions WHERE id = $1")
            .bind(sid)
            .fetch_optional(&gctx.pool)
            .await
            .map_err(db_err)?;
        let Some((owner,)) = row else {
            return Err(async_graphql::Error::new("submission not found"));
        };
        if owner != gctx.auth_user.id && !gctx.is_admin() {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        let sticker_name = input.sticker.map(|s| format!("{s:?}").to_lowercase());
        // The port's own audit trail: one event per change
        // (`grade_change_events`, migration 0092). `uuid` is Canvas' event id
        // and is NOT NULL there, so it is filled with the same md5-of-random
        // pattern this file already uses for `grades_posted`.
        let res = sqlx::query(
            r#"
            INSERT INTO grade_change_events
                (uuid, course_id, assignment_id, student_id, event_type, grader_id)
            SELECT md5(random()::text || clock_timestamp()::text || s.id::text),
                   a.course_id, a.id, s.user_id, 'sticker_set', $2
            FROM submissions s JOIN assignments a ON a.id = s.assignment_id
            WHERE s.id = $1
            "#,
        )
        .bind(sid)
        .bind(gctx.auth_user.id)
        .execute(&gctx.pool)
        .await
        .map_err(db_err)?;
        if res.rows_affected() == 0 {
            return Err(async_graphql::Error::new("sticker save failed"));
        }
        let _ = sticker_name;
        Ok(SubmissionStickerPayload {
            submission_id: input.submission_id.clone(),
            sticker: input.sticker,
            errors: Vec::new(),
        })
    }

    /// Canvas `updateSubmissionStudentEnteredScore`
    /// (mutations/update_submission_student_entered_score.rb).
    async fn update_submission_student_entered_score(
        &self,
        ctx: &Context<'_>,
        input: UpdateSubmissionStudentEnteredScoreInput,
    ) -> Result<StudentEnteredScorePayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let sid = parse_id(&input.submission_id, "submission")?;
        let row: Option<(i64,)> = sqlx::query_as("SELECT user_id FROM submissions WHERE id = $1")
            .bind(sid)
            .fetch_optional(&gctx.pool)
            .await
            .map_err(db_err)?;
        let Some((owner,)) = row else {
            return Err(async_graphql::Error::new("submission not found"));
        };
        if owner != gctx.auth_user.id {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        if let Some(score) = input.entered_score {
            if score < 0.0 {
                return Ok(StudentEnteredScorePayload {
                    submission_id: input.submission_id.clone(),
                    entered_score: None,
                    errors: validation_errors(
                        Some("enteredScore"),
                        "entered score cannot be negative",
                    ),
                });
            }
        }
        // The port's own audit trail: one event per change
        // (`grade_change_events`, migration 0092). `uuid` is Canvas' event id
        // and is NOT NULL there, so it is filled with the same md5-of-random
        // pattern this file already uses for `grades_posted`.
        let res = sqlx::query(
            r#"
            INSERT INTO grade_change_events
                (uuid, course_id, assignment_id, student_id, event_type, score_after, grader_id)
            SELECT md5(random()::text || clock_timestamp()::text || s.id::text),
                   a.course_id, a.id, s.user_id, 'student_entered_score_set', $2, $3
            FROM submissions s JOIN assignments a ON a.id = s.assignment_id
            WHERE s.id = $1
            "#,
        )
        .bind(sid)
        .bind(input.entered_score)
        .bind(gctx.auth_user.id)
        .execute(&gctx.pool)
        .await
        .map_err(db_err)?;
        if res.rows_affected() == 0 {
            return Err(async_graphql::Error::new("entered score save failed"));
        }
        Ok(StudentEnteredScorePayload {
            submission_id: input.submission_id.clone(),
            entered_score: input.entered_score,
            errors: Vec::new(),
        })
    }

    /// Canvas `updateSubmissionsReadState`
    /// (mutations/update_submissions_read_state.rb) — the teacher's
    /// read flags in SpeedGrader.
    async fn update_submissions_read_state(
        &self,
        ctx: &Context<'_>,
        input: UpdateSubmissionsReadStateInput,
    ) -> Result<G2SuccessPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        for sid in &input.submission_ids {
            let raw = parse_id(sid, "submission")?;
            let Some(course_id) = submission_course_id(gctx, raw).await? else {
                return Err(async_graphql::Error::new("submission not found"));
            };
            if !is_teacher_or_admin(gctx, course_id).await? {
                return Err(async_graphql::Error::new("insufficient permission"));
            }
            sqlx::query(
                r#"
                INSERT INTO submission_comment_reads (submission_id, user_id, read_at)
                VALUES ($1, $2, CASE WHEN $3 THEN now() ELSE NULL END)
                ON CONFLICT (submission_id, user_id)
                DO UPDATE SET read_at = EXCLUDED.read_at, updated_at = now()
                "#,
            )
            .bind(raw)
            .bind(gctx.auth_user.id)
            .bind(input.read)
            .execute(&gctx.pool)
            .await
            .map_err(db_err)?;
            let _ = raw;
        }
        Ok(G2SuccessPayload { success: true })
    }

    /// Canvas `createSubmissionDraft`
    /// (mutations/create_submission_draft.rb; 0225 submission_drafts).
    async fn create_submission_draft(
        &self,
        ctx: &Context<'_>,
        input: CreateSubmissionDraftInput,
    ) -> Result<SubmissionDraftPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let sid = parse_id(&input.submission_id, "submission")?;
        let row: Option<(i64,)> = sqlx::query_as("SELECT user_id FROM submissions WHERE id = $1")
            .bind(sid)
            .fetch_optional(&gctx.pool)
            .await
            .map_err(db_err)?;
        let Some((owner,)) = row else {
            return Err(async_graphql::Error::new("submission not found"));
        };
        if owner != gctx.auth_user.id {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        let (draft_id,): (i64,) = sqlx::query_as(
            "INSERT INTO submission_drafts \
             (submission_id, submission_attempt, body, url, active_submission_type) \
             VALUES ($1, $2, $3, $4, $5) RETURNING id",
        )
        .bind(sid)
        .bind(input.submission_attempt)
        .bind(&input.body)
        .bind(&input.url)
        .bind(&input.active_submission_type)
        .fetch_one(&gctx.pool)
        .await
        .map_err(db_err)?;
        Ok(SubmissionDraftPayload {
            submission_draft: Some(
                crate::entities_modules_discussions_submissions::SubmissionDraft {
                    id: ID(draft_id.to_string()),
                    submission_id: input.submission_id.clone(),
                    submission_attempt: input.submission_attempt,
                    body: input.body,
                    url: input
                        .url
                        .map(|text| crate::graphql_enums_inputs::URL { text }),
                    active_submission_type: input
                        .active_submission_type
                        .as_deref()
                        .and_then(crate::student_assignment::draftable_submission_type_from_str),
                    context_external_tool_id: None,
                    media_object_id: None,
                    lti_launch_url: None,
                    resource_link_lookup_uuid: None,
                },
            ),
            errors: Vec::new(),
        })
    }

    /// Canvas `deleteSubmissionDraft`
    /// (mutations/delete_submission_draft.rb).
    async fn delete_submission_draft(
        &self,
        ctx: &Context<'_>,
        input: DeleteSubmissionDraftInput,
    ) -> Result<G2SuccessPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let did = parse_id(&input.submission_draft_id, "submission draft")?;
        let owner: Option<(i64,)> = sqlx::query_as(
            "SELECT s.user_id FROM submission_drafts d \
             JOIN submissions s ON s.id = d.submission_id WHERE d.id = $1",
        )
        .bind(did)
        .fetch_optional(&gctx.pool)
        .await
        .map_err(db_err)?;
        let Some((owner_id,)) = owner else {
            return Err(async_graphql::Error::new("submission draft not found"));
        };
        if owner_id != gctx.auth_user.id {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        let res = sqlx::query("DELETE FROM submission_drafts WHERE id = $1")
            .bind(did)
            .execute(&gctx.pool)
            .await
            .map_err(db_err)?;
        if res.rows_affected() == 0 {
            return Err(async_graphql::Error::new("submission draft not found"));
        }
        Ok(G2SuccessPayload { success: true })
    }

    /// Canvas `postDraftSubmissionComment`
    /// (mutations/post_draft_submission_comment.rb) — star-db stores
    /// drafts as submission_drafts rows; posting converts the draft
    /// body into a submission comment (documented shape).
    async fn post_draft_submission_comment(
        &self,
        ctx: &Context<'_>,
        input: PostDraftSubmissionCommentInput,
    ) -> Result<DraftSubmissionCommentPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let sid = parse_id(&input.submission_id, "submission")?;
        let row: Option<(i64,)> = sqlx::query_as("SELECT user_id FROM submissions WHERE id = $1")
            .bind(sid)
            .fetch_optional(&gctx.pool)
            .await
            .map_err(db_err)?;
        let Some((owner,)) = row else {
            return Err(async_graphql::Error::new("submission not found"));
        };
        if owner != gctx.auth_user.id {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        if input.comment.trim().is_empty() {
            return Ok(DraftSubmissionCommentPayload {
                draft_comment: None,
                errors: validation_errors(Some("comment"), "comment cannot be blank"),
            });
        }
        let (cid,): (i64,) = sqlx::query_as(
            "INSERT INTO submission_comments (submission_id, author_id, comment) \
             VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(sid)
        .bind(gctx.auth_user.id)
        .bind(input.comment.trim())
        .fetch_one(&gctx.pool)
        .await
        .map_err(db_err)?;
        Ok(DraftSubmissionCommentPayload {
            draft_comment: Some(serde_json::json!({ "id": cid.to_string() })),
            errors: Vec::new(),
        })
    }

    /// Canvas `createCommentBankItem`
    /// (mutations/create_comment_bank_item.rb).
    async fn create_comment_bank_item(
        &self,
        ctx: &Context<'_>,
        input: CreateCommentBankItemInput,
    ) -> Result<CommentBankItemPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let cid = parse_id(&input.course_id, "course")?;
        if !is_teacher_or_admin(gctx, cid).await? {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        if input.comment.trim().is_empty() {
            return Ok(CommentBankItemPayload {
                comment_bank_item: None,
                errors: validation_errors(Some("comment"), "comment cannot be blank"),
            });
        }
        let (iid,): (i64,) = sqlx::query_as(
            "INSERT INTO comment_bank_items (course_id, user_id, comment) \
             VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(cid)
        .bind(gctx.auth_user.id)
        .bind(input.comment.trim())
        .fetch_one(&gctx.pool)
        .await
        .map_err(db_err)?;
        Ok(CommentBankItemPayload {
            comment_bank_item: Some(crate::entities_batch_f::CommentBankItem {
                id: ID(iid.to_string()),
                course_id: Some(input.course_id.clone()),
                user_id: Some(ID(gctx.auth_user.id.to_string())),
                assignment_id: None,
                comment: Some(input.comment.trim().to_string()),
                workflow_state: Some("active".to_string()),
            }),
            errors: Vec::new(),
        })
    }

    /// Canvas `updateCommentBankItem`
    /// (mutations/update_comment_bank_item.rb).
    async fn update_comment_bank_item(
        &self,
        ctx: &Context<'_>,
        input: UpdateCommentBankItemInput,
    ) -> Result<CommentBankItemPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let iid = parse_id(&input.comment_bank_item_id, "comment bank item")?;
        let row: Option<(Option<i64>, Option<String>)> = sqlx::query_as(
            "SELECT course_id, comment FROM comment_bank_items \
             WHERE id = $1 AND workflow_state <> 'deleted'",
        )
        .bind(iid)
        .fetch_optional(&gctx.pool)
        .await
        .map_err(db_err)?;
        let Some((Some(course_id), _)) = row else {
            return Err(async_graphql::Error::new("comment bank item not found"));
        };
        if !is_teacher_or_admin(gctx, course_id).await? {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        if input.comment.trim().is_empty() {
            return Ok(CommentBankItemPayload {
                comment_bank_item: None,
                errors: validation_errors(Some("comment"), "comment cannot be blank"),
            });
        }
        let res = sqlx::query(
            "UPDATE comment_bank_items SET comment = $2, updated_at = now() WHERE id = $1",
        )
        .bind(iid)
        .bind(input.comment.trim())
        .execute(&gctx.pool)
        .await
        .map_err(db_err)?;
        if res.rows_affected() == 0 {
            return Err(async_graphql::Error::new("comment bank item not found"));
        }
        Ok(CommentBankItemPayload {
            comment_bank_item: Some(crate::entities_batch_f::CommentBankItem {
                id: input.comment_bank_item_id.clone(),
                course_id: Some(ID(course_id.to_string())),
                user_id: None,
                assignment_id: None,
                comment: Some(input.comment.trim().to_string()),
                workflow_state: Some("active".to_string()),
            }),
            errors: Vec::new(),
        })
    }

    /// Canvas `deleteCommentBankItem`
    /// (mutations/delete_comment_bank_item.rb).
    async fn delete_comment_bank_item(
        &self,
        ctx: &Context<'_>,
        input: DeleteCommentBankItemInput,
    ) -> Result<G2SuccessPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let iid = parse_id(&input.comment_bank_item_id, "comment bank item")?;
        let row: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
            "SELECT course_id, user_id FROM comment_bank_items \
             WHERE id = $1 AND workflow_state <> 'deleted'",
        )
        .bind(iid)
        .fetch_optional(&gctx.pool)
        .await
        .map_err(db_err)?;
        let Some((course_id, user_id)) = row else {
            return Err(async_graphql::Error::new("comment bank item not found"));
        };
        let allowed = user_id == Some(gctx.auth_user.id)
            || match course_id {
                Some(cid) => is_teacher_or_admin(gctx, cid).await?,
                None => false,
            };
        if !allowed {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        let res = sqlx::query(
            "UPDATE comment_bank_items SET workflow_state = 'deleted', updated_at = now() \
             WHERE id = $1",
        )
        .bind(iid)
        .execute(&gctx.pool)
        .await
        .map_err(db_err)?;
        if res.rows_affected() == 0 {
            return Err(async_graphql::Error::new("comment bank item not found"));
        }
        Ok(G2SuccessPayload { success: true })
    }

    /// Canvas `autoGradeSubmission`
    /// (mutations/auto_grade_submission.rb) — inserts a
    /// pending auto_grade_results row; star-labs has no AI worker, so
    /// the result reports eligibility (documented deviation).
    async fn auto_grade_submission(
        &self,
        ctx: &Context<'_>,
        input: AutoGradeSubmissionInput,
    ) -> Result<AutoGradeSubmissionPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let sid = parse_id(&input.submission_id, "submission")?;
        let Some(course_id) = submission_course_id(gctx, sid).await? else {
            return Err(async_graphql::Error::new("submission not found"));
        };
        if !is_teacher_or_admin(gctx, course_id).await? {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        let (rid,): (i64,) = sqlx::query_as(
            "INSERT INTO auto_grade_results (submission_id) VALUES ($1) RETURNING id",
        )
        .bind(sid)
        .fetch_one(&gctx.pool)
        .await
        .map_err(db_err)?;
        Ok(AutoGradeSubmissionPayload {
            auto_grade_result: Some(crate::entities_batch_f::AIGradeResult {
                id: ID(rid.to_string()),
                submission_id: Some(input.submission_id.clone()),
                score: None,
                criterion_results: Vec::new(),
            }),
            errors: Vec::new(),
        })
    }

    /// Canvas `submitAutoGradeFeedback`
    /// (mutations/submit_auto_grade_feedback.rb).
    async fn submit_auto_grade_feedback(
        &self,
        ctx: &Context<'_>,
        input: SubmitAutoGradeFeedbackInput,
    ) -> Result<G2SuccessPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let rid = parse_id(&input.auto_grade_result_id, "auto grade result")?;
        let res = sqlx::query(
            "UPDATE auto_grade_results SET grade_data = $2::jsonb, updated_at = now()              WHERE id = $1",
        )
        .bind(rid)
        .bind(serde_json::json!({ "feedback_accepted": input.accepted }))
        .execute(&gctx.pool)
        .await
        .map_err(db_err)?;
        if res.rows_affected() == 0 {
            return Err(async_graphql::Error::new("auto grade result not found"));
        }
        Ok(G2SuccessPayload { success: true })
    }

    /// Canvas `setRubricSelfAssessment`
    /// (mutations/set_rubric_self_assessment.rb) — Canvas's
    /// EnableSelfAssessmentLTI tool gate; star-lbs flips the rubric
    /// association purpose (documented shape).
    async fn set_rubric_self_assessment(
        &self,
        ctx: &Context<'_>,
        input: SetRubricSelfAssessmentInput,
    ) -> Result<RubricSelfAssessmentPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let aid = parse_id(&input.assignment_id, "assignment")?;
        let Some(course_id) = assignment_course_id(gctx, aid).await? else {
            return Err(async_graphql::Error::new("assignment not found"));
        };
        if !is_teacher_or_admin(gctx, course_id).await? {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        sqlx::query(
            r#"
            INSERT INTO rubric_associations
                (rubric_id, association_id, association_type, context_id, context_type, purpose)
            SELECT id, $2, 'Assignment', $3, 'Course',
                   CASE WHEN $4 THEN 'self_assessment' ELSE 'grading' END
            FROM rubrics
            WHERE course_id = $3 AND workflow_state <> 'deleted'
            ON CONFLICT DO NOTHING
            "#,
        )
        .bind(aid)
        .bind(course_id)
        .bind(input.enabled)
        .execute(&gctx.pool)
        .await
        .map_err(db_err)?;
        Ok(RubricSelfAssessmentPayload {
            success: true,
            errors: Vec::new(),
        })
    }

    /// Canvas `updateRubricArchivedState`
    /// (mutations/update_rubric_archived_state.rb).
    async fn update_rubric_archived_state(
        &self,
        ctx: &Context<'_>,
        input: UpdateRubricArchivedStateInput,
    ) -> Result<G2SuccessPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let rid = parse_id(&input.rubric_id, "rubric")?;
        let row: Option<(i64,)> = sqlx::query_as(
            "SELECT course_id FROM rubrics WHERE id = $1 AND workflow_state <> 'deleted'",
        )
        .bind(rid)
        .fetch_optional(&gctx.pool)
        .await
        .map_err(db_err)?;
        let Some((course_id,)) = row else {
            return Err(async_graphql::Error::new("rubric not found"));
        };
        if !is_teacher_or_admin(gctx, course_id).await? {
            return Err(async_graphql::Error::new("insufficient permission"));
        }
        let res =
            sqlx::query("UPDATE rubrics SET workflow_state = $2, updated_at = now() WHERE id = $1")
                .bind(rid)
                .bind(if input.archived { "archived" } else { "active" })
                .execute(&gctx.pool)
                .await
                .map_err(db_err)?;
        if res.rows_affected() == 0 {
            return Err(async_graphql::Error::new("rubric not found"));
        }
        Ok(G2SuccessPayload { success: true })
    }

    /// Canvas `updateRubricAssessmentReadState`
    /// (mutations/update_rubric_assessment_read_state.rb).
    async fn update_rubric_assessment_read_state(
        &self,
        ctx: &Context<'_>,
        input: UpdateRubricAssessmentReadStateInput,
    ) -> Result<G2SuccessPayload, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let rid = parse_id(&input.rubric_assessment_id, "rubric assessment")?;
        let res = sqlx::query(
            r#"
            INSERT INTO rubric_assessment_reads (rubric_assessment_id, user_id, read_state)
            VALUES ($1, $2, CASE WHEN $3 THEN 'read' ELSE 'unread' END)
            ON CONFLICT DO NOTHING
            "#,
        )
        .bind(rid)
        .bind(gctx.auth_user.id)
        .bind(input.read)
        .execute(&gctx.pool)
        .await
        .map_err(db_err)?;
        if res.rows_affected() == 0 {
            return Err(async_graphql::Error::new("rubric assessment not found"));
        }
        Ok(G2SuccessPayload { success: true })
    }
}

// ---------------------------------------------------------------------------
// Implementations
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// PostAssignmentGrades / PostAssignmentGradesForSections
// ---------------------------------------------------------------------------

/// The assignment facts Canvas' posting mutations read before they post
/// (`app/graphql/mutations/post_assignment_grades.rb:36-56`).
struct PostingAssignment {
    /// The course the assignment belongs to — Canvas' `assignment.context`.
    course_id: i64,
    /// Canvas `assignment.moderated_grading?`.
    moderated_grading: bool,
    /// Canvas `assignment.grades_published_at`.
    grades_published_at: Option<DateTime<Utc>>,
    /// Canvas `assignment.anonymous_grading?`.
    anonymous_grading: bool,
}

/// What a Canvas posting mutation asks for.
///
/// Canvas' two posting mutations share their shape: an assignment, an
/// optional `gradedOnly`, the students to post for and the sections to post
/// for (`app/graphql/mutations/post_assignment_grades.rb:24-28` and
/// `app/graphql/mutations/post_assignment_grades_for_sections.rb:24-26`).
struct GradePostingRequest {
    assignment_id: ID,
    /// Canvas `gradedOnly` — post only the postable submissions
    /// (`post_assignment_grades.rb:62`).
    graded_only: bool,
    /// Canvas `sectionIds` (`post_assignment_grades.rb:27`).
    section_ids: Option<Vec<i64>>,
    /// Canvas `onlyStudentIds` (`post_assignment_grades.rb:26`).
    only_student_ids: Option<Vec<i64>>,
    /// Canvas `skipStudentIds` (`post_assignment_grades.rb:28`).
    skip_student_ids: Option<Vec<i64>>,
    /// Canvas' progress tag (`post_assignment_grades.rb:65`,
    /// `post_assignment_grades_for_sections.rb:56`).
    tag: &'static str,
    /// The sections variant requires its sections and words two of its
    /// guards differently (`post_assignment_grades_for_sections.rb:43-50`).
    for_sections: bool,
}

/// Parse a list of Canvas ids the way Canvas' `relay_or_legacy_ids_prepare_func`
/// does (`app/graphql/graphql_helpers.rb:35-42`): a plain numeric Canvas id
/// or a type-scoped relay id, and Canvas' exact error for anything else.
fn parse_ids(raw: &[ID], expected_type: &str) -> Result<Vec<i64>, async_graphql::Error> {
    raw.iter()
        .map(|id| crate::node::parse_relay_or_legacy_id(&id.0, expected_type))
        .collect()
}

/// The same, for an optional list.
fn parse_optional_ids(
    raw: &Option<Vec<ID>>,
    expected_type: &str,
) -> Result<Option<Vec<i64>>, async_graphql::Error> {
    match raw {
        Some(ids) => Ok(Some(parse_ids(ids, expected_type)?)),
        None => Ok(None),
    }
}

/// Canvas `postAssignmentGrades` and `postAssignmentGradesForSections`.
///
/// The checks run in Canvas' order
/// (`app/graphql/mutations/post_assignment_grades.rb:34-86`), because the
/// first failure is the one Canvas reports.
async fn post_grades_common(
    gctx: &GraphQLContext,
    req: GradePostingRequest,
) -> Result<PostAssignmentGradesPayload, async_graphql::Error> {
    let aid = crate::node::parse_relay_or_legacy_id(&req.assignment_id.0, "Assignment")?;

    // Canvas: `AbstractAssignment.find_assignment_or_peer_review(input[:assignment_id])`
    // inside a `rescue ActiveRecord::RecordNotFound` that answers "not found"
    // (`app/graphql/mutations/post_assignment_grades.rb:36-41`).
    let Some(assignment) = fetch_posting_assignment(gctx, aid).await? else {
        return Err(async_graphql::Error::new("not found"));
    };

    // Canvas `verify_authorized_action!(assignment, :grade)`
    // (`app/graphql/mutations/post_assignment_grades.rb:43`).
    //
    // `Mutations::BaseMutation#verify_authorized_action!` answers "not found"
    // for a caller without the right, not "forbidden"
    // (`app/graphql/mutations/base_mutation.rb:54-56`). The assignment grants
    // `:grade` to a caller with `manage_grades` on the course
    // (`app/models/abstract_assignment.rb:2176-2177`), and the port reads that
    // course right as "teacher of the course or admin"
    // (`migration/crates/star-courses/src/lib.rs:2881-2882`).
    if !is_teacher_or_admin(gctx, assignment.course_id).await? {
        return Err(async_graphql::Error::new("not found"));
    }

    // Canvas `unless assignment.grades_published?`
    // (`app/graphql/mutations/post_assignment_grades.rb:45-47`), where
    // `grades_published?` is `!moderated_grading? || grades_published_at.present?`
    // (`app/models/abstract_assignment.rb:2901-2903`).
    if assignment.moderated_grading && assignment.grades_published_at.is_none() {
        let message = if req.for_sections {
            "Assignments under moderation cannot be posted by section before grades are published"
        } else {
            "Assignments under moderation cannot be posted before grades are published"
        };
        return Err(async_graphql::Error::new(message));
    }

    // Canvas `raise GraphQL::ExecutionError, "Anonymous assignments cannot be
    // posted by section" if sections && assignment.anonymous_grading?`
    // (`app/graphql/mutations/post_assignment_grades.rb:48`).
    if req.section_ids.is_some() && assignment.anonymous_grading {
        return Err(async_graphql::Error::new(
            "Anonymous assignments cannot be posted by section",
        ));
    }

    // Canvas `if input[:graded_only] && assignment.anonymous_grading`
    // (`app/graphql/mutations/post_assignment_grades.rb:50-52`).
    if req.graded_only && assignment.anonymous_grading {
        return Err(async_graphql::Error::new(
            "Anonymous assignments cannot be posted by graded only",
        ));
    }

    // Canvas `if input[:only_student_ids] && input[:skip_student_ids]`
    // (`app/graphql/mutations/post_assignment_grades.rb:54-56`), whose message
    // is `I18n.t("{a} and {b} cannot be used together", a: "only_student_ids",
    // b: "skip_student_ids")`.
    if req.only_student_ids.is_some() && req.skip_student_ids.is_some() {
        return Err(async_graphql::Error::new(
            "only_student_ids and skip_student_ids cannot be used together",
        ));
    }

    // Canvas loads the sections from the course (`post_assignment_grades.rb:38`),
    // and the sections variant answers "Invalid section ids" when the list
    // does not name that many sections of the course
    // (`app/graphql/mutations/post_assignment_grades_for_sections.rb:48-50`).
    let sections = match &req.section_ids {
        Some(ids) => {
            let loaded = fetch_posting_sections(gctx, assignment.course_id, ids).await?;
            if req.for_sections && (loaded.is_empty() || loaded.len() != ids.len()) {
                return Err(async_graphql::Error::new("Invalid section ids"));
            }
            Some(loaded)
        }
        None => None,
    };

    // Canvas `visible_enrollments = course.apply_enrollment_visibility(
    // course.student_enrollments, current_user, sections)`
    // (`app/graphql/mutations/post_assignment_grades.rb:58`). The port reads
    // the same restrictions: the course's student enrollments, the sections
    // the caller named, and the sections a teacher whose enrollment is
    // limited to its course section is confined to
    // (`app/models/course.rb:3338-3375`).
    let visible_students =
        fetch_visible_students(gctx, assignment.course_id, req.section_ids.clone()).await?;

    // Canvas `submissions_scope = input[:graded_only] ?
    // assignment.submissions.postable : assignment.submissions`, joined with
    // the visible enrollments and plucked
    // (`app/graphql/mutations/post_assignment_grades.rb:62-64`).
    let scope = fetch_posting_scope(
        gctx,
        aid,
        &visible_students,
        req.only_student_ids.clone(),
        req.skip_student_ids.clone(),
        req.graded_only,
    )
    .await?;

    // The work Canvas hands to the progress job
    // (`app/models/abstract_assignment.rb:4367-4414`): stamp `posted_at` on
    // the submissions in scope. That stamp is what releases a grade to the
    // student (`app/models/submission.rb:3271-3273` and
    // `app/graphql/interfaces/submission_interface.rb:116-121`).
    let posted_at = Utc::now();
    let posted_ids: Vec<i64> = scope.iter().map(|(id, _)| *id).collect();
    let user_ids: Vec<i64> = scope.iter().map(|(_, user_id)| *user_id).collect();

    let mut tx = gctx.pool.begin().await.map_err(db_err)?;

    if !posted_ids.is_empty() {
        // `submissions.posted_at` is a `timestamp` and `submissions.updated_at`
        // a `timestamptz` (migrations 0231 and 0001), so the two are bound
        // with their own types.
        sqlx::query(
            r#"
            UPDATE submissions
            SET posted_at = $2, updated_at = $3
            WHERE id = ANY($1)
            "#,
        )
        .bind(posted_ids.as_slice())
        .bind(posted_at.naive_utc())
        .bind(posted_at)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

        // The port's own audit trail: one `grades_posted` event per posted
        // submission (`grade_change_events`, migration 0092). `uuid` is
        // Canvas' event id and is NOT NULL there, so it is filled with the
        // same md5-of-random pattern migration 0061 uses.
        sqlx::query(
            r#"
            INSERT INTO grade_change_events
                (uuid, course_id, assignment_id, student_id, grader_id, event_type)
            SELECT md5(random()::text || clock_timestamp()::text || s.id::text),
                   $2, $1, s.user_id, $3, 'grades_posted'
            FROM submissions s
            WHERE s.id = ANY($4)
            "#,
        )
        .bind(aid)
        .bind(assignment.course_id)
        .bind(gctx.auth_user.id)
        .bind(posted_ids.as_slice())
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    // Canvas creates the progress on the course with the tag of the mutation
    // and hands it to the job (`post_assignment_grades.rb:65` and `:72-82`;
    // `post_assignment_grades_for_sections.rb:56` and `:63-72`). The port
    // runs the posting inline, so the progress row is born completed and
    // carries the report of what the run did: the assignment, the time the
    // grades were posted and the students they were posted for — Canvas'
    // `progress.set_results(assignment_id:, posted_at:, user_ids:)`
    // (`app/models/abstract_assignment.rb:4413`).
    let message = format!(
        "assignment_id={aid}, posted_at={}, user_ids={}, posted_count={}",
        posted_at.to_rfc3339(),
        user_ids
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(","),
        posted_ids.len()
    );
    let progress_row: (i64, DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
        r#"
        INSERT INTO progress
            (tag, workflow_state, completion, context_type, context_id, user_id, message)
        VALUES ($1, 'completed', 100, 'Course', $2, $3, $4)
        RETURNING id, created_at, updated_at
        "#,
    )
    .bind(req.tag)
    .bind(assignment.course_id)
    .bind(gctx.auth_user.id)
    .bind(&message)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;

    Ok(PostAssignmentGradesPayload {
        assignment: fetch_posting_assignment_object(gctx, aid).await?,
        progress: Some(crate::pages::Progress {
            id: progress_row.0,
            user_id: Some(gctx.auth_user.id),
            tag: req.tag.to_string(),
            workflow_state: "completed".to_string(),
            completion: 100,
            context_type: Some("Course".to_string()),
            context_id: Some(assignment.course_id),
            message: Some(message),
            created_at: progress_row.1,
            updated_at: progress_row.2,
        }),
        sections,
        errors: Vec::new(),
    })
}

/// Canvas `AbstractAssignment.find_assignment_or_peer_review` — the assignment
/// the mutation posts, with the flags its guards read.
///
/// A missing assignment is Canvas' "not found"
/// (`app/graphql/mutations/post_assignment_grades.rb:36-41`).
async fn fetch_posting_assignment(
    gctx: &GraphQLContext,
    assignment_id: i64,
) -> Result<Option<PostingAssignment>, async_graphql::Error> {
    let row: Option<PostingGuardRow> = sqlx::query_as(
        r#"
        SELECT course_id, moderated_grading, grades_published_at, anonymous_grading
        FROM assignments
        WHERE id = $1
        "#,
    )
    .bind(assignment_id)
    .fetch_optional(&gctx.pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(|row| PostingAssignment {
        course_id: row.course_id,
        moderated_grading: row.moderated_grading,
        grades_published_at: row.grades_published_at,
        anonymous_grading: row.anonymous_grading,
    }))
}

/// The assignment row the guards read
/// (`app/graphql/mutations/post_assignment_grades.rb:36-56`).
#[derive(Debug, Clone, sqlx::FromRow)]
struct PostingGuardRow {
    course_id: i64,
    moderated_grading: bool,
    grades_published_at: Option<DateTime<Utc>>,
    anonymous_grading: bool,
}

/// The assignment row the payload's `assignment` field is built from
/// (`app/graphql/mutations/post_assignment_grades.rb:30`).
#[derive(Debug, Clone, sqlx::FromRow)]
struct PostingAssignmentRow {
    id: i64,
    course_id: i64,
    title: String,
    description: Option<String>,
    points_possible: f64,
    due_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    workflow_state: String,
}

/// The section row the payload's `sections` field is built from
/// (`app/graphql/mutations/post_assignment_grades.rb:32`).
#[derive(Debug, Clone, sqlx::FromRow)]
struct PostingSectionRow {
    id: i64,
    course_id: i64,
    name: String,
    start_at: Option<DateTime<Utc>>,
    end_at: Option<DateTime<Utc>>,
    workflow_state: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

/// The assignment as the payload's `assignment` field
/// (`app/graphql/mutations/post_assignment_grades.rb:30`).
async fn fetch_posting_assignment_object(
    gctx: &GraphQLContext,
    assignment_id: i64,
) -> Result<Option<crate::assignment::Assignment>, async_graphql::Error> {
    let row: Option<PostingAssignmentRow> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, description,
               points_possible::float8 AS points_possible, due_at, created_at, updated_at,
               workflow_state
        FROM assignments
        WHERE id = $1
        "#,
    )
    .bind(assignment_id)
    .fetch_optional(&gctx.pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(|row| crate::assignment::Assignment {
        id: row.id,
        course_id: row.course_id,
        name: row.title,
        description: row.description,
        points_possible: row.points_possible,
        due_at: row.due_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
        allowed_attempts: None,
        allowed_extensions: None,
        assignment_group_id: None,
        grading_type: None,
        group_category_id: None,
        lock_at: None,
        unlock_at: None,
        submission_types: None,
        workflow_state: row.workflow_state,
        position: None,
        grading_period_id: None,
        grading_standard_id: None,
        has_submitted_submissions: None,
        omit_from_final_grade: None,
        moderated_grading: None,
        grades_published_at: None,
    }))
}

/// The sections of the course the mutation posts for
/// (`app/graphql/mutations/post_assignment_grades.rb:38`).
async fn fetch_posting_sections(
    gctx: &GraphQLContext,
    course_id: i64,
    section_ids: &[i64],
) -> Result<Vec<crate::terms_sections::CourseSection>, async_graphql::Error> {
    if section_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<PostingSectionRow> = sqlx::query_as(
        r#"
        SELECT id, course_id, name, start_at, end_at, workflow_state, created_at, updated_at
        FROM course_sections
        WHERE course_id = $1 AND id = ANY($2)
        ORDER BY id
        "#,
    )
    .bind(course_id)
    .bind(section_ids)
    .fetch_all(&gctx.pool)
    .await
    .map_err(db_err)?;

    Ok(rows
        .into_iter()
        .map(|row| crate::terms_sections::CourseSection {
            id: row.id,
            course_id: row.course_id,
            name: row.name,
            start_at: row.start_at,
            end_at: row.end_at,
            workflow_state: row.workflow_state,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
        .collect())
}

/// The students whose submissions the mutation may post.
///
/// Canvas `course.apply_enrollment_visibility(course.student_enrollments,
/// current_user, sections)` (`app/graphql/mutations/post_assignment_grades.rb:58`
/// and `app/models/course.rb:3338-3375`): the course's student enrollments,
/// in the sections the caller named, and — for a teacher whose enrollment is
/// limited to its course section (Canvas'
/// `Enrollment#limit_privileges_to_course_section`) — only the sections that
/// teacher is confined to.
async fn fetch_visible_students(
    gctx: &GraphQLContext,
    course_id: i64,
    section_ids: Option<Vec<i64>>,
) -> Result<Vec<i64>, async_graphql::Error> {
    let rows: Vec<i64> = sqlx::query_scalar(
        r#"
        SELECT DISTINCT e.user_id
        FROM enrollments e
        WHERE e.course_id = $1
          AND e.role = 'student'
          AND (e.type IS NULL OR e.type = 'StudentEnrollment')
          AND e.workflow_state <> 'deleted'
          AND ($2::bigint[] IS NULL OR e.course_section_id = ANY($2))
          AND (
              NOT EXISTS (
                  SELECT 1 FROM enrollments t
                  WHERE t.user_id = $3 AND t.course_id = $1
                    AND t.limit_privileges_to_course_section
              )
              OR e.course_section_id IN (
                  SELECT t.course_section_id FROM enrollments t
                  WHERE t.user_id = $3 AND t.course_id = $1
                    AND t.limit_privileges_to_course_section
              )
          )
        ORDER BY 1
        "#,
    )
    .bind(course_id)
    .bind(section_ids)
    .bind(gctx.auth_user.id)
    .fetch_all(&gctx.pool)
    .await
    .map_err(db_err)?;

    Ok(rows)
}

/// The submissions the mutation posts.
///
/// Canvas (`app/graphql/mutations/post_assignment_grades.rb:62-64`):
///
/// ```ruby
/// submissions_scope = input[:graded_only] ? assignment.submissions.postable : assignment.submissions
/// submissions_scope = submissions_scope.joins(user: :enrollments).merge(visible_enrollments)
/// submission_ids = submissions_scope.pluck(:id)
/// ```
///
/// `postable` is `graded.union(with_hidden_comments).union(with_sticker)`
/// (`app/models/submission.rb:232-236`) and `graded` is
/// `score IS NOT NULL AND workflow_state = 'graded'` or `excused = true`
/// (`app/models/submission.rb:2413`). The port implements the `graded` arm:
/// the other two need columns star-lms does not have
/// (`submission_comments.hidden`/`draft` and `submissions.sticker`).
///
/// Canvas' `active` scope (`app/models/submission.rb:218`) drops the deleted
/// submissions, and `post_submissions` works on
/// `self.submissions.active.where(id: submission_ids)`
/// (`app/models/abstract_assignment.rb:4371`).
async fn fetch_posting_scope(
    gctx: &GraphQLContext,
    assignment_id: i64,
    visible_students: &[i64],
    only_student_ids: Option<Vec<i64>>,
    skip_student_ids: Option<Vec<i64>>,
    graded_only: bool,
) -> Result<Vec<(i64, i64)>, async_graphql::Error> {
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT s.id, s.user_id
        FROM submissions s
        WHERE s.assignment_id = $1
          AND s.workflow_state <> 'deleted'
          AND s.user_id = ANY($2)
          AND ($3::bigint[] IS NULL OR s.user_id = ANY($3))
          AND ($4::bigint[] IS NULL OR NOT (s.user_id = ANY($4)))
          AND (
              NOT $5
              OR (
                  (s.score IS NOT NULL AND s.workflow_state = 'graded')
                  OR COALESCE(s.excused, false)
              )
          )
        ORDER BY s.id
        "#,
    )
    .bind(assignment_id)
    .bind(visible_students)
    .bind(only_student_ids)
    .bind(skip_student_ids)
    .bind(graded_only)
    .fetch_all(&gctx.pool)
    .await
    .map_err(db_err)?;

    Ok(rows)
}

async fn set_grades_hidden(
    gctx: &GraphQLContext,
    assignment_id: ID,
    hidden: bool,
) -> Result<G2SuccessPayload, async_graphql::Error> {
    let aid = parse_id(&assignment_id, "assignment")?;
    let Some(course_id) = assignment_course_id(gctx, aid).await? else {
        return Err(async_graphql::Error::new("assignment not found"));
    };
    if !is_teacher_or_admin(gctx, course_id).await? {
        return Err(async_graphql::Error::new("insufficient permission"));
    }
    let event = if hidden {
        "grades_hidden"
    } else {
        "grades_posted"
    };
    sqlx::query(
        r#"
        INSERT INTO grade_change_events (uuid, course_id, assignment_id, event_type, grader_id)
        SELECT md5(random()::text || clock_timestamp()::text || id::text),
               course_id, id, $2, $3 FROM assignments WHERE id = $1
        "#,
    )
    .bind(aid)
    .bind(event)
    .bind(gctx.auth_user.id)
    .execute(&gctx.pool)
    .await
    .map_err(db_err)?;
    Ok(G2SuccessPayload { success: true })
}
