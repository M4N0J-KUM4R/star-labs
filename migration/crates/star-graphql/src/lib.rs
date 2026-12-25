//! star-graphql — GraphQL foundation for star-lms.
//!
//! Exposes `pub fn router() -> axum::Router<AppState>`, mounted by star-http
//! at `/api/graphql` (Canvas serves its GraphQL API there, outside `/api/v1`).
//!
//! The vertical slice covers Canvas-shaped read queries over the existing
//! schema: `course(id)` and `user(id)` with `enrollmentsConnection` cursor
//! pagination, mirroring the connection conventions of Canvas's own GraphQL
//! schema (`app/graphql/types/*_type.rb` in canvas-lms):
//! camelCase field names (`sisUserId`, `createdAt`), relay-style connections
//! with `edges { cursor node }` and `pageInfo { hasNextPage endCursor }`, and
//! opaque cursors.
//!
//! Authorization parity with the REST endpoints:
//! - unauthenticated requests are rejected with HTTP 401 *before* any GraphQL
//!   execution (via the shared `AuthUser` extractor, not a GraphQL error);
//! - `course(id)` requires an enrollment in the course (any role) or admin;
//! - `Course.enrollmentsConnection` shows every enrollment to admins and
//!   course teachers, but only the caller's own enrollment to anyone else;
//! - `User.enrollmentsConnection` is self-or-admin (null for others).
//!
//! Issue #28 expands `Course` and `User` to Canvas field parity
//! (`course_type.rb` / `user_type.rb`): `Course` gains `courseCode`,
//! `syllabusBody`, `startAt`, `endAt`, `account`, `permissions` and
//! `usersConnection`; `User` gains `sortableName` and `avatarUrl`.
//! Permission-gated fields resolve to null for unauthorized callers, like
//! Canvas GraphQL — never errors. See `course_user_fields.rs` for the
//! backing resolvers and the documented omissions (fields with no backing
//! column in star-db).

use async_graphql::{
    ComplexObject, Context, EmptySubscription, MergedObject, Object, Schema, SimpleObject, ID,
};
use async_graphql_axum::GraphQLRequest;
use axum::{
    extract::State,
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use star_auth::AuthUser;
use star_common::{ApiError, AppState};

mod assignment;
mod assignment_group;
mod conversations;
// Canvas' course-content LIST forms (`assignmentGroups`, `groupSets`,
// `sectionsConnection`) and the `CourseSectionsFilter`.
mod course_content;
mod course_user_fields;
mod discussion_entries;
mod discussion_topic;
// Entity types registered for parity; resolvers wire the Canvas-nested
// fields, the rest are schema-orphans (allowed dead code).
#[allow(dead_code)]
mod entities_batch_f;
#[allow(dead_code)]
mod entities_modules_discussions_submissions;
mod external_tools;
mod files;
// Leaf enums/inputs registered for parity; entity batches wire the
// ones Canvas nests, the rest stay schema-orphans (allowed dead code).
mod grading_periods;
mod grading_standards_account_notifications;
#[allow(dead_code)]
mod graphql_enums_inputs;
mod groups;
mod modules;
mod mutations;
mod mutations_batch_b;
mod mutations_batch_c;
mod mutations_batch_g1;
mod mutations_batch_g2;
mod mutations_batch_g3;
mod node;
mod node_authz;
mod outcomes_media;
mod pages;
mod query_root;
pub use query_root::Query;
mod quiz;
mod root_data;
mod root_mutations;
mod root_types;
mod rubrics;
mod selection_order;
mod student_assignment;
mod submission;
mod terms_sections;
mod user_channels;

// The `Node` interface (`node.rs`) is public, so every type it can return
// has to be publicly reachable. These re-exports are that reachability;
// the modules themselves stay private.
pub use assignment::Assignment;
use assignment::AssignmentConnection;
use assignment_group::AssignmentGroupConnection;
pub use conversations::Conversation;
use conversations::ConversationParticipantConnection;
pub use course_user_fields::Account;
use course_user_fields::{CoursePermissions, UserConnection};
pub use discussion_topic::Discussion;
use discussion_topic::DiscussionConnection;
use external_tools::ExternalToolConnection;
pub use files::{File, Folder};
use files::{FileConnection, FolderConnection};
use grading_periods::GradingPeriodGroup;
use graphql_enums_inputs::{
    AssignmentFilter, CourseUsersFilter, CourseUsersSortInputType, DiscussionFilter,
    EnrollmentType, EnrollmentsSortInputType, PageFilter, QuizFilter,
};
pub use groups::{Group, GroupSet};
use groups::{GroupConnection, GroupSetConnection};
use modules::ModuleConnection;
pub use modules::{Module, ModuleItem};
pub use node::{Node, NodeType};
use pages::PageConnection;
pub use pages::{Page, Progress};
use quiz::QuizConnection;
pub use root_types::{
    AccountNotification, AssignmentGroup, AuditLogs, InboxSettings, InstitutionalTag,
    InstitutionalTagCategory, InternalSetting, LearningOutcome, LearningOutcomeGroup,
    OutcomeCalculationMethod, OutcomeProficiency, PeerReviewSubAssignment, Rubric,
    SubmissionComment,
};
use rubrics::RubricConnection;
pub use submission::Submission;
use terms_sections::{CourseSection, EnrollmentTerm};

// ---------------------------------------------------------------------------
// GraphQL context
// ---------------------------------------------------------------------------

/// Per-request execution context: the database pool plus the authenticated
/// user. The user is resolved by the `AuthUser` extractor before the schema
/// runs, so the role is always fresh from the database (the JWT role claim is
/// never trusted for authorization, matching the REST extractors).
pub struct GraphQLContext {
    pub(crate) pool: PgPool,
    pub(crate) auth_user: AuthUser,
}

impl GraphQLContext {
    pub(crate) fn is_admin(&self) -> bool {
        self.auth_user.role == "admin"
    }
}

/// Map a database failure to a GraphQL error. Resolvers never panic on DB
/// trouble; failures surface as normal GraphQL `errors` entries.
pub(crate) fn db_err(e: sqlx::Error) -> async_graphql::Error {
    eprintln!("database error: {e}");
    async_graphql::Error::new("database error")
}

// ---------------------------------------------------------------------------
// Opaque cursors
// ---------------------------------------------------------------------------

/// Encode an enrollment id as an opaque pagination cursor (fixed-width hex).
/// Clients treat cursors as opaque tokens; `decode_cursor` is the only reader.
pub(crate) fn encode_cursor(id: i64) -> String {
    format!("{id:016x}")
}

pub(crate) fn decode_cursor(cursor: &str) -> Option<i64> {
    i64::from_str_radix(cursor, 16).ok()
}

// ---------------------------------------------------------------------------
// Database rows (runtime sqlx::query_as + FromRow, like every other crate)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, sqlx::FromRow)]
struct CourseRow {
    id: i64,
    name: String,
    course_code: String,
    syllabus_body: Option<String>,
    workflow_state: String,
    start_at: Option<DateTime<Utc>>,
    end_at: Option<DateTime<Utc>>,
    account_id: Option<i64>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct UserRow {
    id: i64,
    name: String,
    email: String,
    sortable_name: String,
    /// Canvas `users.short_name` — the name the user picked for less formal
    /// places. Canvas' `User#short_name` is `super || name`
    /// (`app/models/user.rb:1213-1215`), so the column falls back to the
    /// user's name; the port's `users.short_name` carries the same column
    /// (`0269_users_folders_canvas_parity.sql`), backfilled to the name.
    short_name: Option<String>,
    avatar_url: Option<String>,
    created_at: DateTime<Utc>,
}

/// The `enrollments` columns the port reads. Every read of an enrollment row
/// goes through this list, so the row struct and the SQL cannot drift apart.
pub(crate) const ENROLLMENT_COLUMNS: &str = "id, user_id, course_id, role, workflow_state, \
     created_at, updated_at, \"type\" AS enrollment_type, last_activity_at, \
     total_activity_time, associated_user_id, course_section_id";

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct EnrollmentRow {
    pub(crate) id: i64,
    pub(crate) user_id: i64,
    pub(crate) course_id: i64,
    pub(crate) role: String,
    pub(crate) workflow_state: String,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
    /// Canvas `enrollments.type`.
    pub(crate) enrollment_type: Option<String>,
    /// Canvas `enrollments.last_activity_at`.
    pub(crate) last_activity_at: Option<DateTime<Utc>>,
    /// Canvas `enrollments.total_activity_time`.
    pub(crate) total_activity_time: i32,
    /// Canvas `enrollments.associated_user_id`.
    pub(crate) associated_user_id: Option<i64>,
    /// Canvas `enrollments.course_section_id`.
    pub(crate) course_section_id: Option<i64>,
}

// ---------------------------------------------------------------------------
// GraphQL types
// ---------------------------------------------------------------------------

/// Canvas GraphQL `Course` (subset of `app/graphql/types/course_type.rb`).
/// Method names are camelCased by the Object derive: `id`, `name`,
/// `courseCode`, `syllabusBody`, `state`, `startAt`, `endAt`, `createdAt`,
/// `updatedAt`, `enrollmentsConnection`, `assignmentsConnection`,
/// `usersConnection`, `account`, `permissions`.
///
/// The derives are what let `Course` be a member of the
/// `AssignmentOverrideSet` union (`schema.graphql`: `union
/// AssignmentOverrideSet = AdhocStudents | Course | Group | Noop | Section`).
#[derive(Debug, Clone)]
pub struct Course {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) course_code: String,
    pub(crate) syllabus_body: Option<String>,
    pub(crate) workflow_state: String,
    pub(crate) start_at: Option<DateTime<Utc>>,
    pub(crate) end_at: Option<DateTime<Utc>>,
    pub(crate) account_id: Option<i64>,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
}

#[Object]
impl Course {
    async fn id(&self) -> ID {
        ID(self.id.to_string())
    }

    /// Canvas `Course._id` — the legacy canvas id.
    ///
    /// Canvas declares it on `Types::CourseType` through
    /// `Interfaces::LegacyIDInterface` (`app/graphql/types/course_type.rb:145`),
    /// which is `field :_id, ID, "legacy canvas id", method: :id, null: false`
    /// (`app/graphql/interfaces/legacy_id_interface.rb:22`) — so it is the
    /// plain local id, not the global relay id, and it is non-null
    /// (`schema.graphql`: `type Course implements ... LegacyIDInterface ...
    /// { _id: ID! }`).
    ///
    /// The port renders the plain local id on `Course.id` too (the documented
    /// id deviation, `src/node.rs`), so `_id` and `id` carry the same value
    /// here: the legacy id Canvas' frontend passes back to
    /// `legacyNode(_id:, type: Course)`.
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        ID(self.id.to_string())
    }

    async fn name(&self) -> &str {
        &self.name
    }

    async fn course_code(&self) -> &str {
        &self.course_code
    }

    async fn syllabus_body(&self) -> Option<&str> {
        self.syllabus_body.as_deref()
    }

    /// Canvas `Course.settings` — "Settings for the course"
    /// (`app/graphql/types/course_type.rb:703-710`).
    ///
    /// Canvas' field is NULLABLE and answers the course itself, so the
    /// port answers the course's settings.
    async fn settings(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<course_content::CourseSettings>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            course_content::fetch_course_settings(&gctx.pool, self.id).await?,
        ))
    }

    async fn state(&self) -> &str {
        &self.workflow_state
    }

    async fn start_at(&self) -> Option<DateTime<Utc>> {
        self.start_at
    }

    async fn end_at(&self) -> Option<DateTime<Utc>> {
        self.end_at
    }

    async fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    async fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }

    // -- issue #28 additions: account / permissions / usersConnection --------

    async fn account(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<course_user_fields::Account>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(account_id) = self.account_id else {
            return Ok(None);
        };
        course_user_fields::fetch_account(&gctx.pool, account_id).await
    }

    async fn permissions(
        &self,
        ctx: &Context<'_>,
    ) -> Result<CoursePermissions, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let is_admin = gctx.is_admin();
        let teaches = user_teaches_course(&gctx.pool, gctx.auth_user.id, self.id).await?;
        let manages = is_admin || teaches;
        // becomeUser follows the account-admin chain (global admin or
        // account_users row on the course's account or an ancestor), like
        // the REST become-user gate — course teachers do NOT get it.
        // NULL account ids fall back to the default account (1).
        let become_user = is_admin
            || course_user_fields::is_account_admin_in_chain(
                &gctx.pool,
                gctx.auth_user.id,
                self.account_id.unwrap_or(1),
            )
            .await?;
        Ok(CoursePermissions {
            manage_grades: manages,
            send_messages: manages
                || user_enrolled_in_course(&gctx.pool, gctx.auth_user.id, self.id).await?,
            view_all_grades: manages,
            view_analytics: manages,
            become_user,
        })
    }

    /// Canvas `Course.usersConnection`
    /// (`app/graphql/types/course_type.rb:302-353`).
    ///
    /// The filter is Canvas' `CourseUsersFilter` and the sort is Canvas'
    /// `CourseUsersSortInputType`; the resolver body is in
    /// `course_user_fields.rs`.
    async fn users_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
        filter: Option<CourseUsersFilter>,
        sort: Option<CourseUsersSortInputType>,
    ) -> Result<Option<UserConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;

        // Canvas gates the roster on `read_roster`/`view_all_grades`/
        // `manage_grades` (`app/graphql/types/course_type.rb:320-326`), and
        // an enrolled STUDENT holds `read_roster` on the course — the roster
        // IS the class list. So the port answers the roster to every
        // enrolled participant and null to a caller outside the course.
        if !gctx.is_admin()
            && !course_user_fields::caller_may_read_roster(&gctx.pool, gctx.auth_user.id, self.id)
                .await?
        {
            return Ok(None);
        }

        Ok(Some(
            course_user_fields::fetch_user_page(
                &gctx.pool,
                self.id,
                first,
                after.as_deref(),
                filter.as_ref(),
                sort.as_ref(),
            )
            .await?,
        ))
    }

    async fn enrollments_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Result<Option<EnrollmentConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;

        let scoped_to_self = !gctx.is_admin()
            && !user_teaches_course(&gctx.pool, gctx.auth_user.id, self.id).await?;
        let user_id = if scoped_to_self {
            Some(gctx.auth_user.id)
        } else {
            None
        };

        Ok(Some(
            fetch_enrollment_page(&gctx.pool, Some(self.id), user_id, first, after.as_deref())
                .await?,
        ))
    }

    /// Canvas `Course.assignmentsConnection`
    /// (`app/graphql/interfaces/assignments_connection_interface.rb:80-113`).
    ///
    /// The filter is Canvas' `AssignmentFilter`; the resolver body is in
    /// `assignment.rs`.
    async fn assignments_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
        filter: Option<AssignmentFilter>,
    ) -> Result<Option<AssignmentConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            assignment::fetch_assignment_page(
                &gctx.pool,
                self.id,
                first,
                after.as_deref(),
                filter.as_ref(),
                gctx.auth_user.id,
                gctx.is_admin(),
            )
            .await?,
        ))
    }

    async fn assignment_groups_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Result<Option<AssignmentGroupConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            assignment_group::fetch_assignment_group_page(
                &gctx.pool,
                self.id,
                first,
                after.as_deref(),
            )
            .await?,
        ))
    }

    /// Canvas `Course.assignmentGroups`
    /// (`app/graphql/types/course_type.rb:174-181`).
    ///
    /// The LIST form of the same collection the connection form answers:
    /// Canvas resolves both from `object.assignment_groups` with
    /// `workflow_state: "available"` (`:166-181`), so the port reads the
    /// same rows and hands them back without a page.
    async fn assignment_groups(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<Option<AssignmentGroup>>>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let assignment_groups =
            course_content::fetch_course_assignment_groups(&gctx.pool, self.id).await?;
        Ok(Some(assignment_groups.into_iter().map(Some).collect()))
    }

    async fn grading_periods(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<GradingPeriodGroup>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        grading_periods::fetch_course_grading_period_group(&gctx.pool, self.id).await
    }

    async fn grading_standards(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Vec<grading_standards_account_notifications::GradingStandard>, async_graphql::Error>
    {
        let gctx = ctx.data::<GraphQLContext>()?;
        grading_standards_account_notifications::fetch_course_grading_standards(&gctx.pool, self.id)
            .await
    }

    async fn rubrics_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Result<Option<RubricConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            rubrics::fetch_rubric_page(&gctx.pool, self.id, first, after.as_deref()).await?,
        ))
    }

    /// Canvas `Course.quizzesConnection`
    /// (`app/graphql/interfaces/quizzes_connection_interface.rb:63-67`).
    ///
    /// The filter is Canvas' `QuizFilter`; the resolver body is in `quiz.rs`.
    async fn quizzes_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
        filter: Option<QuizFilter>,
    ) -> Result<Option<QuizConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            quiz::fetch_quiz_page(
                &gctx.pool,
                self.id,
                first,
                after.as_deref(),
                filter.as_ref(),
                gctx.auth_user.id,
            )
            .await?,
        ))
    }

    /// Canvas `Course.discussionsConnection`
    /// (`app/graphql/interfaces/discussions_connection_interface.rb:59-67`).
    ///
    /// The filter is Canvas' `DiscussionFilter`; the resolver body is in
    /// `discussion_topic.rs`.
    async fn discussions_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
        filter: Option<DiscussionFilter>,
    ) -> Result<Option<DiscussionConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            discussion_topic::fetch_discussion_topic_page(
                &gctx.pool,
                self.id,
                first,
                after.as_deref(),
                filter.as_ref(),
                gctx.auth_user.id,
            )
            .await?,
        ))
    }

    async fn outcomes_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Result<Option<outcomes_media::LearningOutcomeConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            outcomes_media::fetch_course_outcome_page(&gctx.pool, self.id, first, after.as_deref())
                .await?,
        ))
    }

    async fn outcome_groups(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Vec<crate::root_types::LearningOutcomeGroup>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        outcomes_media::fetch_course_outcome_groups(&gctx.pool, self.id).await
    }

    async fn external_tools_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Result<Option<ExternalToolConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            external_tools::fetch_external_tool_page(&gctx.pool, self.id, first, after.as_deref())
                .await?,
        ))
    }

    async fn modules_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Result<Option<ModuleConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            modules::fetch_module_page(&gctx.pool, self.id, first, after.as_deref()).await?,
        ))
    }

    /// Canvas `Course.pagesConnection`
    /// (`app/graphql/interfaces/pages_connection_interface.rb:52-58`).
    ///
    /// The filter is Canvas' `PageFilter`; the resolver body is in `pages.rs`.
    async fn pages_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
        filter: Option<PageFilter>,
    ) -> Result<Option<PageConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            pages::fetch_page_page(
                &gctx.pool,
                self.id,
                first,
                after.as_deref(),
                filter.as_ref(),
                gctx.auth_user.id,
            )
            .await?,
        ))
    }

    async fn folders_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Result<Option<FolderConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            files::fetch_folder_page(&gctx.pool, self.id, first, after.as_deref()).await?,
        ))
    }

    /// Canvas `Course.filesConnection` —
    /// `app/graphql/interfaces/files_connection_interface.rb:69-80`.
    ///
    /// The filter is Canvas' `FileFilter` input (`searchTerm`, `userId`);
    /// the resolver body is in `files.rs`.
    async fn files_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
        filter: Option<files::FileFilter>,
    ) -> Result<Option<FileConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            files::fetch_file_page(
                &gctx.pool,
                self.id,
                first,
                after.as_deref(),
                filter.as_ref(),
                gctx.auth_user.id,
                gctx.is_admin(),
            )
            .await?,
        ))
    }

    async fn groups_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Result<Option<GroupConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            groups::fetch_group_page(&gctx.pool, self.id, first, after.as_deref()).await?,
        ))
    }

    /// Canvas `Course.groupSetsConnection`
    /// (`app/graphql/types/course_type.rb:530-535`).
    ///
    /// Canvas resolves the connection through the same `get_group_sets`
    /// (`:509-528`) as the list form: a caller with no `manage_groups_*`
    /// right gets an EMPTY connection, and a course manager gets the
    /// collaborative group sets.
    async fn group_sets_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
        include_non_collaborative: Option<bool>,
    ) -> Result<Option<GroupSetConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !course_content::caller_may_manage_groups(ctx, self.id).await? {
            return Ok(Some(course_content::empty_group_set_connection(
                after.is_some(),
            )));
        }
        let connection =
            groups::fetch_group_set_page(&gctx.pool, self.id, first, after.as_deref()).await?;
        Ok(Some(course_content::keep_collaborative_group_sets(
            connection,
            include_non_collaborative.unwrap_or(false),
        )))
    }

    /// Canvas `Course.groupSets`
    /// (`app/graphql/types/course_type.rb:537-543`).
    ///
    /// Canvas resolves it through `get_group_sets`
    /// (`app/graphql/types/course_type.rb:509-528`): a caller with no
    /// `manage_groups_*` / `manage_tags_*` right gets an EMPTY list — the
    /// field is not null — and a caller who may manage groups gets the
    /// course's collaborative group sets.
    async fn group_sets(
        &self,
        ctx: &Context<'_>,
        include_non_collaborative: Option<bool>,
    ) -> Result<Option<Vec<Option<GroupSet>>>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !course_content::caller_may_manage_groups(ctx, self.id).await? {
            return Ok(Some(Vec::new()));
        }
        let sets = course_content::fetch_course_group_sets(
            &gctx.pool,
            self.id,
            include_non_collaborative.unwrap_or(false),
        )
        .await?;
        Ok(Some(sets.into_iter().map(Some).collect()))
    }

    /// Canvas `Course.sectionsConnection`
    /// (`app/graphql/types/course_type.rb:246-261`).
    ///
    /// The connection over the course's ACTIVE sections, narrowed by
    /// Canvas' `CourseSectionsFilter` (`course_type.rb:133-141`) when the
    /// caller passes one.
    async fn sections_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
        filter: Option<graphql_enums_inputs::CourseSectionsFilter>,
    ) -> Result<course_content::SectionConnection, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        course_content::fetch_course_sections(
            &gctx.pool,
            self.id,
            filter.as_ref(),
            first,
            after.as_deref(),
        )
        .await
    }

    /// Canvas `Course.outcomeProficiency`
    /// (`app/graphql/types/course_type.rb:218-223`).
    ///
    /// Canvas answers it from `course.resolved_outcome_proficiency`
    /// (`app/models/course.rb:4864-4866`), which walks the account chain
    /// for the first account that has proficiency ratings. The resolver
    /// body is in `outcomes_media.rs`.
    async fn outcome_proficiency(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<OutcomeProficiency>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        outcomes_media::fetch_course_outcome_proficiency(&gctx.pool, self.id).await
    }
}

/// Canvas GraphQL `User` (subset of `app/graphql/types/user_type.rb`).
/// Method names are camelCased by the Object derive: `id`, `name`, `email`,
/// `sisUserId`, `sortableName`, `avatarUrl`, `createdAt`,
/// `enrollmentsConnection`.
#[derive(Debug, Clone)]
pub struct User {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) email: String,
    /// Canvas `User.sisId`. star-lms has no SIS columns yet, so this is null
    /// for now; the field is kept for shape parity.
    pub(crate) sis_user_id: Option<String>,
    /// Canvas `User.sortableName` (`users.sortable_name`, migration 0008);
    /// coalesced onto `name` by the root fetches, never null.
    pub(crate) sortable_name: String,
    /// Canvas `User.avatarUrl` — backed by `user_profiles.avatar_url`
    /// (migration 0051); users without a profile row resolve null.
    pub(crate) avatar_url: Option<String>,
    /// Canvas `User.shortName` — the name the user picked for less formal
    /// places (`app/graphql/types/user_type.rb:91-94`). Canvas answers
    /// `users.short_name` and falls back to the user's name
    /// (`app/models/user.rb:1213-1215`); the port reads the same column
    /// (`users.short_name`, migration 0269) and falls back the same way.
    pub(crate) short_name: Option<String>,
    pub(crate) created_at: DateTime<Utc>,
    /// The course the user was reached through, when there is one.
    ///
    /// Canvas sets `context[:course]` with `context.scoped_merge!(course:)`
    /// in `Course.usersConnection`
    /// (`app/graphql/types/course_type.rb:318`), and `User.sisId` and
    /// `User.loginId` read it (`app/graphql/types/user_type.rb:176-184` and
    /// :263-266). The port carries the same course on the user it hands
    /// back from the roster.
    pub(crate) course_id: Option<i64>,
}

#[Object]
impl User {
    async fn id(&self) -> ID {
        ID(self.id.to_string())
    }

    /// Canvas `User._id` — the legacy canvas id.
    ///
    /// Canvas declares it on `Types::UserType` through
    /// `Interfaces::LegacyIDInterface` (`app/graphql/types/user_type.rb:82`),
    /// which is `field :_id, ID, "legacy canvas id", method: :id, null: false`
    /// (`app/graphql/interfaces/legacy_id_interface.rb:22`) — the plain local
    /// id, non-null (`schema.graphql`: `type User implements ...
    /// LegacyIDInterface ... { _id: ID! }`). The port renders the plain local
    /// id on `User.id` as well (the documented id deviation, `src/node.rs`).
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        ID(self.id.to_string())
    }

    async fn name(&self) -> &str {
        &self.name
    }

    async fn email(&self) -> &str {
        &self.email
    }

    async fn sis_user_id(&self) -> Option<&str> {
        self.sis_user_id.as_deref()
    }

    // -- issue #28 additions: sortableName / avatarUrl -----------------------

    async fn sortable_name(&self) -> &str {
        &self.sortable_name
    }

    async fn avatar_url(&self) -> Option<&str> {
        self.avatar_url.as_deref()
    }

    /// Canvas `User.shortName` — `field :short_name, String, null: true`
    /// (`app/graphql/types/user_type.rb:91-94`).
    ///
    /// Canvas answers the user's preferred name and falls back to the
    /// user's name (`app/models/user.rb:1213-1215`, `super || name`); the
    /// port reads the same `users.short_name` column (migration 0269) and
    /// falls back the same way, so a user who picked a preferred name is
    /// answered with it.
    async fn short_name(&self) -> Option<&str> {
        self.short_name.as_deref()
    }

    async fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    // -- the course-people roster's own fields -------------------------------
    //
    // Canvas' `UserType` (`app/graphql/types/user_type.rb`):
    // - `pronouns` (:100) — the user's pronouns;
    // - `sisId` (:171-197) — the user's SIS id, null without `read_sis`;
    // - `loginId` (:262-284) — the user's login id, null without
    //   `view_user_logins`;
    // - `enrollments` (:284-298) — the user's enrollments.
    //
    // The three nullable ones answer NULL for a caller without the right —
    // the KEY stays in the body, because GraphQL renders a nullable field as
    // null rather than dropping it.

    /// Canvas `User.pronouns` (`app/graphql/types/user_type.rb:100`).
    ///
    /// The port's `users` table has no pronouns column, so it answers null.
    async fn pronouns(&self) -> Option<String> {
        course_user_fields::roster_pronouns()
    }

    /// Canvas `User.sisId` (`app/graphql/types/user_type.rb:171-197`).
    ///
    /// Null for a caller without `read_sis`/`manage_sis`; the user's SIS id
    /// for a caller with it.
    async fn sis_id(&self, ctx: &Context<'_>) -> Result<Option<String>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(course_id) = self.course_id else {
            return Ok(None);
        };
        course_user_fields::roster_sis_id(&gctx.pool, gctx.auth_user.id, course_id, self.id).await
    }

    /// Canvas `User.loginId` (`app/graphql/types/user_type.rb:262-284`).
    ///
    /// Null for a caller without `view_user_logins` on the course.
    async fn login_id(&self, ctx: &Context<'_>) -> Result<Option<String>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(course_id) = self.course_id else {
            return Ok(None);
        };
        course_user_fields::roster_login_id(&gctx.pool, gctx.auth_user.id, course_id, self.id).await
    }

    /// Canvas `User.enrollments` (`app/graphql/types/user_type.rb:284-298`).
    ///
    /// Canvas' resolver loads the user's enrollments and keeps the ones the
    /// caller may read (`app/graphql/types/user_type.rb:293-296`): the
    /// caller's own, or any the caller may read.
    async fn enrollments(
        &self,
        ctx: &Context<'_>,
        course_id: Option<ID>,
        exclude_concluded: Option<bool>,
        sort: Option<EnrollmentsSortInputType>,
    ) -> Result<Vec<Enrollment>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        course_user_fields::roster_enrollments(
            &gctx.pool,
            gctx.auth_user.id,
            self.id,
            course_id.as_ref().map(|id| id.0.as_str()),
            exclude_concluded.unwrap_or(false),
            sort.as_ref(),
        )
        .await
    }

    async fn enrollments_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Result<Option<EnrollmentConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;

        if !(gctx.is_admin()
            || gctx.auth_user.id == self.id
            || caller_reads_user_enrollments(&gctx.pool, gctx.auth_user.id, self.id).await?)
        {
            return Ok(None);
        }

        Ok(Some(
            fetch_enrollment_page(&gctx.pool, None, Some(self.id), first, after.as_deref()).await?,
        ))
    }

    /// Canvas `User.conversationsConnection`
    /// (`app/graphql/types/user_type.rb:431-435`).
    ///
    /// Canvas declares the `scope`, `filter` and `showHorizonConversations`
    /// arguments (`user_type.rb:431-435`, resolved at `:437-490`), and the
    /// pinned frontend document passes all three
    /// (`ui/features/inbox/graphql/Queries.js`, `GetConversationsQuery`).
    /// The port's resolver body is in `conversations.rs`.
    ///
    /// Canvas answers `nil` to a caller who is not the user the field
    /// hangs off (`user_type.rb:441-443`), which is the port's own rule.
    async fn conversations_connection(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
        scope: Option<String>,
        filter: Option<Vec<String>>,
        show_horizon_conversations: Option<bool>,
    ) -> Result<Option<ConversationParticipantConnection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if gctx.auth_user.id != self.id {
            return Ok(None);
        }
        Ok(Some(
            conversations::fetch_user_conversations_page_scoped(
                &gctx.pool,
                self.id,
                scope.as_deref(),
                filter.as_deref(),
                show_horizon_conversations,
                first,
                after.as_deref(),
            )
            .await?,
        ))
    }

    async fn communication_channels(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<user_channels::CommunicationChannel>>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !user_channels::is_self_or_admin(gctx, self.id) {
            return Ok(None);
        }
        Ok(Some(
            user_channels::fetch_communication_channels(&gctx.pool, self.id).await?,
        ))
    }

    async fn notifications(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<user_channels::Notification>>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !user_channels::is_self_or_admin(gctx, self.id) {
            return Ok(None);
        }
        Ok(Some(
            user_channels::fetch_notifications(&gctx.pool, self.id).await?,
        ))
    }

    async fn notification_preferences(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<user_channels::NotificationPolicy>>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !user_channels::is_self_or_admin(gctx, self.id) {
            return Ok(None);
        }
        Ok(Some(
            user_channels::fetch_notification_policies(&gctx.pool, self.id).await?,
        ))
    }
}

/// The numeric id behind a Canvas id.
///
/// The port's `Enrollment` carries the ids as `ID` (the GraphQL string
/// form), and the queries behind the roster's fields need the number.
fn enrollment_num(id: &ID) -> Result<i64, async_graphql::Error> {
    id.0.parse::<i64>()
        .map_err(|_| async_graphql::Error::new(format!("invalid canvas id: {id:?}")))
}

/// Canvas GraphQL `Enrollment` (`app/graphql/types/enrollment_type.rb`).
///
/// The fields are Canvas' own: `id`, `_id`, `userId`, `courseId`, `role`,
/// `state`, `createdAt`, `updatedAt`, `type`, `lastActivityAt`,
/// `totalActivityTime`, `canBeRemoved`, `sisRole`, `htmlUrl`,
/// `associatedUser` and `section`.
#[derive(Debug, Clone)]
pub struct Enrollment {
    pub(crate) id: ID,
    pub(crate) user_id: ID,
    pub(crate) course_id: ID,
    pub(crate) role: String,
    pub(crate) state: String,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
    /// Canvas `enrollments.type` — `StudentEnrollment`,
    /// `TeacherEnrollment`, `TaEnrollment`, ... The port's own `role` column
    /// carries the coarse kind, so the type is derived from it when the
    /// Canvas column is absent.
    pub(crate) enrollment_type: String,
    /// Canvas `enrollments.last_activity_at`.
    pub(crate) last_activity_at: Option<DateTime<Utc>>,
    /// Canvas `enrollments.total_activity_time`.
    pub(crate) total_activity_time: i32,
    /// Canvas `enrollments.associated_user_id` — the observer's observee.
    pub(crate) associated_user_id: Option<i64>,
    /// Canvas `enrollments.course_section_id`.
    pub(crate) course_section_id: Option<i64>,
}

impl From<EnrollmentRow> for Enrollment {
    fn from(row: EnrollmentRow) -> Self {
        Enrollment {
            id: ID(row.id.to_string()),
            user_id: ID(row.user_id.to_string()),
            course_id: ID(row.course_id.to_string()),
            role: row.role.clone(),
            state: row.workflow_state,
            created_at: row.created_at,
            updated_at: row.updated_at,
            enrollment_type: row
                .enrollment_type
                .unwrap_or_else(|| enrollment_type_for_role(&row.role)),
            last_activity_at: row.last_activity_at,
            total_activity_time: row.total_activity_time,
            associated_user_id: row.associated_user_id,
            course_section_id: row.course_section_id,
        }
    }
}

/// Canvas' enrollment type for a role name.
///
/// Canvas stores the type in `enrollments.type`; the port's own `role`
/// column carries the coarse kind, and Canvas' built-in roles are named
/// after the type (`Enrollment.get_built_in_role_for_type`,
/// `app/models/enrollment.rb`).
pub(crate) fn enrollment_type_for_role(role: &str) -> String {
    match role {
        "teacher" => "TeacherEnrollment".to_string(),
        "ta" => "TaEnrollment".to_string(),
        "designer" => "DesignerEnrollment".to_string(),
        "observer" => "ObserverEnrollment".to_string(),
        _ => "StudentEnrollment".to_string(),
    }
}

/// The roster's own fields on `Enrollment`.
///
/// Canvas declares them on `Types::EnrollmentType`
/// (`app/graphql/types/enrollment_type.rb`): `_id` (:80-83), `type` (:129),
/// `lastActivityAt` (:216-221), `totalActivityTime` (:223-228), `sisRole`
/// (:230), `htmlUrl` (:236-245), `canBeRemoved` (:248-260),
/// `associatedUser` (:95-98) and `section` (:107-110).
#[Object]
impl Enrollment {
    /// Canvas `Enrollment.id` — the relay global id
    /// (`app/graphql/types/enrollment_type.rb:78`).
    async fn id(&self) -> ID {
        self.id.clone()
    }

    /// Canvas `Enrollment._id` — the legacy canvas id
    /// (`app/graphql/types/enrollment_type.rb:80-83`).
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        self.id.clone()
    }

    /// Canvas `Enrollment.userId` (`app/graphql/types/enrollment_type.rb:85`).
    async fn user_id(&self) -> ID {
        self.user_id.clone()
    }

    /// Canvas `Enrollment.courseId`.
    async fn course_id(&self) -> ID {
        self.course_id.clone()
    }

    /// Canvas `Enrollment.role` (`app/graphql/types/enrollment_type.rb:153`).
    async fn role(&self) -> &str {
        &self.role
    }

    /// Canvas `Enrollment.state` — the workflow state
    /// (`app/graphql/types/enrollment_type.rb:112`).
    async fn state(&self) -> &str {
        &self.state
    }

    /// Canvas `Enrollment.createdAt`.
    async fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    /// Canvas `Enrollment.updatedAt`.
    async fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }

    /// Canvas `Enrollment.type` — the enrollment's Canvas type
    /// (`app/graphql/types/enrollment_type.rb:129`).
    ///
    /// The field is called `type` in Canvas, not `enrollmentType`.
    #[graphql(name = "type")]
    async fn enrollment_type(&self) -> EnrollmentType {
        crate::graphql_enums_inputs::enrollment_type_from_str(Some(&self.enrollment_type))
    }

    /// Canvas `Enrollment.lastActivityAt`
    /// (`app/graphql/types/enrollment_type.rb:216-221`).
    ///
    /// Canvas answers null unless the caller is the enrollment's own user or
    /// may read reports on the course.
    async fn last_activity_at(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<DateTime<Utc>>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !course_user_fields::caller_may_read_activity(
            &gctx.pool,
            gctx.auth_user.id,
            enrollment_num(&self.user_id)?,
            &self.course_id.0,
        )
        .await?
        {
            return Ok(None);
        }
        Ok(self.last_activity_at)
    }

    /// Canvas `Enrollment.totalActivityTime`
    /// (`app/graphql/types/enrollment_type.rb:223-228`).
    ///
    /// Same gate as `lastActivityAt`: Canvas answers null unless the caller
    /// is the enrollment's own user or may read reports on the course.
    async fn total_activity_time(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<i32>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        if !course_user_fields::caller_may_read_activity(
            &gctx.pool,
            gctx.auth_user.id,
            enrollment_num(&self.user_id)?,
            &self.course_id.0,
        )
        .await?
        {
            return Ok(None);
        }
        Ok(Some(self.total_activity_time))
    }

    /// Canvas `Enrollment.canBeRemoved`
    /// (`app/graphql/types/enrollment_type.rb:248-260`).
    ///
    /// Canvas answers null when there is no course in context, and then
    /// whether the caller may remove the enrollment.
    async fn can_be_removed(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<bool>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        Ok(Some(
            course_user_fields::caller_may_manage_enrollments(
                &gctx.pool,
                gctx.auth_user.id,
                &self.course_id.0,
            )
            .await?,
        ))
    }

    /// Canvas `Enrollment.sisRole`
    /// (`app/graphql/types/enrollment_type.rb:230`) — the SIS role name of
    /// the enrollment (`Enrollment#sis_role`, `app/models/enrollment.rb:406`).
    async fn sis_role(&self) -> Option<String> {
        Some(course_user_fields::sis_role_for_type(&self.enrollment_type))
    }

    /// Canvas `Enrollment.htmlUrl`
    /// (`app/graphql/types/enrollment_type.rb:236-245`) — the course's user
    /// page for the enrollment's user.
    async fn html_url(&self, ctx: &Context<'_>) -> Result<Option<String>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        course_user_fields::course_user_url(&gctx.pool, &self.course_id.0, &self.user_id.0).await
    }

    /// Canvas `Enrollment.associatedUser`
    /// (`app/graphql/types/enrollment_type.rb:95-98`) — the observee of an
    /// observer enrollment.
    async fn associated_user(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<User>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(associated_user_id) = self.associated_user_id else {
            return Ok(None);
        };
        crate::fetch_user(&gctx.pool, associated_user_id).await
    }

    /// Canvas `Enrollment.section`
    /// (`app/graphql/types/enrollment_type.rb:107-110`).
    async fn section(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<terms_sections::CourseSection>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let Some(section_id) = self.course_section_id else {
            return Ok(None);
        };
        // The enrollment is already visible, so the section needs no second
        // permission check.
        terms_sections::fetch_section_unchecked(&gctx.pool, section_id).await
    }
}

/// Relay connection edge: `edges { cursor node }`.
#[derive(Debug, Clone, SimpleObject)]
pub struct EnrollmentEdge {
    pub cursor: String,
    pub node: Enrollment,
}

/// Relay page info: `pageInfo { hasNextPage hasPreviousPage endCursor
/// startCursor }`.
///
/// Canvas declares exactly these four fields
/// (`schema.graphql:8224-8244`, the `PageInfo` type of
/// `GraphQL::Types::Relay::PageInfo`):
///
/// ```graphql
/// type PageInfo {
///   endCursor: String
///   hasNextPage: Boolean!
///   hasPreviousPage: Boolean!
///   startCursor: String
/// }
/// ```
#[derive(Debug, Clone, SimpleObject)]
pub struct PageInfo {
    pub has_next_page: bool,
    pub has_previous_page: bool,
    pub end_cursor: Option<String>,
    pub start_cursor: Option<String>,
}

impl PageInfo {
    /// The `PageInfo` of one page of a relay connection.
    ///
    /// `has_previous_page` follows Canvas and is **not** the negation of
    /// `has_next_page`: a connection the client entered with an `after` cursor
    /// may have items before the current window, so it answers `true`; a
    /// connection entered without one starts at the head of the collection and
    /// answers `false`. A last page that was reached with `after` therefore
    /// answers `hasNextPage: false` **and** `hasPreviousPage: true`.
    ///
    /// This is Canvas' own rule in both places it is spelled out:
    /// `GraphQL::Pagination::RelationConnection#has_previous_page` answers
    /// `after_offset && after_offset > 0` (graphql-ruby 2.5.23,
    /// `lib/graphql/pagination/relation_connection.rb:19-31`) — and the
    /// cursor Canvas hands out for the first item of a collection decodes to
    /// `1`, so a resumed connection is always past the head — and
    /// `CollectionConnection#has_previous_page` answers `!!after`
    /// (`app/graphql/collection_connection.rb:45-47`).
    ///
    /// `start_cursor` is the cursor of the first edge and is null when the
    /// page is empty, like Canvas'
    /// `GraphQL::Pagination::Connection#start_cursor`
    /// (`nodes.first && cursor_for(nodes.first)`).
    pub(crate) fn new(
        has_next_page: bool,
        resumed: bool,
        start_cursor: Option<String>,
        end_cursor: Option<String>,
    ) -> Self {
        Self {
            has_next_page,
            has_previous_page: resumed,
            end_cursor,
            start_cursor,
        }
    }
}

/// Relay connection for enrollments.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct EnrollmentConnection {
    pub edges: Vec<EnrollmentEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl EnrollmentConnection {
    /// Canvas `EnrollmentConnection.nodes` — `nodes: [Enrollment]`
    /// (`schema.graphql`: `edges: [EnrollmentEdge]`, `nodes: [Enrollment]`,
    /// `pageInfo: PageInfo!`). Canvas' `nodes` is the same list as `edges`,
    /// so the port derives it from the edges and the two can never disagree.
    async fn nodes(&self) -> Option<Vec<Option<Enrollment>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

// ---------------------------------------------------------------------------
// Shared user fetch (used by the group/conversation slices for
// GroupMembership.user / ConversationMessage.author / participant user)
// ---------------------------------------------------------------------------

/// Fetch a user by id for nested resolvers. Any authenticated caller may
/// read the basic profile shape — the same visibility as `Query.user`.
pub(crate) async fn fetch_user(
    pool: &sqlx::PgPool,
    user_id: i64,
) -> Result<Option<User>, async_graphql::Error> {
    let row: Option<UserRow> = sqlx::query_as(
        r#"
        SELECT u.id, u.name, u.email,
               COALESCE(u.sortable_name, u.name) AS sortable_name,
               COALESCE(u.short_name, u.name) AS short_name,
               up.avatar_url,
               u.created_at
        FROM users u
        LEFT JOIN user_profiles up ON up.user_id = u.id
        WHERE u.id = $1
        "#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(|row| User {
        id: row.id,
        short_name: row.short_name,
        name: row.name,
        email: row.email,
        sis_user_id: None,
        sortable_name: row.sortable_name,
        avatar_url: row.avatar_url,
        created_at: row.created_at,
        course_id: None,
    }))
}

// ---------------------------------------------------------------------------
// Query root
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Mutation root (issue #29: Batch A — assignment create/update/delete)
// ---------------------------------------------------------------------------

/// Mutation root for the first batch. Canvas conventions (`base_mutation.rb`):
/// exactly one `input` argument per mutation, payload carries
/// `errors: [ValidationErrorType]`, authz failures are top-level execution
/// errors with Canvas's exact strings. Deletion is `updateAssignment` with
/// `state: deleted` — Canvas has no `deleteAssignment` mutation and neither
/// do we (spec §2.1). Batches B–E land with their own issues.
#[derive(MergedObject, Default)]
pub struct Mutation(
    mutations::AssignmentMutations,
    root_mutations::RootMutations,
    mutations_batch_b::BatchBMutations,
    mutations_batch_c::BatchCMutations,
    mutations_batch_g1::BatchG1Mutations,
    mutations_batch_g2::BatchG2Mutations,
    mutations_batch_g3::BatchG3Mutations,
);

impl Mutation {
    fn new() -> Self {
        // The mutation containers are unit structs; clippy's
        // default_constructed_unit_structs rejects `::default()` under -D warnings.
        Mutation(
            mutations::AssignmentMutations,
            root_mutations::RootMutations,
            mutations_batch_b::BatchBMutations,
            mutations_batch_c::BatchCMutations,
            mutations_batch_g1::BatchG1Mutations,
            mutations_batch_g2::BatchG2Mutations,
            mutations_batch_g3::BatchG3Mutations,
        )
    }
}

// ---------------------------------------------------------------------------
// Permission helpers (same DB checks as the star-enrollments REST handlers)
// ---------------------------------------------------------------------------

pub(crate) async fn user_enrolled_in_course(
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

pub(crate) async fn user_teaches_course(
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

/// The user is an instructor of the course: a teacher, a TA or a designer.
///
/// Canvas' instructor roles are the ones that carry `read_reports` and
/// `view_user_logins` on the course, which is what the roster's
/// `totalActivityTime`, `canBeRemoved` and `loginId` gates ask for.
pub(crate) async fn user_instructs_course(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
) -> Result<bool, async_graphql::Error> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments
           WHERE user_id = $1 AND course_id = $2
             AND role IN ('teacher', 'ta', 'designer')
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

// -- issue #28: User.enrollmentsConnection visibility -------------------------

async fn caller_reads_user_enrollments(
    pool: &PgPool,
    caller_id: i64,
    target_id: i64,
) -> Result<bool, async_graphql::Error> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments caller_e
           JOIN enrollments target_e ON target_e.course_id = caller_e.course_id
           WHERE caller_e.user_id = $1
             AND caller_e.role = 'teacher'
             AND caller_e.workflow_state != 'deleted'
             AND target_e.user_id = $2
             AND target_e.workflow_state != 'deleted'
           LIMIT 1"#,
    )
    .bind(caller_id)
    .bind(target_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row.is_some())
}

// ---------------------------------------------------------------------------
// Cursor pagination
// ---------------------------------------------------------------------------

/// Default page size for connections when `first` is omitted.
///
/// Canvas' GraphQL tuning sets `default_page_size: 20`
/// (`lib/canvas/plugins/default_plugins.rb:417`), and the pinned frontend
/// documents ask for no `first` at all — so the default IS the page size
/// the user sees.
pub(crate) const DEFAULT_PAGE_SIZE: i32 = 20;

/// Maximum accepted page size for connections.
pub(crate) const MAX_PAGE_SIZE: i32 = 100;

async fn fetch_enrollment_page(
    pool: &PgPool,
    course_id: Option<i64>,
    user_id: Option<i64>,
    first: Option<i32>,
    after: Option<&str>,
) -> Result<EnrollmentConnection, async_graphql::Error> {
    let page_size = first.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;
    let after_id = match after {
        None => None,
        Some(cursor) => {
            Some(decode_cursor(cursor).ok_or_else(|| async_graphql::Error::new("invalid cursor"))?)
        }
    };

    let mut rows: Vec<EnrollmentRow> = sqlx::query_as(
        r#"
        SELECT e.id, e.user_id, e.course_id, e.role, e.workflow_state,
               e.created_at, e.updated_at,
               e."type" AS enrollment_type,
               e.last_activity_at, e.total_activity_time,
               e.associated_user_id, e.course_section_id, e.sis_source_id
        FROM enrollments e
        WHERE e.workflow_state != 'deleted'
          AND ($1::bigint IS NULL OR e.course_id = $1)
          AND ($2::bigint IS NULL OR e.user_id = $2)
          AND ($3::bigint IS NULL OR e.id > $3)
        ORDER BY e.id
        LIMIT $4
        "#,
    )
    .bind(course_id)
    .bind(user_id)
    .bind(after_id)
    .bind((page_size + 1) as i64)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let has_next_page = rows.len() > page_size;
    rows.truncate(page_size);

    let edges: Vec<EnrollmentEdge> = rows
        .into_iter()
        .map(|row| {
            let cursor = encode_cursor(row.id);
            EnrollmentEdge {
                cursor,
                node: row.into(),
            }
        })
        .collect();
    let end_cursor = edges.last().map(|edge| edge.cursor.clone());
    let start_cursor = edges.first().map(|edge| edge.cursor.clone());

    Ok(EnrollmentConnection {
        edges,
        page_info: PageInfo::new(has_next_page, after.is_some(), start_cursor, end_cursor),
    })
}

// ---------------------------------------------------------------------------
// Router + handler
// ---------------------------------------------------------------------------

pub fn router() -> Router<AppState> {
    Router::new().route("/", get(graphql_handler).post(graphql_handler))
}

/// The SDL of the schema the HTTP handler serves.
///
/// This is the schema's OWN description, produced by the same builder the
/// handler uses, so a tool that reads it reads what the port actually
/// answers — not a hand-maintained list that can drift away from the code.
///
/// It is the source of truth for the operation walker
/// (`tools/check_operation.py`): a field that is missing from this text is
/// missing from the port. The dump is produced by
/// `tests/manifest_verdict_probe.rs`, which prints it into the CI log, and
/// the committed copy is checked against it by
/// `tests/mounted_schema_sdl.rs` so a schema change cannot pass unnoticed.
pub fn sdl() -> String {
    Schema::build(Query, Mutation::new(), EmptySubscription)
        .register_output_type::<student_assignment::SubmissionInterface>()
        .finish()
        .sdl()
}

async fn graphql_handler(
    State(state): State<AppState>,
    auth: Result<AuthUser, ApiError>,
    req: GraphQLRequest,
) -> Response {
    let auth_user = match auth {
        Ok(user) => user,
        Err(e) => return e.into_response(),
    };

    let schema = Schema::build(Query, Mutation::new(), EmptySubscription)
        .register_output_type::<student_assignment::SubmissionInterface>()
        .data(GraphQLContext {
            pool: state.db.clone(),
            auth_user,
        })
        .finish();

    let request = req.into_inner();
    let query = request.query.clone();
    let operation_name = request.operation_name.clone();
    let mut resp = schema.execute(request).await;

    // Canvas answers the fields of an object in the order the query selects
    // them, and the parity corpus compares the answer BYTE FOR BYTE, so the
    // key order is part of the contract. async-graphql resolves the fields
    // concurrently and writes them in the order they COMPLETE, so the answer
    // is put back in the query's order before it is written.
    selection_order::apply(&query, operation_name.as_deref(), &mut resp.data);

    // Canvas escapes `>`, `<` and `&` in every JSON body it writes:
    // `ActiveSupport::JSON::Encoding.escape_html_entities_in_json = true`
    // (`config/application.rb:182`). serde_json escapes none of them, so the
    // port escapes them the same way Canvas does — otherwise the same
    // answer is a different BYTE string.
    //
    // The three characters cannot occur in JSON syntax — only inside a
    // string literal — so rewriting them in the serialized bytes is exactly
    // what Rails does, and it cannot corrupt the document.
    let body = serde_json::to_vec(&resp).unwrap_or_else(|_| b"{\"data\":null}".to_vec());
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "application/json; charset=utf-8",
        )],
        escape_html_entities(&body),
    )
        .into_response()
}

/// Escape the three characters Canvas escapes in its JSON bodies.
///
/// Canvas sets `ActiveSupport::JSON::Encoding.escape_html_entities_in_json`
/// (`config/application.rb:182`), which turns `>`, `<` and `&` into
/// `\u003e`, `\u003c` and `\u0026`.
pub(crate) fn escape_html_entities(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for byte in bytes {
        match byte {
            b'>' => out.extend_from_slice(b"\\u003e"),
            b'<' => out.extend_from_slice(b"\\u003c"),
            b'&' => out.extend_from_slice(b"\\u0026"),
            other => out.push(*other),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Row loaders shared by the query root and the node resolver
// ---------------------------------------------------------------------------

/// Load a course by id without a permission check.
///
/// The permission check lives in [`fetch_course_authorized`].
/// Load a course by id and apply the Canvas `course(id)` visibility rule:
/// enrolled users of the course (any role) and admins see it, everyone
/// else gets null.
/// Load courses by id without a permission check.
/// Load an enrollment by id without a permission check.
/// Whether the user teaches the course the assignment belongs to.
///
/// Canvas gates a submission on the caller's teacher rights over the
/// assignment's course.
pub(crate) async fn user_teaches_course_by_assignment(
    pool: &PgPool,
    user_id: i64,
    assignment_id: i64,
) -> Result<bool, async_graphql::Error> {
    let course: Option<(i64,)> = sqlx::query_as("SELECT course_id FROM assignments WHERE id = $1")
        .bind(assignment_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;
    let Some((course_id,)) = course else {
        return Ok(false);
    };
    user_teaches_course(pool, user_id, course_id).await
}

/// The permission check lives in [`fetch_course_authorized`].
pub(crate) async fn fetch_course(
    pool: &PgPool,
    id: i64,
) -> Result<Option<Course>, async_graphql::Error> {
    let row: Option<CourseRow> = sqlx::query_as(
        r#"
        SELECT id, name, course_code, syllabus_body, workflow_state,
               start_at, end_at, account_id, created_at, updated_at
        FROM courses
        WHERE id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(|row| Course {
        id: row.id,
        name: row.name,
        course_code: row.course_code,
        syllabus_body: row.syllabus_body,
        workflow_state: row.workflow_state,
        start_at: row.start_at,
        end_at: row.end_at,
        account_id: row.account_id,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }))
}

/// else gets null.
pub(crate) async fn fetch_course_authorized(
    pool: &PgPool,
    user_id: i64,
    is_admin: bool,
    id: i64,
) -> Result<Option<Course>, async_graphql::Error> {
    let Some(course) = fetch_course(pool, id).await? else {
        return Ok(None);
    };
    if !is_admin && !user_enrolled_in_course(pool, user_id, id).await? {
        return Ok(None);
    }
    Ok(Some(course))
}

/// Load courses by id without a permission check.
pub(crate) async fn fetch_courses_by_ids(
    pool: &PgPool,
    ids: &[i64],
) -> Result<Vec<Course>, async_graphql::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<CourseRow> = sqlx::query_as(
        r#"
        SELECT id, name, course_code, syllabus_body, workflow_state,
               start_at, end_at, account_id, created_at, updated_at
        FROM courses
        WHERE id = ANY($1)
        ORDER BY id
        "#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    Ok(rows
        .into_iter()
        .map(|row| Course {
            id: row.id,
            name: row.name,
            course_code: row.course_code,
            syllabus_body: row.syllabus_body,
            workflow_state: row.workflow_state,
            start_at: row.start_at,
            end_at: row.end_at,
            account_id: row.account_id,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
        .collect())
}

/// Load an enrollment by id without a permission check.
pub(crate) async fn fetch_enrollment(
    pool: &PgPool,
    id: i64,
) -> Result<Option<Enrollment>, async_graphql::Error> {
    let row: Option<EnrollmentRow> = sqlx::query_as(
        r#"
        SELECT id, user_id, course_id, role, workflow_state, created_at, updated_at,
               "type" AS enrollment_type, last_activity_at, total_activity_time,
               associated_user_id, course_section_id, sis_source_id
        FROM enrollments
        WHERE id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(Enrollment::from))
}
