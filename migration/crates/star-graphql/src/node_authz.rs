//! Canvas' per-node read authorization, ported from
//! `app/graphql/graphql_node_loader.rb`.
//!
//! Canvas answers every `Query.node` / `Query.legacyNode` request through
//! `GraphQLNodeLoader.load`, which loads the record and then applies a
//! **read permission** to it. The shared check is
//! `make_permission_check(ctx, :read)`
//! (`app/graphql/graphql_node_loader.rb:23` and `:356-360`):
//!
//! ```ruby
//! o&.grants_any_right?(current_user, session, :read) ? o : nil
//! ```
//!
//! A permission miss is a **null node**, never a GraphQL error — to the
//! client "you may not see this" and "this does not exist" look the same.
//! Several node types replace that shared check with a rule of their own
//! (the loader's `case` arms); each arm is cited below.
//!
//! `load_node` consults this module before it hands a record to the caller,
//! so the port cannot hand a node to an actor Canvas would refuse.
//!
//! ## The port's course rule
//!
//! Canvas grants `:read` on a course to any user with an active enrollment
//! of any type (`app/models/course.rb:2117-2131` — the `RoleOverride`
//! permission loop, then the student/observer arms), and to administrators
//! through `account_membership_allows`. The port's rule is the same shape:
//! an enrollment in the course (any role, not deleted) or an administrator.
//! That is the rule `fetch_course_authorized` already applies to
//! `Query.course(id:)`, so both Canvas entry points refuse the same actors
//! the same way.

use sqlx::PgPool;

use crate::node::NodeType;

/// The caller of a GraphQL request, for the node read gates.
pub(crate) struct NodeAuthz<'a> {
    pool: &'a PgPool,
    user_id: i64,
    is_admin: bool,
}

impl<'a> NodeAuthz<'a> {
    /// The authorizer for one caller.
    pub(crate) fn new(pool: &'a PgPool, user_id: i64, is_admin: bool) -> Self {
        Self {
            pool,
            user_id,
            is_admin,
        }
    }

    /// Whether the caller may read the node of this type and id.
    ///
    /// `false` means the port answers a **null node**, the way Canvas
    /// answers a node whose read permission is missing.
    pub(crate) async fn can_read(
        &self,
        node_type: NodeType,
        id: i64,
    ) -> Result<bool, async_graphql::Error> {
        // Canvas' administrator passes every read check below: the course
        // and account policies grant rights through `account_membership_allows`
        // (`app/models/course.rb:2119-2125`, `app/models/account.rb`), and
        // the site-administrator-only arms require a right an administrator
        // holds.
        if self.is_admin {
            return Ok(true);
        }

        match node_type {
            // Canvas `Loaders::IDLoader.for(Course).load(id).then(check_read_permission)`
            // (`app/graphql/graphql_node_loader.rb:33-34`).
            NodeType::Course => self.enrolled_in_course(id).await,

            // -----------------------------------------------------------------
            // Course-scoped nodes
            //
            // Canvas loads the record and applies the read permission of the
            // record itself, which for a course-scoped record is the course's
            // `:read` right. The port resolves the course the record hangs
            // off and applies the same rule.
            // -----------------------------------------------------------------

            // `Loaders::IDLoader.for(ABSTRACTAssignment).load(id).then(check_read_permission)`
            // (`app/graphql/graphql_node_loader.rb:41-42`).
            NodeType::Assignment => {
                self.course_read_of("SELECT course_id FROM assignments WHERE id = $1", id)
                    .await
            }
            // `Loaders::IDLoader.for(AssignmentGroup).load(id).then(check_read_permission)`
            // (`app/graphql/graphql_node_loader.rb:197-198`).
            NodeType::AssignmentGroup => {
                self.course_read_of("SELECT course_id FROM assignment_groups WHERE id = $1", id)
                    .await
            }
            // `Loaders::IDLoader.for(ContextModule).load(id)` then the
            // context's read permission (`app/graphql/graphql_node_loader.rb:148-153`).
            NodeType::Module => {
                self.course_read_of("SELECT course_id FROM modules WHERE id = $1", id)
                    .await
            }
            // `Loaders::IDLoader.for(ContentTag).load(id)` then the module's
            // read permission and `tag.visible_to_user?`
            // (`app/graphql/graphql_node_loader.rb:154-162`). The module is
            // the tag's context, so the course gate is the port's match for
            // the module's read permission.
            NodeType::ModuleItem => {
                self.course_read_of(
                    "SELECT m.course_id FROM module_items mi \
                     JOIN modules m ON m.id = mi.module_id \
                     WHERE mi.id = $1",
                    id,
                )
                .await
            }
            // `Loaders::IDLoader.for(WikiPage).load(id)` then the wiki's
            // course or group read permission
            // (`app/graphql/graphql_node_loader.rb:163-174`).
            NodeType::Page => {
                self.course_read_of("SELECT course_id FROM pages WHERE id = $1", id)
                    .await
            }
            // `Loaders::IDLoader.for(Progress).load(id)` then
            // `progress.context.grants_right?(current_user, :read)`
            // (`app/graphql/graphql_node_loader.rb:224-231`). The context is
            // a course or the user the progress belongs to; a user's own
            // progress is readable by that user.
            NodeType::Progress => {
                let row: Option<(Option<i64>, Option<String>)> =
                    sqlx::query_as("SELECT context_id, context_type FROM progress WHERE id = $1")
                        .bind(id)
                        .fetch_optional(self.pool)
                        .await
                        .map_err(crate::db_err)?;
                match row {
                    Some((Some(context_id), Some(context_type))) => match context_type.as_str() {
                        "Course" => self.enrolled_in_course(context_id).await,
                        "User" => Ok(context_id == self.user_id),
                        _ => Ok(false),
                    },
                    _ => Ok(false),
                }
            }
            // `Loaders::IDLoader.for(DiscussionTopic).load(id)` then
            // `topic.grants_right?(current_user, :read) && !topic.deleted?`
            // (`app/graphql/graphql_node_loader.rb:201-206`). A deleted
            // topic is a null node in Canvas, so it is a null node here.
            NodeType::Discussion => {
                let course_id = self
                    .course_id_of(
                        "SELECT course_id FROM discussion_topics \
                         WHERE id = $1 AND workflow_state <> 'deleted'",
                        id,
                    )
                    .await?;
                match course_id {
                    Some(course_id) => self.enrolled_in_course(course_id).await,
                    None => Ok(false),
                }
            }
            // `Loaders::IDLoader.for(OutcomeCalculationMethod).load(id)` then
            // `record.context.grants_right?(current_user, :read)`
            // (`app/graphql/graphql_node_loader.rb:254-259`).
            NodeType::OutcomeCalculationMethod => {
                self.context_read_of(
                    "SELECT context_id, context_type FROM outcome_calculation_methods \
                     WHERE id = $1 AND workflow_state <> 'deleted'",
                    id,
                )
                .await
            }
            // `Loaders::IDLoader.for(OutcomeProficiency).load(id)` then
            // `record.context.grants_right?(current_user, :read)`
            // (`app/graphql/graphql_node_loader.rb:260-265`).
            NodeType::OutcomeProficiency => {
                self.context_read_of(
                    "SELECT context_id, context_type FROM outcome_proficiencies \
                     WHERE id = $1 AND workflow_state <> 'deleted'",
                    id,
                )
                .await
            }
            // `Loaders::IDLoader.for(LearningOutcomeGroup).load(id)` then
            // `record.context.grants_right?(current_user, :read_outcomes)`
            // for a course context, or the site administrator's
            // `:read_global_outcomes` for an account context
            // (`app/graphql/graphql_node_loader.rb:266-275`).
            NodeType::LearningOutcomeGroup => {
                // The group is read out of `outcome_groups` (migration 0044)
                // — the Canvas-shaped table the Canvas→port import writes;
                // the 0022 `learning_outcome_groups` table is empty in a
                // migrated deployment.
                let course_id = self
                    .course_id_of(
                        "SELECT course_id FROM outcome_groups \
                         WHERE id = $1 AND workflow_state <> 'deleted'",
                        id,
                    )
                    .await?;
                match course_id {
                    Some(course_id) => self.enrolled_in_course(course_id).await,
                    // An account-level group: Canvas answers the site
                    // administrator's global-outcomes right, which the port
                    // models with the administrator check only.
                    None => Ok(false),
                }
            }
            // `Loaders::IDLoader.for(PeerReviewSubAssignment).load(id)` then
            // the feature check and `check_read_permission`
            // (`app/graphql/graphql_node_loader.rb:64-70`). The port models
            // the peer-review assignment as an `assignments` row, so its
            // course carries the read permission.
            NodeType::PeerReviewSubAssignment => {
                self.course_read_of(
                    "SELECT course_id FROM assignments \
                     WHERE id = $1 AND assignment_type = 'peer_review'",
                    id,
                )
                .await
            }
            // `Loaders::IDLoader.for(CourseSection).load(id).then(check_read_permission)`
            // (`app/graphql/graphql_node_loader.rb:73-74`).
            NodeType::Section => {
                self.course_read_of("SELECT course_id FROM course_sections WHERE id = $1", id)
                    .await
            }
            // `Loaders::IDLoader.for(Attachment).load(id)` then
            // `next if attachment.deleted?` and `check_read_permission`
            // (`app/graphql/graphql_node_loader.rb:191-196`). The uploader
            // may read their own upload, the way Canvas lets a uploader read
            // a file in a context they cannot otherwise enter.
            NodeType::File => {
                let row: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
                    "SELECT course_id, uploader_id FROM files WHERE id = $1 AND deleted_at IS NULL",
                )
                .bind(id)
                .fetch_optional(self.pool)
                .await
                .map_err(crate::db_err)?;
                match row {
                    Some((Some(course_id), _)) => self.enrolled_in_course(course_id).await,
                    Some((None, Some(uploader_id))) => Ok(uploader_id == self.user_id),
                    _ => Ok(false),
                }
            }
            // `Loaders::IDLoader.for(Folder).load(id)` then
            // `folder.grants_right?(current_user, :read)`
            // (`app/graphql/graphql_node_loader.rb:292-297`). The folder's
            // context is a course or a group.
            NodeType::Folder => {
                let row: Option<(String, i64)> = sqlx::query_as(
                    "SELECT context_type, context_id FROM folders \
                     WHERE id = $1 AND workflow_state <> 'deleted'",
                )
                .bind(id)
                .fetch_optional(self.pool)
                .await
                .map_err(crate::db_err)?;
                match row {
                    Some((context_type, context_id)) if context_type == "Course" => {
                        self.enrolled_in_course(context_id).await
                    }
                    _ => Ok(false),
                }
            }
            // `Loaders::IDLoader.for(Group).load(id).then(check_read_permission)`
            // (`app/graphql/graphql_node_loader.rb:113-114`). A course group
            // inherits the course's read right
            // (`app/models/group.rb:662`); an account group is readable by
            // its members (`app/models/group.rb:666-676`).
            NodeType::Group => {
                let course_id = self
                    .course_id_of(
                        "SELECT course_id FROM groups WHERE id = $1 AND workflow_state <> 'deleted'",
                        id,
                    )
                    .await?;
                match course_id {
                    Some(course_id) => self.enrolled_in_course(course_id).await,
                    None => self.is_group_member(id).await,
                }
            }
            // `Loaders::IDLoader.for(GroupCategory).load(id)` then the
            // category's read permission
            // (`app/graphql/graphql_node_loader.rb:117-122`), which is the
            // context's read permission
            // (`app/models/group_category.rb:562-571`).
            NodeType::GroupSet => {
                let row: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
                    "SELECT course_id, account_id FROM group_categories \
                     WHERE id = $1 AND workflow_state <> 'deleted'",
                )
                .bind(id)
                .fetch_optional(self.pool)
                .await
                .map_err(crate::db_err)?;
                match row {
                    Some((Some(course_id), _)) => self.enrolled_in_course(course_id).await,
                    Some((_, Some(account_id))) => self.account_read(account_id).await,
                    _ => Ok(false),
                }
            }
            // `Loaders::IDLoader.for(Rubric).load(id).then(check_read_permission)`
            // (`app/graphql/graphql_node_loader.rb:232-233`).
            NodeType::Rubric => {
                let row: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
                    "SELECT course_id, context_id FROM rubrics \
                     WHERE id = $1 AND workflow_state <> 'deleted'",
                )
                .bind(id)
                .fetch_optional(self.pool)
                .await
                .map_err(crate::db_err)?;
                match row {
                    Some((Some(course_id), _)) => self.enrolled_in_course(course_id).await,
                    Some((_, Some(account_id))) => self.account_read(account_id).await,
                    _ => Ok(false),
                }
            }

            // -----------------------------------------------------------------
            // The caller's own records
            // -----------------------------------------------------------------

            // `Loaders::IDLoader.for(Conversation).load(id)` then
            // `next nil unless conversation.conversation_participants.where(user: current_user).first`
            // (`app/graphql/graphql_node_loader.rb:276-281`).
            NodeType::Conversation => {
                let row: Option<(i32,)> = sqlx::query_as(
                    "SELECT 1 FROM conversation_participants \
                     WHERE conversation_id = $1 AND user_id = $2 AND workflow_state <> 'deleted' \
                     LIMIT 1",
                )
                .bind(id)
                .bind(self.user_id)
                .fetch_optional(self.pool)
                .await
                .map_err(crate::db_err)?;
                Ok(row.is_some())
            }
            // `Loaders::IDLoader.for(Enrollment).load(id)` then
            // `enrollment.user_id == current_user.id || course.grants_right?(current_user, session, :read_roster)`
            // (`app/graphql/graphql_node_loader.rb:102-112`). The port's
            // `read_roster` is the teacher role; Canvas' roster right is
            // wider, but the port does not model the per-section roster
            // filtering that narrows it again, so the narrower rule is used.
            NodeType::Enrollment => {
                let row: Option<(i64, i64)> =
                    sqlx::query_as("SELECT user_id, course_id FROM enrollments WHERE id = $1")
                        .bind(id)
                        .fetch_optional(self.pool)
                        .await
                        .map_err(crate::db_err)?;
                match row {
                    Some((user_id, course_id)) => {
                        if user_id == self.user_id {
                            Ok(true)
                        } else {
                            self.teaches_course(course_id).await
                        }
                    }
                    None => Ok(false),
                }
            }
            // `Loaders::IDLoader.for(Submission).load(id).then(check_read_permission)`
            // (`app/graphql/graphql_node_loader.rb:211-212`). The submission's
            // own policy grants `:read` to the submitter and to a caller who
            // may manage grades in the assignment's course
            // (`app/models/submission.rb:585-590` and `:609-613`).
            NodeType::Submission => {
                let row: Option<(i64, i64)> =
                    sqlx::query_as("SELECT user_id, assignment_id FROM submissions WHERE id = $1")
                        .bind(id)
                        .fetch_optional(self.pool)
                        .await
                        .map_err(crate::db_err)?;
                match row {
                    Some((user_id, assignment_id)) => {
                        if user_id == self.user_id {
                            Ok(true)
                        } else {
                            self.teaches_course_by_assignment(assignment_id).await
                        }
                    }
                    None => Ok(false),
                }
            }
            // `Loaders::IDLoader.for(User).load(id)` then the profile check
            // (`app/graphql/graphql_node_loader.rb:77-101`): the caller may
            // read the user when it is the caller itself, when the caller
            // holds `:read_full_profile` or `:read` on the user, or when the
            // two share a course whose roster the caller may read.
            //
            // Canvas' `:read` on a user is granted to the user itself
            // (`app/models/user.rb:1470-1496`), and `:read_full_profile` to a
            // caller that holds `:read_roster` on a shared account
            // (`app/models/user.rb:1531-1532`). The port's two arms are those
            // two routes.
            NodeType::User => {
                if id == self.user_id {
                    return Ok(true);
                }
                if self.shares_a_course_the_caller_teaches(id).await? {
                    return Ok(true);
                }
                self.shares_an_account_the_caller_administers(id).await
            }

            // -----------------------------------------------------------------
            // Account-scoped nodes
            // -----------------------------------------------------------------

            // `Loaders::IDLoader.for(Account).load(id).then(check_read_permission)`
            // (`app/graphql/graphql_node_loader.rb:26-27`). An account's
            // read right belongs to the members of that account or of one of
            // its ancestors, because account rights flow down the tree.
            NodeType::Account => self.account_read(id).await,
            // `Loaders::IDLoader.for(EnrollmentTerm).load(id)` then
            // `enrollment_term.root_account.grants_right?(current_user, :read)`
            // (`app/graphql/graphql_node_loader.rb:234-243`).
            NodeType::Term => {
                let row: Option<(i64,)> = sqlx::query_as(
                    "SELECT account_id FROM terms WHERE id = $1 AND workflow_state <> 'deleted'",
                )
                .bind(id)
                .fetch_optional(self.pool)
                .await
                .map_err(crate::db_err)?;
                match row {
                    Some((account_id,)) => self.account_read(account_id).await,
                    None => Ok(false),
                }
            }

            // -----------------------------------------------------------------
            // Site-administrator arms
            //
            // Canvas' loader refuses these for every caller who lacks the
            // named right, so the port refuses them for every caller who is
            // not an administrator.
            // -----------------------------------------------------------------

            // `return nil unless Account.site_admin.grants_right?(current_user, ctx[:session], :manage_internal_settings)`
            // (`app/graphql/graphql_node_loader.rb:133-136`).
            NodeType::InternalSetting => Ok(false),
            // `next nil unless ctx[:domain_root_account].grants_right?(current_user, ctx[:session], :manage_institutional_tags_view)`
            // (`app/graphql/graphql_node_loader.rb:335-341`).
            NodeType::InstitutionalTag => Ok(false),
            // The same root-account right for the category
            // (`app/graphql/graphql_node_loader.rb:344-350`).
            NodeType::InstitutionalTagCategory => Ok(false),

            // The remaining `NodeType` members have no port type yet (allocation
            // rules, discussion entries, grading periods, media objects, module
            // progressions, post policies, usage rights, institutional tag
            // associations, sub-assignments). Canvas resolves them to null when
            // the record is missing; the port has no row to read.
            _ => Ok(false),
        }
    }

    // -----------------------------------------------------------------
    // Gates
    // -----------------------------------------------------------------

    /// The course a course-scoped row belongs to, read through one column.
    ///
    /// The SQL is a constant from this module, never caller input.
    async fn course_id_of(&self, sql: &str, id: i64) -> Result<Option<i64>, async_graphql::Error> {
        let row: Option<(Option<i64>,)> = sqlx::query_as(sql)
            .bind(id)
            .fetch_optional(self.pool)
            .await
            .map_err(crate::db_err)?;
        Ok(row.and_then(|(course_id,)| course_id))
    }

    /// Whether the caller may read the course-scoped row this SQL selects.
    ///
    /// A row with no course is a null node: the port has no context to
    /// check against, and Canvas would answer with the context's own read
    /// permission.
    async fn course_read_of(&self, sql: &str, id: i64) -> Result<bool, async_graphql::Error> {
        match self.course_id_of(sql, id).await? {
            Some(course_id) => self.enrolled_in_course(course_id).await,
            None => Ok(false),
        }
    }

    /// Whether the caller may read a row whose context is a course or an
    /// account.
    ///
    /// Canvas reads such a row through its **context**: a course row needs
    /// the course's `:read` right, an account row the account's
    /// (`app/models/group_category.rb:562-571` for the group category, and
    /// the same shape for the rubrics and the outcome records).
    async fn context_read_of(&self, sql: &str, id: i64) -> Result<bool, async_graphql::Error> {
        let row: Option<(Option<i64>, Option<String>)> = sqlx::query_as(sql)
            .bind(id)
            .fetch_optional(self.pool)
            .await
            .map_err(crate::db_err)?;
        let Some((context_id, context_type)) = row else {
            return Ok(false);
        };
        match context_type.as_deref() {
            Some("Course") => match context_id {
                Some(course_id) => self.enrolled_in_course(course_id).await,
                None => Ok(false),
            },
            Some("Account") => match context_id {
                Some(account_id) => self.account_read(account_id).await,
                None => Ok(false),
            },
            _ => Ok(false),
        }
    }

    /// Whether the caller is a member of the group.
    ///
    /// Canvas lets a group member read an account group
    /// (`app/models/group.rb:666-676`).
    async fn is_group_member(&self, group_id: i64) -> Result<bool, async_graphql::Error> {
        let row: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM group_memberships \
             WHERE group_id = $1 AND user_id = $2 AND workflow_state <> 'deleted' \
             LIMIT 1",
        )
        .bind(group_id)
        .bind(self.user_id)
        .fetch_optional(self.pool)
        .await
        .map_err(crate::db_err)?;
        Ok(row.is_some())
    }

    /// Whether the caller is enrolled in the course (any role).
    ///
    /// This is the port's course `:read` right; see the module docs.
    async fn enrolled_in_course(&self, course_id: i64) -> Result<bool, async_graphql::Error> {
        let row: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM enrollments \
             WHERE user_id = $1 AND course_id = $2 AND workflow_state <> 'deleted' \
             LIMIT 1",
        )
        .bind(self.user_id)
        .bind(course_id)
        .fetch_optional(self.pool)
        .await
        .map_err(crate::db_err)?;
        Ok(row.is_some())
    }

    /// Whether the caller teaches the course.
    ///
    /// The port's stand-in for Canvas' `:read_roster` and `:manage_grades`.
    async fn teaches_course(&self, course_id: i64) -> Result<bool, async_graphql::Error> {
        let row: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM enrollments \
             WHERE user_id = $1 AND course_id = $2 AND role = 'teacher' \
               AND workflow_state <> 'deleted' \
             LIMIT 1",
        )
        .bind(self.user_id)
        .bind(course_id)
        .fetch_optional(self.pool)
        .await
        .map_err(crate::db_err)?;
        Ok(row.is_some())
    }

    /// Whether the caller teaches the course the assignment belongs to.
    async fn teaches_course_by_assignment(
        &self,
        assignment_id: i64,
    ) -> Result<bool, async_graphql::Error> {
        let course_id: Option<(Option<i64>,)> =
            sqlx::query_as("SELECT course_id FROM assignments WHERE id = $1")
                .bind(assignment_id)
                .fetch_optional(self.pool)
                .await
                .map_err(crate::db_err)?;
        match course_id {
            Some((Some(course_id),)) => self.teaches_course(course_id).await,
            _ => Ok(false),
        }
    }

    /// Whether the caller shares a course with the user that the caller
    /// teaches — Canvas' roster route to another user's profile.
    async fn shares_a_course_the_caller_teaches(
        &self,
        user_id: i64,
    ) -> Result<bool, async_graphql::Error> {
        let row: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM enrollments mine \
             JOIN enrollments theirs ON theirs.course_id = mine.course_id \
             WHERE mine.user_id = $1 AND mine.role = 'teacher' \
               AND mine.workflow_state <> 'deleted' \
               AND theirs.user_id = $2 AND theirs.workflow_state <> 'deleted' \
             LIMIT 1",
        )
        .bind(self.user_id)
        .bind(user_id)
        .fetch_optional(self.pool)
        .await
        .map_err(crate::db_err)?;
        Ok(row.is_some())
    }

    /// Whether the caller shares an account with the user and holds an
    /// account role there — Canvas' `:read_full_profile` route.
    ///
    /// Canvas grants `:read_full_profile` on a user to a caller that holds
    /// `:read_roster` on an account the target belongs to
    /// (`app/models/user.rb:1531-1532`). The port's stand-in for an account
    /// role is an `account_users` membership that is not the `student`
    /// role. The target's accounts are rebuilt from its `account_users`
    /// memberships and the accounts of the courses it is enrolled in,
    /// because `user_account_associations` is not kept up to date.
    async fn shares_an_account_the_caller_administers(
        &self,
        user_id: i64,
    ) -> Result<bool, async_graphql::Error> {
        let row: Option<(i32,)> = sqlx::query_as(
            r#"
            WITH caller_accounts AS (
                SELECT account_id
                  FROM account_users
                 WHERE user_id = $1 AND role <> 'student' AND workflow_state = 'active'
            ),
            target_accounts AS (
                SELECT account_id
                  FROM account_users
                 WHERE user_id = $2 AND workflow_state = 'active'
                UNION
                SELECT c.account_id
                  FROM enrollments e
                  JOIN courses c ON c.id = e.course_id
                 WHERE e.user_id = $2 AND e.workflow_state <> 'deleted'
                   AND c.account_id IS NOT NULL
            )
            SELECT 1
              FROM caller_accounts caller
              JOIN target_accounts target ON target.account_id = caller.account_id
             LIMIT 1
            "#,
        )
        .bind(self.user_id)
        .bind(user_id)
        .fetch_optional(self.pool)
        .await
        .map_err(crate::db_err)?;
        Ok(row.is_some())
    }

    /// Whether the caller may read the account.
    ///
    /// Account rights flow down the tree, so a member of the account or of
    /// one of its ancestors may read it.
    async fn account_read(&self, account_id: i64) -> Result<bool, async_graphql::Error> {
        let row: Option<(i32,)> = sqlx::query_as(
            r#"
            WITH RECURSIVE chain AS (
                SELECT id, parent_account_id, 0 AS depth FROM accounts WHERE id = $1
                UNION ALL
                SELECT parent.id, parent.parent_account_id, chain.depth + 1
                  FROM accounts parent
                  JOIN chain ON parent.id = chain.parent_account_id
                 WHERE chain.depth < 10
            )
            SELECT 1
              FROM account_users membership
              JOIN chain ON chain.id = membership.account_id
             WHERE membership.user_id = $2 AND membership.workflow_state = 'active'
             LIMIT 1
            "#,
        )
        .bind(account_id)
        .bind(self.user_id)
        .fetch_optional(self.pool)
        .await
        .map_err(crate::db_err)?;
        Ok(row.is_some())
    }
}
