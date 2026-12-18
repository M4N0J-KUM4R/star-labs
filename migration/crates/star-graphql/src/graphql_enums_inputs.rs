//! Batch D: pure GraphQL enum / scalar / sort / filter types — the
//! Canvas `*_type.rb` constants that need no database backing
//! (GraphQL parity gap completion).
//!
//! Each mirrors the GraphQL name in Canvas's inventory (Canvas's
//! graphql_name or the class name minus `Type`). Where a Canvas type is
//! an input + enum pair used by a connection's sort/filter arguments,
//! both are defined here. These types are leaf constants: exact value
//! sets come from Canvas's `enum` declarations in the corresponding
//! `app/graphql/types/**` file.

use async_graphql::{
    InputObject, InputValueError, InputValueResult, Scalar, ScalarType, SimpleObject, Value, ID,
};

// ---------------------------------------------------------------------------
// Scalars & trivial helpers
// ---------------------------------------------------------------------------

/// Canvas `DateTime` scalar. star-lms materializes it as a wrapper
/// object carrying the instant (documented deviation: Canvas exposes a
/// scalar; the chrono value rides in `iso`).
#[derive(Debug, Clone, SimpleObject)]
pub struct DateTime {
    pub iso: chrono::DateTime<chrono::Utc>,
}

/// Canvas `Url` scalar (`Types::UrlType`) — a string carrying a URL.
///
/// Canvas exposes `Url` as a **scalar**, so the frontend selects a url
/// without a selection of subfields. The port used to expose a wrapper
/// object (`{ text }`), which made every document that selects a url fail
/// validation — and Canvas' own student-assignment document does select
/// them. `ExternalTool.url` was already a plain string, so the port was
/// answering the same field two ways.
#[derive(Debug, Clone)]
#[allow(clippy::upper_case_acronyms)]
pub struct URL {
    pub text: String,
}

#[Scalar]
impl ScalarType for URL {
    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::String(text) => Ok(URL { text }),
            other => Err(InputValueError::<Self>::custom(format!(
                "a Url is a string, got {other:?}"
            ))),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.text.clone())
    }
}

/// Canvas `StringMap` scalar — a map of string keys to string values,
/// materialized as a wrapper object of key/value pairs.
#[derive(Debug, Clone, SimpleObject)]
pub struct StringMap {
    pub entries: Vec<StringMapEntry>,
}

/// One key/value row of a `StringMap`.
#[derive(Debug, Clone, SimpleObject)]
pub struct StringMapEntry {
    pub key: String,
    pub value: String,
}

/// Canvas `Noop` type — Canvas's placeholder type for fields pending
/// implementation (renders as an empty object).
#[derive(Debug, Clone, SimpleObject)]
pub struct Noop {
    /// Always true; Canvas's Noop carries no data.
    pub noop: bool,
}

// NOTE: `NodeType` lives in `node.rs` — Canvas' `NodeType` enum lists every
// node-able kind and `node.rs` is the only place that resolves them, so this
// module must not declare a second `NodeType` (async-graphql's registry
// panics on duplicate GraphQL names).
//
// ---------------------------------------------------------------------------
// Ordering / direction enums + inputs
// ---------------------------------------------------------------------------

/// Canvas `OrderDirection` (common enum: ASC / DESC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum OrderDirection {
    Asc,
    Desc,
}

/// Canvas `CourseWorkSubmissionsOrderField`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum CourseWorkSubmissionsOrderField {
    PostedAt,
    GradedAt,
    SubmittedAt,
    Score,
}

/// Canvas `AssignmentTargetSortField`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum AssignmentTargetSortField {
    Title,
    DueAt,
    Position,
}

/// Canvas `AssignmentTargetSortOrder` input.
#[derive(Debug, Clone, InputObject)]
pub struct AssignmentTargetSortOrder {
    pub field: AssignmentTargetSortField,
    pub direction: Option<OrderDirection>,
}

/// Canvas `AssignmentUsersSortField` family — `AccountUsersSortField`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum AccountUsersSortField {
    Name,
    CreatedAt,
    LastLogin,
    SisId,
}

/// Canvas `AccountUsersSortInput`.
#[derive(Debug, Clone, InputObject)]
pub struct AccountUsersSortInput {
    pub field: Option<AccountUsersSortField>,
    pub direction: Option<OrderDirection>,
}

/// Canvas `AccountUsersFilter` input.
#[derive(Debug, Clone, InputObject)]
pub struct AccountUsersFilter {
    pub include_term_enrollments: Option<bool>,
    pub enrollment_type: Option<String>,
    pub search_term: Option<String>,
}

// ---------------------------------------------------------------------------
// The four module-builder connection filters
// ---------------------------------------------------------------------------

/// Canvas `AssignmentFilter`
/// (`app/graphql/interfaces/assignments_connection_interface.rb:9-25`,
/// `graphql_name "AssignmentFilter"`).
///
/// Canvas declares the filter on `Course.assignmentsConnection`
/// (`app/graphql/interfaces/assignments_connection_interface.rb:80-88`).
/// The argument names and their nullability are Canvas' own: every argument
/// is optional.
#[derive(Debug, Clone, InputObject)]
pub struct AssignmentFilter {
    /// Canvas `AssignmentFilter.userId` — "only return assignments for the
    /// given user. Defaults to the current user."
    pub user_id: Option<ID>,
    /// Canvas `AssignmentFilter.gradingPeriodId` — "only return assignments
    /// for the given grading period. Defaults to the current grading period.
    /// Pass `null` to return all assignments (irrespective of the
    /// assignment's grading period)".
    pub grading_period_id: Option<ID>,
    /// Canvas `AssignmentFilter.searchTerm` — "only return assignments whose
    /// title matches this search term".
    pub search_term: Option<String>,
    /// Canvas `AssignmentFilter.submissionTypes` — "only return assignments
    /// for the given submission types. Defaults to all."
    pub submission_types: Option<Vec<SubmissionType>>,
}

/// Canvas `Mutations::AssignmentBase::AssignmentOverrideCreateOrUpdate`
/// (`app/graphql/mutations/assignment_base.rb:22-35`).
///
/// Canvas declares the same argument names on the input
/// (`schema.graphql`: `input AssignmentOverrideCreateOrUpdate`).
#[derive(Debug, Clone, InputObject)]
pub struct AssignmentOverrideCreateOrUpdate {
    pub due_at: Option<chrono::DateTime<chrono::Utc>>,
    pub id: Option<ID>,
    pub lock_at: Option<chrono::DateTime<chrono::Utc>>,
    pub unassign_item: Option<bool>,
    pub unlock_at: Option<chrono::DateTime<chrono::Utc>>,
    pub course_id: Option<ID>,
    pub course_section_id: Option<ID>,
    pub group_id: Option<ID>,
    pub noop_id: Option<ID>,
    pub student_ids: Option<Vec<ID>>,
    pub title: Option<String>,
}

/// Canvas `QuizFilter`
/// (`app/graphql/interfaces/quizzes_connection_interface.rb:23-33`,
/// `graphql_name "QuizFilter"`).
#[derive(Debug, Clone, InputObject)]
pub struct QuizFilter {
    /// Canvas `QuizFilter.userId` — "only return quizzes for the given user.
    /// Defaults to the current user."
    pub user_id: Option<ID>,
    /// Canvas `QuizFilter.searchTerm` — "only return quizzes whose title
    /// matches this search term".
    pub search_term: Option<String>,
}

/// Canvas `PageFilter`
/// (`app/graphql/interfaces/pages_connection_interface.rb:22-32`,
/// `graphql_name "PageFilter"`).
#[derive(Debug, Clone, InputObject)]
pub struct PageFilter {
    /// Canvas `PageFilter.userId` — "only return pages for the given user.
    /// Defaults to the current user."
    pub user_id: Option<ID>,
    /// Canvas `PageFilter.searchTerm` — "only return pages whose title
    /// matches this search term".
    pub search_term: Option<String>,
}

/// Canvas `DiscussionFilter`
/// (`app/graphql/interfaces/discussions_connection_interface.rb:23-37`,
/// `graphql_name "DiscussionFilter"`).
#[derive(Debug, Clone, InputObject)]
pub struct DiscussionFilter {
    /// Canvas `DiscussionFilter.userId` — "only return discussions for the
    /// given user. Defaults to the current user."
    pub user_id: Option<ID>,
    /// Canvas `DiscussionFilter.searchTerm` — "only return discussions whose
    /// title matches this search term".
    pub search_term: Option<String>,
    /// Canvas `DiscussionFilter.isAnnouncement` — "only return discussions
    /// that are announcements (true) or regular discussions (false). If not
    /// provided, returns both."
    pub is_announcement: Option<bool>,
}

/// Canvas' wildcard search pattern.
///
/// Canvas builds it in `ActiveRecord::Base.wildcard_pattern`
/// (`config/initializers/active_record.rb:390-397`): the term is lowercased,
/// `\`, `%` and `_` are escaped, and the pattern is wrapped in `%` on both
/// sides (`type: :full`). The caller compares it with `like_condition`,
/// which lowercases the column too (`case_sensitive: false`).
pub(crate) fn wildcard_pattern(term: &str) -> String {
    let mut pattern = String::with_capacity(term.len() + 2);
    pattern.push('%');
    for ch in term.to_lowercase().chars() {
        match ch {
            '\\' => pattern.push_str("\\\\"),
            '%' => pattern.push_str("\\%"),
            '_' => pattern.push_str("\\_"),
            _ => pattern.push(ch),
        }
    }
    pattern.push('%');
    pattern
}

/// Canvas `CourseUsersSortFieldType`
/// (`app/graphql/types/course_users_sort_input_type.rb:22-30`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
#[graphql(rename_items = "snake_case")]
pub enum CourseUsersSortFieldType {
    Name,
    SisId,
    LoginId,
    TotalActivityTime,
    LastActivityAt,
    SectionName,
    Role,
}

/// Canvas `CourseUsersSortDirectionType`
/// (`app/graphql/types/course_users_sort_input_type.rb:32-37`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
#[graphql(rename_items = "snake_case")]
pub enum CourseUsersSortDirectionType {
    Asc,
    Desc,
}

/// Canvas `CourseUsersSortInputType`
/// (`app/graphql/types/course_users_sort_input_type.rb:39-43`).
///
/// Canvas declares `field` as required (`schema.graphql`: `field:
/// CourseUsersSortFieldType!`).
#[derive(Debug, Clone, InputObject)]
pub struct CourseUsersSortInputType {
    pub direction: Option<CourseUsersSortDirectionType>,
    pub field: CourseUsersSortFieldType,
}

/// Canvas `CourseUsersFilter`
/// (`app/graphql/types/course_type.rb:87-123`, `graphql_name
/// "CourseUsersFilter"`).
#[derive(Debug, Clone, InputObject)]
pub struct CourseUsersFilter {
    /// Canvas `CourseUsersFilter.enrollmentRoleIds` — "Only return users with
    /// the specified enrollment role ids".
    pub enrollment_role_ids: Option<Vec<ID>>,
    /// Canvas `CourseUsersFilter.enrollmentStates` — "only return users with
    /// the given enrollment state. defaults to `invited`,
    /// `creation_pending`, `active`".
    pub enrollment_states: Option<Vec<CourseFilterableEnrollmentState>>,
    /// Canvas `CourseUsersFilter.enrollmentTypes` — "Only return users with
    /// the specified enrollment types".
    pub enrollment_types: Option<Vec<CourseFilterableEnrollmentType>>,
    /// Canvas `CourseUsersFilter.excludeTestStudents` — "Exclude test students
    /// from results".
    pub exclude_test_students: Option<bool>,
    /// Canvas `CourseUsersFilter.searchTerm` — "Only return users that match
    /// the given search term. The search term is matched against the user's
    /// name and depending on current user permissions against the user's
    /// login id, email and sisid".
    pub search_term: Option<String>,
    /// Canvas `CourseUsersFilter.userIds` — "only include users with the
    /// given ids".
    pub user_ids: Option<Vec<ID>>,
}

/// Canvas `EnrollmentsSortFieldType`
/// (`app/graphql/types/enrollments_sort_input_type.rb:22-28`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
#[graphql(rename_items = "snake_case")]
pub enum EnrollmentsSortFieldType {
    Role,
    SectionName,
    LastActivityAt,
}

/// Canvas `EnrollmentsSortDirectionType`
/// (`app/graphql/types/enrollments_sort_input_type.rb:30-35`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
#[graphql(rename_items = "snake_case")]
pub enum EnrollmentsSortDirectionType {
    Asc,
    Desc,
}

/// Canvas `EnrollmentsSortInputType`
/// (`app/graphql/types/enrollments_sort_input_type.rb:37-42`).
///
/// Canvas declares `field` as required (`schema.graphql`: `field:
/// EnrollmentsSortFieldType!`).
#[derive(Debug, Clone, InputObject)]
pub struct EnrollmentsSortInputType {
    pub direction: Option<EnrollmentsSortDirectionType>,
    pub field: EnrollmentsSortFieldType,
}

/// Canvas `EnrollmentFilterInput`.
#[derive(Debug, Clone, InputObject)]
pub struct EnrollmentFilterInput {
    pub states: Option<Vec<EnrollmentWorkflowState>>,
    pub types: Option<Vec<EnrollmentType>>,
    /// Canvas' `EnrollmentFilterInput.roles` filters on the enrollment
    /// *kind* (`StudentEnrollment`, `TeacherEnrollment`, ...) — the same
    /// values as `types`.
    pub roles: Option<Vec<EnrollmentType>>,
}

/// Canvas `CourseSectionsFilter`
/// (`app/graphql/types/course_type.rb:133-141`).
///
/// Canvas declares exactly ONE argument, `assignment_id`
/// (`schema.graphql:3018-3023`), and the input is the filter of
/// `Course.sectionsConnection` (`course_type.rb:246-261`).
#[derive(Debug, Clone, InputObject)]
pub struct CourseSectionsFilter {
    /// Only include sections associated with users assigned to this
    /// assignment.
    pub assignment_id: Option<ID>,
}

/// Canvas `InstitutionalTagUsersSortField`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum InstitutionalTagUsersSortField {
    Name,
    SisId,
    CreatedAt,
}

/// Canvas `InstitutionalTagUsersSortDirection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum InstitutionalTagUsersSortDirection {
    Asc,
    Desc,
}

/// Canvas `InstitutionalTagUsersSortInput`.
#[derive(Debug, Clone, InputObject)]
pub struct InstitutionalTagUsersSortInput {
    pub field: Option<InstitutionalTagUsersSortField>,
    pub direction: Option<InstitutionalTagUsersSortDirection>,
}

/// Canvas `UserGroupMembershipsFilterInput`.
#[derive(Debug, Clone, InputObject)]
pub struct UserGroupMembershipsFilterInput {
    pub include_inactive: Option<bool>,
}

/// Canvas `ModuleFilterInput`.
#[derive(Debug, Clone, InputObject)]
pub struct ModuleFilterInput {
    pub include_deleted: Option<bool>,
    pub published: Option<bool>,
}

/// Canvas `ModuleItemFilter`.
#[derive(Debug, Clone, InputObject)]
pub struct ModuleItemFilter {
    pub include_deleted: Option<bool>,
    pub published: Option<bool>,
}

/// Canvas `SubmissionFilterInput`.
#[derive(Debug, Clone, InputObject)]
pub struct SubmissionFilterInput {
    pub states: Option<Vec<SubmissionState>>,
    pub graded_states: Option<Vec<SubmissionGradingStatus>>,
    pub posting_statuses: Option<Vec<SubmissionPostingStatus>>,
}

/// Canvas `SubmissionCommentFilterInput`.
#[derive(Debug, Clone, InputObject)]
pub struct SubmissionCommentFilterInput {
    pub author_id: Option<async_graphql::ID>,
}

/// Canvas `SubmissionSearchFilterInput`.
#[derive(Debug, Clone, InputObject)]
pub struct SubmissionSearchFilterInput {
    pub text: Option<String>,
    pub states: Option<Vec<SubmissionState>>,
    /// Canvas `SubmissionSearchFilterInput.userId`
    /// (`app/graphql/types/submission_search_filter_input_type.rb:67-70`) —
    /// "only return submissions for the given user".
    pub user_id: Option<ID>,
    /// Canvas `SubmissionSearchFilterInput.includeUnsubmitted`
    /// (`app/graphql/types/submission_search_filter_input_type.rb:35`) —
    /// "include unsubmitted submissions".
    pub include_unsubmitted: Option<bool>,
}

/// Canvas `SubmissionSearchOrderField`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum SubmissionSearchOrderField {
    SubmittedAt,
    Score,
}

/// Canvas `SubmissionSearchOrder`.
#[derive(Debug, Clone, InputObject)]
pub struct SubmissionSearchOrder {
    pub field: Option<SubmissionSearchOrderField>,
    pub direction: Option<OrderDirection>,
}

/// Canvas `SubmissionOrderField`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum SubmissionOrderField {
    SubmittedAt,
    GradedAt,
    PostedAt,
    Score,
}

/// Canvas `SubmissionOrderCriteria` input.
#[derive(Debug, Clone, InputObject)]
pub struct SubmissionOrderCriteria {
    pub field: Option<SubmissionOrderField>,
    pub direction: Option<OrderDirection>,
}

/// Canvas `SubmissionHistoryOrderField`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum SubmissionHistoryOrderField {
    Attempt,
}

/// Canvas `SubmissionHistoryOrder`.
#[derive(Debug, Clone, InputObject)]
pub struct SubmissionHistoryOrder {
    pub field: Option<SubmissionHistoryOrderField>,
    pub direction: Option<OrderDirection>,
}

/// Canvas `SubmissionHistoryFilterInput`.
#[derive(Debug, Clone, InputObject)]
pub struct SubmissionHistoryFilterInput {
    pub attempts: Option<Vec<i32>>,
}

// NOTE: `AssignmentGroupState` lives in `root_types.rs` (the
// `AssignmentGroup` object) and `AssignmentState` lives in `mutations.rs`
// (the assignment create/update inputs). Canvas names both enums exactly
// that way and each one must exist once in the schema, so this module must
// not declare a second copy.

/// Canvas `SubmissionState` enum.
///
/// The six members of `enum SubmissionState` in Canvas' `schema.graphql`
/// (`deleted`, `graded`, `pending_review`, `submitted`, `ungraded`,
/// `unsubmitted`). Canvas spells them in snake case, so the derive renames
/// the Rust variants to snake case too — otherwise the port would answer
/// `GRADED` where Canvas answers `graded`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
#[graphql(rename_items = "snake_case")]
pub enum SubmissionState {
    Unsubmitted,
    Graded,
    PendingReview,
    Submitted,
    Deleted,
    Ungraded,
}

/// Canvas `SubmissionGradingStatus` enum.
///
/// The four members of `enum SubmissionGradingStatus` in Canvas'
/// `schema.graphql` (`excused`, `graded`, `needs_grading`, `needs_review`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
#[graphql(rename_items = "snake_case")]
pub enum SubmissionGradingStatus {
    Graded,
    NeedsGrading,
    NeedsReview,
    Excused,
}

/// Canvas `LatePolicyStatusType` enum.
///
/// The four members of `enum LatePolicyStatusType` in Canvas'
/// `schema.graphql` (`extended`, `late`, `missing`, `none`) — the values
/// Canvas stores in `submissions.late_policy_status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
#[graphql(rename_items = "snake_case")]
pub enum LatePolicyStatusType {
    Extended,
    Late,
    Missing,
    None,
}

/// Canvas `SubmissionPostingStatus` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum SubmissionPostingStatus {
    Posted,
    Hidden,
}

/// Canvas `SubmissionStatusTagType` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum SubmissionStatusTagType {
    Missing,
    Late,
    Resubmitted,
    Excused,
    Extended,
}

/// Canvas `SubmissionCommentStatusType` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum SubmissionCommentStatusType {
    Read,
    Unread,
}

/// Canvas `SubmissionType` enum — the submission types an assignment accepts.
///
/// Canvas declares it as `Types::AssignmentSubmissionType` with
/// `graphql_name "SubmissionType"`
/// (`app/graphql/types/assignment_submission_type.rb:41-48`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
#[graphql(rename_items = "snake_case")]
pub enum SubmissionType {
    OnlineTextEntry,
    OnlineUrl,
    OnlineUpload,
    OnlineQuiz,
    MediaRecording,
    StudentAnnotation,
    ExternalTool,
    NotGraded,
    None,
    Ams,
    Attendance,
    BasicLtiLaunch,
    DiscussionTopic,
    OnPaper,
    PeerReview,
    WikiPage,
}

impl SubmissionType {
    /// The value Canvas stores in `assignments.submission_types` for this
    /// submission type — the snake_case name of the GraphQL enum member
    /// (`Types::SUBMISSION_TYPES`, `app/graphql/types/assignment_submission_type.rb:24-40`).
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            SubmissionType::OnlineTextEntry => "online_text_entry",
            SubmissionType::OnlineUrl => "online_url",
            SubmissionType::OnlineUpload => "online_upload",
            SubmissionType::OnlineQuiz => "online_quiz",
            SubmissionType::MediaRecording => "media_recording",
            SubmissionType::StudentAnnotation => "student_annotation",
            SubmissionType::ExternalTool => "external_tool",
            SubmissionType::NotGraded => "not_graded",
            SubmissionType::None => "none",
            SubmissionType::Ams => "ams",
            SubmissionType::Attendance => "attendance",
            SubmissionType::BasicLtiLaunch => "basic_lti_launch",
            SubmissionType::DiscussionTopic => "discussion_topic",
            SubmissionType::OnPaper => "on_paper",
            SubmissionType::PeerReview => "peer_review",
            SubmissionType::WikiPage => "wiki_page",
        }
    }
}

/// Canvas `DraftableSubmissionType` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
#[graphql(rename_items = "snake_case")]
pub enum DraftableSubmissionType {
    OnlineTextEntry,
    OnlineUpload,
    MediaRecording,
}

/// Canvas `GradeState` enum — the state of a grade rollup row
/// (`active` / `deleted`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum GradeState {
    #[graphql(name = "active")]
    Active,
    #[graphql(name = "deleted")]
    Deleted,
}

/// Canvas' external-tool placement enum
/// (`app/graphql/types/external_tool_placement_type.rb:22-30`).
///
/// Canvas names this enum `ExternalToolPlacement`; the port's
/// `external_tools::ExternalToolPlacement` already carries that GraphQL
/// name for the CONFIGURED placement (a different shape), so the enum is
/// named `ExternalToolPlacementType` here. The members are Canvas' own, so
/// the pinned document's `labelFor(placement: ActivityAssetProcessor)` is
/// accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum ExternalToolPlacementType {
    #[graphql(name = "homework_submission")]
    HomeworkSubmission,
    #[graphql(name = "ActivityAssetProcessor")]
    ActivityAssetProcessor,
    #[graphql(name = "link_selection")]
    LinkSelection,
    #[graphql(name = "resource_selection")]
    ResourceSelection,
}

/// Canvas `EnrollmentType` enum (Canvas Enrollment::Type).
///
/// Canvas declares the enum's members in SCREAMING SNAKE (`STUDENT_ENROLLMENT`)
/// but its VALUE is the CamelCase name
/// (`app/graphql/types/enrollment_type_type.rb`: `value "STUDENT_ENROLLMENT",
/// value: "StudentEnrollment"`), and the VALUE is what a GraphQL answer
/// carries. async-graphql writes the member's NAME, so the member names are
/// the CamelCase ones — which is what the recorded corpus carries
/// (`"type": "StudentEnrollment"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
#[allow(clippy::enum_variant_names)]
#[graphql(rename_items = "PascalCase")]
pub enum EnrollmentType {
    StudentEnrollment,
    TeacherEnrollment,
    TaEnrollment,
    DesignerEnrollment,
    ObserverEnrollment,
    StudentViewEnrollment,
}

/// Canvas' enrollment type for a stored type name.
///
/// Canvas' `Types::EnrollmentTypeType`
/// (`app/graphql/types/enrollment_type.rb:36-42`) declares exactly these
/// six members; a stored `enrollments.type` outside them is a student
/// enrollment, the way Canvas' own loader treats an unknown type.
pub(crate) fn enrollment_type_from_str(value: Option<&str>) -> EnrollmentType {
    match value {
        Some("TeacherEnrollment") => EnrollmentType::TeacherEnrollment,
        Some("TaEnrollment") => EnrollmentType::TaEnrollment,
        Some("DesignerEnrollment") => EnrollmentType::DesignerEnrollment,
        Some("ObserverEnrollment") => EnrollmentType::ObserverEnrollment,
        Some("StudentViewEnrollment") => EnrollmentType::StudentViewEnrollment,
        _ => EnrollmentType::StudentEnrollment,
    }
}

/// Canvas `EnrollmentWorkflowState` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum EnrollmentWorkflowState {
    Invited,
    CreationPending,
    Active,
    Deleted,
    Rejected,
    Completed,
    Inactive,
    Suspended,
}

// NOTE: Canvas' `EnrollmentRole` is an *object* (`type EnrollmentRole {
// _id: ID, name: String }`), not an enum — it lives in `root_types.rs`
// next to `InstructorEnrollmentInfo`. The enrollment *kind* enum is
// `EnrollmentType` below.

/// Canvas `CourseWorkflowState` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum CourseWorkflowState {
    Unpublished,
    Created,
    Claimed,
    Available,
    Completed,
    Deleted,
}

/// Canvas `CourseFilterableEnrollmentState` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
#[graphql(rename_items = "snake_case")]
pub enum CourseFilterableEnrollmentState {
    Active,
    Completed,
    CreationPending,
    Inactive,
    Invited,
    Rejected,
}

/// Canvas `CourseFilterableEnrollmentType` enum.
///
/// Canvas names every member `<Role>Enrollment`
/// (`app/graphql/types/course_type.rb:67-76`), which is what clippy's
/// `enum_variant_names` complains about.
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum CourseFilterableEnrollmentType {
    #[graphql(name = "DesignerEnrollment")]
    DesignerEnrollment,
    #[graphql(name = "ObserverEnrollment")]
    ObserverEnrollment,
    #[graphql(name = "StudentEnrollment")]
    StudentEnrollment,
    #[graphql(name = "StudentViewEnrollment")]
    StudentViewEnrollment,
    #[graphql(name = "TaEnrollment")]
    TaEnrollment,
    #[graphql(name = "TeacherEnrollment")]
    TeacherEnrollment,
}

impl CourseFilterableEnrollmentType {
    /// The GraphQL name of this member — the Canvas enrollment type.
    pub(crate) fn as_graphql_name(self) -> &'static str {
        match self {
            CourseFilterableEnrollmentType::DesignerEnrollment => "DesignerEnrollment",
            CourseFilterableEnrollmentType::ObserverEnrollment => "ObserverEnrollment",
            CourseFilterableEnrollmentType::StudentEnrollment => "StudentEnrollment",
            CourseFilterableEnrollmentType::StudentViewEnrollment => "StudentViewEnrollment",
            CourseFilterableEnrollmentType::TaEnrollment => "TaEnrollment",
            CourseFilterableEnrollmentType::TeacherEnrollment => "TeacherEnrollment",
        }
    }
}

impl CourseFilterableEnrollmentState {
    /// The GraphQL name of this member — the Canvas enrollment workflow
    /// state (`schema.graphql`: `active`, `completed`, `creation_pending`,
    /// `inactive`, `invited`, `rejected`).
    pub(crate) fn as_graphql_name(self) -> &'static str {
        match self {
            CourseFilterableEnrollmentState::Active => "active",
            CourseFilterableEnrollmentState::Completed => "completed",
            CourseFilterableEnrollmentState::CreationPending => "creation_pending",
            CourseFilterableEnrollmentState::Inactive => "inactive",
            CourseFilterableEnrollmentState::Invited => "invited",
            CourseFilterableEnrollmentState::Rejected => "rejected",
        }
    }
}

/// Canvas `GradingType` enum (Canvas Assignment#grading_type).
///
/// The six members of `enum GradingType` in Canvas' `schema.graphql`
/// (`gpa_scale`, `letter_grade`, `not_graded`, `pass_fail`, `percent`,
/// `points`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
#[graphql(rename_items = "snake_case")]
pub enum GradingType {
    PassFail,
    Percent,
    LetterGrade,
    Points,
    GpaScale,
    NotGraded,
}

/// Canvas `GradingRole` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum GradingRole {
    Grader,
    FinalGrader,
    ModeratedGrader,
}

/// Canvas `GroupState` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum GroupState {
    Available,
    Deleted,
}

/// Canvas `GroupMembershipState` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum GroupMembershipState {
    Accepted,
    Invited,
    Requested,
    Rejected,
    Deleted,
}

/// Canvas `SelfSignupPolicy` enum (Canvas GroupCategory#self_signup).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum SelfSignupPolicy {
    Disabled,
    Restricted,
    Enabled,
}

/// Canvas `AutoLeaderPolicy` enum (Canvas GroupCategory#auto_leader).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum AutoLeaderPolicy {
    Disabled,
    First,
    Random,
}

/// Canvas `AllowProvisionalGradingType` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum AllowProvisionalGradingType {
    Disabled,
    Enabled,
}

/// Canvas `ModuleCompletionRequirement` / `Requirement` enums (Canvas
/// ContentTag#completion_requirement).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum Requirement {
    MustView,
    MustSubmit,
    MustContribute,
    MinScore,
    MustMarkDone,
}

/// Canvas `ModuleCompletionStatus` enum (Canvas
/// ContextModuleProgression#completion_status).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum ModuleCompletionStatus {
    Completed,
    InProgress,
    Started,
    Locked,
    Unlocked,
    Unstarted,
}

// NOTE: `ProgressState` lives in `pages.rs` (the `Progress` object).

/// Canvas `ExternalToolState` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum ExternalToolState {
    Active,
    Deleted,
}

/// Canvas `DiscussionFilterType` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum DiscussionFilterType {
    All,
    Unread,
    Unpublished,
    Graded,
    Assignment,
}

/// Canvas `DiscussionSortOrderType` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum DiscussionSortOrderType {
    Asc,
    Desc,
}

/// Canvas `DiscussionParticipantFilter` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum DiscussionParticipantFilter {
    All,
    Unread,
    Replies,
}

// NOTE: `DiscussionTopicAnonymousStateType` and
// `DiscussionTopicDiscussionType` live in `root_mutations.rs` (the
// discussion-topic mutation inputs).

/// Canvas `DiscussionEntryPinningType` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum DiscussionEntryPinningType {
    Pinned,
    PinnedByMe,
    Unpinned,
}

/// Canvas `AssessmentType` enum (Canvas RubricAssessment#assessment_type).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum AssessmentType {
    Grading,
    PeerReview,
    Provisonal,
    SelfAssessment,
}

/// Canvas `PeerReviewStatus` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum PeerReviewStatus {
    Assigned,
    Submitted,
    Graded,
    Removed,
}

/// Canvas `MediaTrackWorkflowState` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum MediaTrackWorkflowState {
    Active,
    Deleted,
}

/// Canvas `MediaType` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
#[graphql(rename_items = "snake_case")]
pub enum MediaType {
    Video,
    Audio,
}

/// Canvas `InstitutionalTagWorkflowState` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum InstitutionalTagWorkflowState {
    Active,
    Archived,
    Deleted,
}

/// Canvas `NotificationPreferencesContextType` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum NotificationPreferencesContextType {
    Account,
    Course,
}

/// Canvas `PreferredLanguageType` — Canvas stores ISO 639-1 codes;
/// materialized as a wrapper object (documented deviation).
#[derive(Debug, Clone, SimpleObject)]
pub struct PreferredLanguageType {
    pub code: String,
}

/// Canvas `OutcomeFriendlyDescriptionType` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum OutcomeFriendlyDescriptionType {
    Default,
    Custom,
}

/// Canvas `Sticker` enum (Canvas submission sticker values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum Sticker {
    ThumbsUp,
    ThumbsDown,
    RedFlag,
    Sunglasses,
    Surprised,
    Heart,
}

/// Canvas `EligibilityIssueLevel` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, async_graphql::Enum)]
pub enum EligibilityIssueLevel {
    Info,
    Warning,
    Error,
}
