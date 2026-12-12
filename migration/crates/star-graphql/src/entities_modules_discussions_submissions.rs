//! Batch E part 1: entity object types backed by existing tables —
//! module, discussion, and submission families (GraphQL parity gap
//! completion).
//!
//! Each type mirrors the Canvas subset that the backing table can
//! honestly produce; doc comments cite the Canvas type file and note
//! deviations. Field-level authorization follows the REST handlers'
//! model: course visibility via the existing course gate, self-scoped
//! data via the caller check, teacher/admin writes via the enrollment
//! check reused from the mutation batches.

use async_graphql::{ComplexObject, Context, Object, SimpleObject, ID};
use chrono::{DateTime, Utc};

use crate::{
    db_err, external_tools::ExternalTool, files::File, graphql_enums_inputs as leaf,
    graphql_enums_inputs::URL, outcomes_media::MediaObject, GraphQLContext, User,
};

// ---------------------------------------------------------------------------
// Module family (0001 modules, 0002 module_items, 0039 completions)
// ---------------------------------------------------------------------------

/// Canvas `ModuleCompletionRequirement` (module_item_type.rb): the
/// requirement type + minimum score. Backed by module_items columns
/// where present; star-lms stores completion via module_item_completions
/// (0039), and requirement metadata rides on the item row (documented
/// subset: min_score resolves from the item's rule JSON when present).
#[derive(Debug, Clone, SimpleObject)]
pub struct ModuleCompletionRequirement {
    pub r#type: leaf::Requirement,
    pub min_score: Option<f64>,
}

// NOTE: the `Module`, `ModuleItem`, `ModulePrerequisite` and
// `ModuleItemMasterCourseRestriction` objects live in `modules.rs` — they
// are the only ones in the schema (they answer `Query.moduleItem`,
// `Course.modulesConnection` and the `Node` interface), and they carry the
// Canvas field names.

#[derive(Debug, Clone, sqlx::FromRow)]
struct StreamItemRow {
    id: i64,
    item_type: Option<String>,
    title: Option<String>,
    context_code: Option<String>,
    created_at: Option<DateTime<Utc>>,
}

/// Canvas `ModuleProgression` / `ModuleProgressionStatistics` /
/// `ModuleStatistics` (module_progression_type.rb) — per-user progress
/// through a module. Backed by 0039 module_item_completions.
#[derive(Debug, Clone, SimpleObject)]
pub struct ModuleProgression {
    pub module_id: ID,
    pub user_id: ID,
    pub completed_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
}

/// Canvas `ModuleProgressionStatistics` (subset: counts of items
/// done/todo).
#[derive(Debug, Clone, SimpleObject)]
pub struct ModuleProgressionStatistics {
    pub module_id: ID,
    pub completed: i32,
    pub in_progress: i32,
    pub locked: i32,
    pub unstarted: i32,
}

/// Canvas `ModuleStatistics`.
#[derive(Debug, Clone, SimpleObject)]
pub struct ModuleStatistics {
    pub module_id: ID,
    pub progression_statistics: ModuleProgressionStatistics,
}

/// Canvas `ModuleExternalTool` (module_external_tool_type.rb) — an LTI
/// item inside a module. star-lbs module_items carry item_type
/// 'ExternalTool' with the tool id in item_id; the resolved URL comes
/// from external_tools (0085).
#[derive(Debug, Clone, SimpleObject)]
pub struct ModuleExternalTool {
    pub id: ID,
    pub url: Option<String>,
    pub new_tab: Option<bool>,
}

// ---------------------------------------------------------------------------
// Discussion family (0017 + 0224 participant tables)
// ---------------------------------------------------------------------------

/// Canvas `DiscussionPermissions` (discussion_topic_type.rb).
#[derive(Debug, Clone, SimpleObject)]
pub struct DiscussionPermissions {
    pub attach: bool,
    pub reply: bool,
    pub read: bool,
    pub manage: bool,
    pub update: bool,
    pub delete: bool,
    pub rate: bool,
    pub moderate: bool,
    pub pin: bool,
    pub subscribe: bool,
}

/// Canvas `DiscussionEntryCounts` (discussion_topic_type.rb): counts
/// surfaced by Canvas from the topic's entries.
#[derive(Debug, Clone, SimpleObject)]
pub struct DiscussionEntryCounts {
    pub unread_count: i32,
    pub replies_count: i32,
}

/// Canvas `DiscussionParticipant` (discussion_participant_type.rb) — a
/// user's participation row on a topic (0224
/// discussion_topic_participants).
#[derive(Debug, Clone, SimpleObject)]
pub struct DiscussionParticipant {
    pub id: ID,
    pub user_id: ID,
    pub discussion_topic_id: ID,
    pub unread_entry_count: Option<i32>,
    pub subscribed: Option<bool>,
    pub sort_order: Option<String>,
    pub preferred_language: Option<String>,
}

/// Canvas `EntryParticipant` (discussion_entry_participant_type.rb) — a
/// user's per-entry row (0224 discussion_entry_participants).
#[derive(Debug, Clone, SimpleObject)]
pub struct EntryParticipant {
    pub id: ID,
    pub user_id: ID,
    pub discussion_entry_id: ID,
    pub read: Option<bool>,
    pub forced_read_state: Option<bool>,
    pub rating: Option<i32>,
    pub report_type: Option<String>,
}

/// Canvas `DiscussionEntryPermissions` (discussion_entry_type.rb).
#[derive(Debug, Clone, SimpleObject)]
pub struct DiscussionEntryPermissions {
    pub delete: bool,
    pub reply: bool,
    pub update: bool,
    pub read: bool,
    pub rate: bool,
}

/// Canvas `DiscussionEntryReportTypeCounts` — report counts per entry
/// (0230 discussion_entry_reports).
#[derive(Debug, Clone, SimpleObject)]
pub struct DiscussionEntryReportTypeCounts {
    pub discussion_entry_id: ID,
    pub unread: i32,
    pub resolved: i32,
}

/// Canvas `DiscussionEntryVersion` (0224 discussion_entry_versions) —
/// an edit snapshot of an entry.
#[derive(Debug, Clone, SimpleObject)]
pub struct DiscussionEntryVersion {
    pub id: ID,
    pub discussion_entry_id: ID,
    pub version: i32,
    pub message: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------------------
// Submission family (0001 submissions + 0026 comments + 0108 moderation)
// ---------------------------------------------------------------------------

// NOTE: the `SubmissionComment` object lives in `root_types.rs` — it is the
// only one in the schema (it answers `Query.submission`).

/// Canvas `SubmissionDraft` (submission_draft_type.rb, subset backed by
/// 0225 submission_drafts).
///
/// Canvas declares it in `schema.graphql` as
/// `type SubmissionDraft implements LegacyIDInterface`. The fields the
/// frontend's `SubmissionDraft` fragment asks for are resolved on the
/// [`ComplexObject`] impl below, because they need the database.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct SubmissionDraft {
    /// Canvas `SubmissionDraft._id` — the legacy canvas id.
    #[graphql(name = "_id")]
    pub id: ID,
    /// Canvas `SubmissionDraft.submissionId`.
    pub submission_id: ID,
    /// Canvas `SubmissionDraft.submissionAttempt`.
    pub submission_attempt: Option<i32>,
    /// Canvas `SubmissionDraft.body` — the text the student typed. The
    /// GraphQL field is the `body` method on the [`ComplexObject`] impl,
    /// which carries Canvas' `rewriteUrls` argument.
    #[graphql(skip)]
    pub body: Option<String>,
    /// Canvas `SubmissionDraft.url`.
    pub url: Option<URL>,
    /// Canvas `SubmissionDraft.activeSubmissionType`.
    pub active_submission_type: Option<leaf::DraftableSubmissionType>,
    /// 0225 `submission_drafts.context_external_tool_id` — the LTI tool the
    /// draft was started with.
    pub context_external_tool_id: Option<i64>,
    /// 0225 `submission_drafts.media_object_id`.
    pub media_object_id: Option<String>,
    /// 0225 `submission_drafts.lti_launch_url`. The GraphQL field is the
    /// `lti_launch_url` method on the [`ComplexObject`] impl, which renders
    /// the url the way Canvas does.
    #[graphql(skip)]
    pub lti_launch_url: Option<String>,
    /// 0225 `submission_drafts.resource_link_lookup_uuid`. The GraphQL field
    /// is the `resource_link_lookup_uuid` method on the [`ComplexObject`]
    /// impl.
    #[graphql(skip)]
    pub resource_link_lookup_uuid: Option<String>,
}

impl SubmissionDraft {
    /// The numeric draft id, or a GraphQL error when the id is not one.
    fn id_num(&self) -> Result<i64, async_graphql::Error> {
        self.id
            .0
            .parse()
            .map_err(|_| async_graphql::Error::new("invalid submission draft id"))
    }

    /// The numeric submission id, or a GraphQL error when the id is not one.
    fn submission_id_num(&self) -> Result<i64, async_graphql::Error> {
        self.submission_id
            .0
            .parse()
            .map_err(|_| async_graphql::Error::new("invalid submission id"))
    }

    /// The assignment the draft's submission belongs to.
    async fn assignment_id(&self, pool: &sqlx::PgPool) -> Result<i64, async_graphql::Error> {
        let submission_id = self.submission_id_num()?;
        let row: Option<(i64,)> =
            sqlx::query_as("SELECT assignment_id FROM submissions WHERE id = $1")
                .bind(submission_id)
                .fetch_optional(pool)
                .await
                .map_err(db_err)?;
        row.map(|r| r.0)
            .ok_or_else(|| async_graphql::Error::new("submission not found"))
    }
}

/// The files one draft carries (0225 submission_draft_attachments).
async fn fetch_draft_attachments(
    pool: &sqlx::PgPool,
    submission_draft_id: i64,
) -> Result<Vec<File>, async_graphql::Error> {
    let rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        SELECT attachment_id
        FROM submission_draft_attachments
        WHERE submission_draft_id = $1
        ORDER BY attachment_id
        "#,
    )
    .bind(submission_draft_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let ids: Vec<i64> = rows.into_iter().map(|row| row.0).collect();
    crate::student_assignment::fetch_attachment_files(pool, &ids).await
}

#[ComplexObject]
impl SubmissionDraft {
    /// Canvas `SubmissionDraft.body(rewriteUrls: Boolean): String`
    /// (`app/graphql/types/submission_draft_type.rb:38`).
    ///
    /// Canvas runs the body through `GraphQLHelpers::UserContent.process`
    /// with `rewrite_api_urls: rewrite_urls`, which rewrites the api urls
    /// inside the body text. The port stores the body as typed and has no
    /// content-processing pass, so it answers the stored body either way.
    async fn body(&self, _ctx: &Context<'_>, rewrite_urls: Option<bool>) -> Option<String> {
        let _rewrite_urls = rewrite_urls.unwrap_or(true);
        self.body.clone()
    }

    /// Canvas `SubmissionDraft.attachments: [File!]` — the files the draft
    /// carries (0225 submission_draft_attachments).
    async fn attachments(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<Option<File>>>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let rows = fetch_draft_attachments(&gctx.pool, self.id_num()?).await?;
        Ok(Some(rows.into_iter().map(Some).collect()))
    }

    /// Canvas `SubmissionDraft.externalTool: ExternalTool` — the LTI tool the
    /// draft was started with (0225 submission_drafts.context_external_tool_id).
    async fn external_tool(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<ExternalTool>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(tool_id) = self.context_external_tool_id else {
            return Ok(None);
        };
        crate::external_tools::fetch_external_tool(&gctx.pool, tool_id).await
    }

    /// Canvas `SubmissionDraft.ltiLaunchUrl: URL`
    /// (0225 submission_drafts.lti_launch_url).
    async fn lti_launch_url(&self, _ctx: &Context<'_>) -> Option<URL> {
        self.lti_launch_url.clone().map(|text| URL { text })
    }

    /// Canvas `SubmissionDraft.mediaObject: MediaObject`
    /// (0225 submission_drafts.media_object_id).
    async fn media_object(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<MediaObject>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(media_id) = self.media_object_id.as_deref() else {
            return Ok(None);
        };
        crate::outcomes_media::fetch_media_object_for_caller(&gctx.pool, gctx, media_id).await
    }

    /// Canvas `SubmissionDraft.resourceLinkLookupUuid: String`
    /// (0225 submission_drafts.resource_link_lookup_uuid).
    async fn resource_link_lookup_uuid(&self, _ctx: &Context<'_>) -> Option<String> {
        self.resource_link_lookup_uuid.clone()
    }

    /// Canvas `SubmissionDraft.meetsMediaRecordingCriteria: Boolean!`
    /// (`app/models/submission_draft.rb:81-83`): the draft names a media
    /// object.
    async fn meets_media_recording_criteria(&self, _ctx: &Context<'_>) -> bool {
        self.media_object_id.is_some()
    }

    /// Canvas `SubmissionDraft.meetsTextEntryCriteria: Boolean!`
    /// (`app/models/submission_draft.rb:85-87`): the draft has a body.
    async fn meets_text_entry_criteria(&self, _ctx: &Context<'_>) -> bool {
        self.body
            .as_deref()
            .is_some_and(|body| !body.trim().is_empty())
    }

    /// Canvas `SubmissionDraft.meetsUploadCriteria: Boolean!`
    /// (`app/models/submission_draft.rb:89-91`): the draft has attachments.
    async fn meets_upload_criteria(&self, ctx: &Context<'_>) -> Result<bool, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM submission_draft_attachments WHERE submission_draft_id = $1",
        )
        .bind(self.id_num()?)
        .fetch_one(&gctx.pool)
        .await
        .map_err(db_err)?;
        Ok(count.0 > 0)
    }

    /// Canvas `SubmissionDraft.meetsUrlCriteria: Boolean!`
    /// (`app/models/submission_draft.rb:93-102`): the draft carries a url.
    async fn meets_url_criteria(&self, _ctx: &Context<'_>) -> bool {
        self.url.is_some()
    }

    /// Canvas `SubmissionDraft.meetsBasicLtiLaunchCriteria: Boolean!`
    /// (`app/models/submission_draft.rb:108-118`): the draft carries an LTI
    /// launch url.
    async fn meets_basic_lti_launch_criteria(&self, _ctx: &Context<'_>) -> bool {
        self.lti_launch_url.is_some()
    }

    /// Canvas `SubmissionDraft.meetsStudentAnnotationCriteria: Boolean!`
    /// (`app/models/submission_draft.rb:104-106`): the draft belongs to a
    /// student annotation. star-lms' `submission_drafts` table has no
    /// annotation column, so the port answers false.
    async fn meets_student_annotation_criteria(&self, _ctx: &Context<'_>) -> bool {
        false
    }

    /// Canvas `SubmissionDraft.meetsAssignmentCriteria: Boolean!`
    /// (`app/models/submission_draft.rb:120-136`): the draft satisfies one of
    /// the assignment's submission types.
    async fn meets_assignment_criteria(
        &self,
        ctx: &Context<'_>,
    ) -> Result<bool, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let assignment_id = self.assignment_id(&gctx.pool).await?;
        let types =
            crate::assignment::fetch_assignment_submission_types(&gctx.pool, assignment_id).await?;
        for submission_type in types {
            let met = match submission_type.as_str() {
                "media_recording" => self.meets_media_recording_criteria(ctx).await?,
                "online_text_entry" => self.meets_text_entry_criteria(ctx).await?,
                "online_upload" => self.meets_upload_criteria(ctx).await?,
                "online_url" => self.meets_url_criteria(ctx).await?,
                "basic_lti_launch" => self.meets_basic_lti_launch_criteria(ctx).await?,
                "student_annotation" => self.meets_student_annotation_criteria(ctx).await?,
                _ => false,
            };
            if met {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Canvas `SubmissionHistory` — the per-attempt snapshots (0230
/// submission_histories).
#[derive(Debug, Clone, SimpleObject)]
pub struct SubmissionHistory {
    pub id: ID,
    pub submission_id: ID,
    pub attempt: i32,
    pub body: Option<String>,
    pub score: Option<f64>,
    pub submitted_at: Option<DateTime<Utc>>,
}

/// Canvas `SubmissionStatistics` (submission_statistics_type.rb).
#[derive(Debug, Clone, SimpleObject)]
pub struct SubmissionStatistics {
    pub mean: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub count: i32,
}

// NOTE: the `Grades`, `GradesConnection`, `GradesEdge` and
// `GradesEnrollmentFilter` types live in `root_types.rs` — they are the only
// ones in the schema (they answer `AssignmentGroup.gradesConnection`).

/// Canvas `GradeState`-carrying `GraderIdentity` (grader_identity_type.rb)
/// — who graded, with anonymity masking. Canvas masks names for
/// anonymous/moderated grading; star-lms surfaces the id + optional name
/// (documented subset).
#[derive(Debug, Clone, SimpleObject)]
pub struct GraderIdentity {
    pub grader_id: ID,
    pub anonymous_grader_id: Option<String>,
}

/// Canvas `ProvisionalGrade` (provisional_grade_type.rb; 0108).
#[derive(Debug, Clone, SimpleObject)]
pub struct ProvisionalGrade {
    pub id: ID,
    pub submission_id: ID,
    pub scorer_id: ID,
    pub score: Option<f64>,
    pub grade: Option<String>,
    pub graded_at: Option<DateTime<Utc>>,
    pub r#final: bool,
}

/// Canvas `ModeratedGrading` (moderated_grading_type.rb) — the
/// assignment's moderation config + grader identities (0108 selections
/// and moderation_graders).
#[derive(Debug, Clone, SimpleObject)]
pub struct ModeratedGrading {
    pub assignment_id: ID,
    pub grader_identities: Vec<GraderIdentity>,
}

/// Canvas `AssessmentRequest` (assessment_request_type.rb; 0104
/// assessment_requests — Canvas's peer review assignment rows).
///
/// Canvas declares the type in `schema.graphql` as
/// `type AssessmentRequest implements LegacyIDInterface & Timestamped`.
#[derive(Debug, Clone, SimpleObject)]
pub struct AssessmentRequest {
    /// Canvas `AssessmentRequest._id` — the legacy canvas id.
    #[graphql(name = "_id")]
    pub id: ID,
    /// Canvas `AssessmentRequest.user` — the assessor.
    pub user: User,
    /// Canvas `AssessmentRequest.anonymizedUser` — the student whose
    /// submission is under review. Canvas answers null when the assignment
    /// runs anonymous peer reviews; star-lms has no
    /// `assignments.anonymous_peer_reviews` column, so the port always
    /// answers the student.
    pub anonymized_user: Option<User>,
    /// Canvas `AssessmentRequest.anonymousId` — the submission's anonymous
    /// id, which Canvas only answers for anonymous peer reviews. The port
    /// has no anonymous-peer-review column, so it answers null.
    pub anonymous_id: Option<String>,
    /// Canvas `AssessmentRequest.assetId` — the reviewed submission.
    pub asset_id: String,
    /// Canvas `AssessmentRequest.assetSubmissionType` — the reviewed
    /// submission's submission type.
    pub asset_submission_type: Option<String>,
    /// Canvas `AssessmentRequest.workflowState`.
    pub workflow_state: String,
}

/// Canvas `PeerReviewDates` (peer_review_dates_type.rb) — the review
/// window pulled from the assignment.
#[derive(Debug, Clone, SimpleObject)]
pub struct PeerReviewDates {
    pub due_at: Option<DateTime<Utc>>,
}

// NOTE: the `PeerReviewSubAssignment` object lives in `root_types.rs` — it
// is the only one in the schema (it answers `Query.peerReviewSubAssignment`).

/// Canvas `PeerReviews` (peer_reviews_type.rb) — the reviewer pairing
/// for an assignment (0230 peer_reviews).
#[derive(Debug, Clone, SimpleObject)]
pub struct PeerReviews {
    pub id: ID,
    pub assignment_id: ID,
    pub user_id: ID,
    pub assessor_id: ID,
    pub workflow_state: Option<String>,
    pub status: Option<leaf::PeerReviewStatus>,
}

/// Canvas `PostPolicy` (post_policy_type.rb; 0225 post_policies).
#[derive(Debug, Clone, SimpleObject)]
pub struct PostPolicy {
    pub id: ID,
    pub course_id: Option<ID>,
    pub assignment_id: Option<ID>,
    pub post_manually: bool,
}

/// Canvas `ScheduledPost` (scheduled_post_type.rb; 0225 scheduled_posts).
#[derive(Debug, Clone, SimpleObject)]
pub struct ScheduledPost {
    pub id: ID,
    pub assignment_id: Option<ID>,
    pub post_grades_at: Option<DateTime<Utc>>,
    pub post_grades_ran_at: Option<DateTime<Utc>>,
}

/// Canvas `AssignmentScoreStatistic` (assignment_score_statistic_type.rb)
/// — computed from submissions (mean/min/max + count).
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct AssignmentScoreStatistic {
    pub assignment_id: ID,
    pub mean: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub count: i32,
}

/// Canvas `AssignmentOverride` (assignment_override_type.rb; 0038).
#[derive(Debug, Clone, SimpleObject)]
pub struct AssignmentOverride {
    pub id: ID,
    pub assignment_id: ID,
    pub title: Option<String>,
    pub due_at: Option<DateTime<Utc>>,
    pub unlock_at: Option<DateTime<Utc>>,
    pub lock_at: Option<DateTime<Utc>>,
    pub course_section_id: Option<ID>,
}

/// Canvas `AssignmentOverrideSet` — Canvas groups overrides per
/// student; star-lbs carries the flat 0038 shape, so the set resolves
/// to the student's rows (documented subset).
#[derive(Debug, Clone, SimpleObject)]
pub struct AssignmentOverrideSet {
    pub assignment_id: ID,
    pub overrides: Vec<AssignmentOverride>,
}

/// Canvas `AssignedStudentsFilter` — filter input on override targets.
#[derive(Debug, Clone, async_graphql::InputObject)]
pub struct AssignedStudentsFilter {
    pub section_ids: Option<Vec<ID>>,
    pub student_ids: Option<Vec<ID>>,
}

/// Canvas `Checkpoint` (checkpoint_type.rb; 0230 checkpoints).
#[derive(Debug, Clone, SimpleObject)]
pub struct Checkpoint {
    pub id: ID,
    pub assignment_id: ID,
    pub checkpoint_label: String,
    pub points_possible: Option<f64>,
    pub position: i32,
}

/// Canvas `SubAssignmentSubmission` — a submission tied to a
/// sub-assignment (submissions rows referenced from 0230 sub_assignments;
/// documented subset: resolved via the parent assignment's submissions).
#[derive(Debug, Clone, SimpleObject)]
pub struct SubAssignmentSubmission {
    pub id: ID,
    pub sub_assignment_id: ID,
    pub user_id: ID,
    pub score: Option<f64>,
}

/// Canvas `RubricAssessmentRating` — one criterion's rating inside a
/// RubricAssessment (data JSONB on 0023 rubric_assessments).
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct RubricAssessmentRating {
    pub criterion_id: String,
    pub points: Option<f64>,
    pub rating_id: Option<String>,
}

// NOTE: the `RubricAssociation` object lives in `root_types.rs` — it is the
// only one in the schema (it answers `Rubric.rubricAssociationForContext`).

/// Canvas `AssignmentRubricAssessment` — a rubric assessment scoped to
/// an assignment (0023 with course/association context).
#[derive(Debug, Clone, SimpleObject)]
pub struct AssignmentRubricAssessment {
    pub id: ID,
    pub rubric_id: ID,
    pub submission_id: ID,
    pub assessor_id: Option<ID>,
    pub score: Option<f64>,
    pub assessment_type: Option<leaf::AssessmentType>,
}

/// Canvas `AnonymousUser` / `AnonymousStudentIdentity` (anonymous_user_type.rb)
/// — the identity shape shown for anonymous submissions. star-db has no
/// anonymous-id mapping table; ids resolve through the submission's user
/// with the name masked (documented deviation).
#[derive(Debug, Clone, SimpleObject)]
pub struct AnonymousStudentIdentity {
    pub id: ID,
    pub anonymous_id: Option<String>,
}

/// Canvas `AnonymousUser`.
#[derive(Debug, Clone, SimpleObject)]
pub struct AnonymousUser {
    pub id: ID,
    pub anonymous_id: Option<String>,
    pub display_name: Option<String>,
}

/// Canvas `LockInfo` (lock_info_type.rb) — whether the object is locked for
/// the caller and when it locks and unlocks.
///
/// Canvas declares it in `schema.graphql` as
/// `type LockInfo { canView: Boolean, isLocked: Boolean!, lockAt: DateTime,
/// lockedObject: Lockable, module: Module, unlockAt: DateTime }`. The port
/// answers the four fields the port's own tables carry; `lockedObject` and
/// `module` would name the object itself and have no port-side row.
#[derive(Debug, Clone, SimpleObject)]
pub struct LockInfo {
    /// Canvas `LockInfo.canView`.
    pub can_view: Option<bool>,
    /// Canvas `LockInfo.isLocked` — whether the object is locked right now.
    pub is_locked: bool,
    /// Canvas `LockInfo.lockAt`.
    pub lock_at: Option<DateTime<Utc>>,
    /// Canvas `LockInfo.unlockAt`.
    pub unlock_at: Option<DateTime<Utc>>,
}

/// Canvas `Lockable` interface — star-lms materializes it as the LockInfo
/// pair on the concrete types (documented shape).
#[derive(Debug, Clone, SimpleObject)]
pub struct Lockable {
    pub lock_at: Option<DateTime<Utc>>,
    pub unlock_at: Option<DateTime<Utc>>,
    pub locked_for_user: Option<LockInfo>,
}

/// Canvas `ExternalUrl` (external_url_type.rb) — an external-url module
/// item payload.
#[derive(Debug, Clone, SimpleObject)]
pub struct ExternalUrl {
    pub id: ID,
    pub url: Option<String>,
    pub title: Option<String>,
}

/// Canvas `ExternalToolSettings` — the settings map on external tools
/// (0085 tool_configuration subset).
///
/// Canvas declares it in `schema.graphql` as
/// `type ExternalToolSettings { iconUrl: URL, selectionHeight: Int,
/// selectionWidth: Int, openInNewTab: Boolean, privacyLevel: String }`.
#[derive(Debug, Clone, SimpleObject)]
pub struct ExternalToolSettings {
    /// Canvas `ExternalToolSettings.iconUrl`.
    pub icon_url: Option<URL>,
    pub selection_width: Option<i32>,
    pub selection_height: Option<i32>,
    pub open_in_new_tab: Option<bool>,
    pub privacy_level: Option<String>,
}

/// Canvas `UsageRights` (usage_rights_type.rb; 0084).
#[derive(Debug, Clone, SimpleObject)]
pub struct UsageRights {
    pub id: ID,
    pub context_id: Option<ID>,
    pub use_justification: Option<String>,
    pub legal_copyright: Option<String>,
    pub license: Option<String>,
}

// NOTE: the `ContentTag` / `ContentTagContent` / `ContentTagConnection`
// types live in `root_types.rs` — they are the only ones in the schema
// (they answer `LearningOutcomeGroup.outcomes`).

/// Canvas `CourseSettings` (course_settings_type.rb; 0055
/// course_settings JSONB on the course).
#[derive(Debug, Clone)]
pub struct CourseSettings {
    pub course_id: i64,
    pub settings: serde_json::Value,
    pub updated_at: Option<DateTime<Utc>>,
}

#[Object]
impl CourseSettings {
    async fn course_id(&self) -> ID {
        ID(self.course_id.to_string())
    }

    /// The raw settings map entries (key/value rows; Canvas exposes
    /// individual typed fields — star-lbs keeps the JSONB shape).
    async fn settings_map(&self) -> Vec<crate::graphql_enums_inputs::StringMapEntry> {
        self.settings
            .as_object()
            .map(|o| {
                o.iter()
                    .map(|(k, v)| crate::graphql_enums_inputs::StringMapEntry {
                        key: k.clone(),
                        value: v.to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn updated_at(&self) -> Option<DateTime<Utc>> {
        self.updated_at
    }
}

/// Canvas `CourseRequirements` — completion requirements on the course.
#[derive(Debug, Clone, SimpleObject)]
pub struct CourseRequirements {
    pub ids: Option<Vec<i64>>,
}

/// Canvas `CourseProgression` — per-user progression through the course
/// modules (derived from 0039 completions; documented subset).
#[derive(Debug, Clone, SimpleObject)]
pub struct CourseProgression {
    pub user_id: ID,
    pub course_id: ID,
    pub completed_modules: i32,
    pub in_progress_modules: i32,
}

/// Canvas `CourseGradeStatus` — the course-level gradebook status shape
/// (custom grade statuses wired in Batch F).
#[derive(Debug, Clone, SimpleObject)]
pub struct CourseGradeStatus {
    pub id: ID,
    pub color: Option<String>,
    pub name: Option<String>,
}

/// Canvas `CourseDashboardCard` / `CourseDashboardCardLink`
/// (course_dashboard_card_type.rb) — the dashboard card payload.
/// star-db has no card table; the resolver materializes cards from the
/// user's active course enrollments (documented deviation).
#[derive(Debug, Clone, SimpleObject)]
pub struct CourseDashboardCardLink {
    pub href: Option<String>,
    pub rel: Option<String>,
}

/// Canvas `CourseDashboardCard`.
#[derive(Debug, Clone, SimpleObject)]
pub struct CourseDashboardCard {
    pub id: ID,
    pub course_id: ID,
    pub title: Option<String>,
    pub asset_string: Option<String>,
    pub links: Vec<CourseDashboardCardLink>,
}

/// Canvas `DashboardObserveeFilter` — observee filter input.
#[derive(Debug, Clone, async_graphql::InputObject)]
pub struct DashboardObserveeFilter {
    pub observee_ids: Option<Vec<ID>>,
    pub include_inactive: Option<bool>,
}

/// Canvas `StreamSummaryItem` (0106 stream_items) — one activity stream
/// entry.
#[derive(Debug, Clone, SimpleObject)]
pub struct StreamSummaryItem {
    pub id: ID,
    pub item_type: Option<String>,
    pub title: Option<String>,
    pub context_code: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
}

/// Canvas `ActivityStream` — the user's stream (0106 rows).
#[derive(Debug, Clone)]
pub struct ActivityStream {
    pub user_id: i64,
}

#[Object]
impl ActivityStream {
    async fn user_id(&self) -> ID {
        ID(self.user_id.to_string())
    }

    /// The stream items, newest first (Canvas activity_stream scope).
    async fn items(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Vec<StreamSummaryItem>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if gctx.auth_user.id != self.user_id && !gctx.is_admin() {
            return Ok(Vec::new());
        }
        let rows: Vec<StreamItemRow> = sqlx::query_as(
            r#"
                SELECT id, item_type, title, context_code, created_at
                FROM stream_items
                WHERE user_id = $1
                ORDER BY created_at DESC, id DESC
                LIMIT 100
                "#,
        )
        .bind(self.user_id)
        .fetch_all(&gctx.pool)
        .await
        .map_err(db_err)?;
        Ok(rows
            .into_iter()
            .map(|r| StreamSummaryItem {
                id: ID(r.id.to_string()),
                item_type: r.item_type,
                title: r.title,
                context_code: r.context_code,
                created_at: r.created_at,
            })
            .collect())
    }
}

/// Canvas `PageViewAnalysis` (page_view_type.rb; 0225 page_views) —
/// one analytics page view row.
#[derive(Debug, Clone, SimpleObject)]
pub struct PageViewAnalysis {
    pub request_id: String,
    pub url: Option<String>,
    pub context_id: Option<ID>,
    pub context_type: Option<String>,
    pub interaction_seconds: Option<f64>,
    pub created_at: Option<DateTime<Utc>>,
}

/// Canvas `TardinessBreakdown` (tardiness_breakdown_type.rb) — counts
/// by tardiness, computed from submissions' late_policy_status.
#[derive(Debug, Clone, SimpleObject)]
pub struct TardinessBreakdown {
    pub missing: i32,
    pub late: i32,
    pub on_time: i32,
    pub floating: i32,
}

/// Canvas `StudentSummaryAnalytics` — per-student rollup (computed).
#[derive(Debug, Clone, SimpleObject)]
pub struct StudentSummaryAnalytics {
    pub user_id: ID,
    pub page_views_count: i32,
    pub participations: i32,
    pub tardiness_breakdown: TardinessBreakdown,
}

/// Canvas `MessagePermissions` (message_type.rb) — what the caller may
/// do with a conversation message.
#[derive(Debug, Clone, SimpleObject)]
pub struct MessagePermissions {
    pub delete: bool,
    pub reply: bool,
    pub forward: bool,
    pub update: bool,
}

/// Canvas `MessageableUser` / `MessageableContext`
/// (messageable_user_type.rb) — users the caller can message; derived
/// from shared course enrollments (documented subset).
#[derive(Debug, Clone, SimpleObject)]
pub struct MessageableUser {
    pub id: ID,
    pub name: Option<String>,
    pub common_courses: Vec<ID>,
}

/// Canvas `MessageableContext`.
#[derive(Debug, Clone, SimpleObject)]
pub struct MessageableContext {
    pub id: ID,
    pub name: Option<String>,
    pub can_message: bool,
}

/// Canvas `Recipients` — the recipient resolution input result shape.
#[derive(Debug, Clone, SimpleObject)]
pub struct Recipients {
    pub users: Vec<MessageableUser>,
    pub contexts: Vec<MessageableContext>,
}

// NOTE: the `MutationLog` object lives in `root_types.rs` — it is the only
// one in the schema (it is exposed through `AuditLogs.mutationLogs`).

/// Canvas `ProgressContext` (progress_type.rb) — what a Progress row
/// belongs to (0127 progress).
#[derive(Debug, Clone, SimpleObject)]
pub struct ProgressContext {
    pub context_type: Option<String>,
    pub context_id: Option<ID>,
}

/// Canvas `AdhocStudents` — adhoc override student list input.
#[derive(Debug, Clone, async_graphql::InputObject)]
pub struct AdhocStudents {
    pub user_ids: Option<Vec<ID>>,
}

// NOTE: the `InstructorCourseInfo` / `InstructorEnrollmentInfo` /
// `InstructorUserInfo` / `InstructorWithEnrollments` objects live in
// `root_types.rs` — they are the only ones in the schema (they answer
// `Course.instructorsConnection`).

/// Canvas `DateHash` / `DateHashSet` — Canvas maps dates to value sets;
/// materialized as wrapper objects (documented deviation).
#[derive(Debug, Clone, SimpleObject)]
pub struct DateHash {
    pub date: Option<DateTime<Utc>>,
    pub value: Option<String>,
}

/// Canvas `DateHashSet`.
#[derive(Debug, Clone, SimpleObject)]
pub struct DateHashSet {
    pub entries: Vec<DateHash>,
}

/// Canvas `DateTimeRange`.
#[derive(Debug, Clone, SimpleObject)]
pub struct DateTimeRange {
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
}

/// Canvas `InstitutionalTagAssociation`… and the rest of the tag/LTI/
/// audit families live in entities_batch_f.rs.
///
/// Canvas `SubHeader` — navigation sub-header module item payload.
#[derive(Debug, Clone, SimpleObject)]
pub struct SubHeader {
    pub id: ID,
    pub title: Option<String>,
}
