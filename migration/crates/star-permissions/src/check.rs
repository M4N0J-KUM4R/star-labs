//! The data half of the shared permission layer.
//!
//! [`crate::rules`] holds the decision; this module holds the lookup. Every
//! route in the port asks the same question through this module, so a
//! permission is resolved the same way everywhere:
//!
//! 1. which roles does the acting user hold in this context
//!    (an enrollment, an account membership, a group membership)?
//! 2. what does the permission's registry entry say about each of them?
//! 3. what does a role override say?
//!
//! The Canvas sources for each step:
//!
//! * the roles come from `enrollments` (Canvas `Enrollment#has_permission_to?`)
//!   and from `account_users` (Canvas `AccountUser#enabled_for?`).
//! * the registry entry is `config/initializers/permissions_registry.rb`.
//! * the overrides are `role_overrides`, walked from the root account down to
//!   the context account (Canvas `RoleOverride#uncached_permission_for`).

use sqlx::PgPool;
use star_common::ApiError;

use crate::registry;
use crate::rules::{self, AccountScope, ContextKind, EnrollmentState, Grant, RoleKind};

/// Where a permission is being asked about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionContext {
    /// An account context (`accounts`, `account_users`).
    Account {
        /// The account the check happens in.
        account_id: i64,
    },
    /// A course context (`courses`, `enrollments`).
    Course {
        /// The course the check happens in.
        course_id: i64,
    },
    /// A group context (`groups`).
    ///
    /// Canvas grants group participation separately from the permission
    /// registry, and the registry names no group role, so a group context
    /// resolves the roles of the course the group belongs to.
    Group {
        /// The group the check happens in.
        group_id: i64,
    },
}

impl PermissionContext {
    /// The kind of context.
    pub fn kind(&self) -> ContextKind {
        match self {
            PermissionContext::Account { .. } => ContextKind::Account,
            PermissionContext::Course { .. } => ContextKind::Course,
            PermissionContext::Group { .. } => ContextKind::Group,
        }
    }

    /// The id of the context.
    pub fn id(&self) -> i64 {
        match self {
            PermissionContext::Account { account_id } => *account_id,
            PermissionContext::Course { course_id } => *course_id,
            PermissionContext::Group { group_id } => *group_id,
        }
    }
}

/// One account in the account chain.
#[derive(Debug, Clone, Copy)]
struct AccountNode {
    id: i64,
}

/// The account chain of `account_id`, root-most first.
///
/// Canvas walks the same chain when it resolves a role override
/// (`RoleOverride#uncached_overrides_for` walks `account.account_chain`).
/// The walk is capped at ten levels, like `star-accounts`, so a circular
/// chain cannot loop forever.
async fn account_chain(db: &PgPool, account_id: i64) -> Result<Vec<AccountNode>, ApiError> {
    let rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        WITH RECURSIVE account_chain AS (
            SELECT id, parent_account_id, 0 AS depth
            FROM accounts
            WHERE id = $1 AND workflow_state <> 'deleted'
            UNION ALL
            SELECT parent.id, parent.parent_account_id, chain.depth + 1
            FROM accounts parent
            JOIN account_chain chain ON parent.id = chain.parent_account_id
            WHERE parent.workflow_state <> 'deleted'
              AND chain.depth < 10
        )
        SELECT id FROM account_chain ORDER BY depth DESC
        "#,
    )
    .bind(account_id)
    .fetch_all(db)
    .await?;

    Ok(rows.into_iter().map(|(id,)| AccountNode { id }).collect())
}

/// Whether the user is a site admin.
///
/// The port marks a site admin with `users.role = 'admin'`. In Canvas the
/// site admin is a member of the site admin account, which sits at the top of
/// every account chain, so a site admin is an admin of every account.
async fn is_site_admin(db: &PgPool, user_id: i64) -> Result<bool, ApiError> {
    let row: Option<(i32,)> =
        sqlx::query_as(r#"SELECT 1 FROM users WHERE id = $1 AND role = 'admin'"#)
            .bind(user_id)
            .fetch_optional(db)
            .await?;
    Ok(row.is_some())
}

/// The account memberships of the user in the given account chain.
///
/// Canvas `Account#cached_account_users_for`: an admin of a parent account
/// administers every sub-account.
async fn account_memberships(
    db: &PgPool,
    user_id: i64,
    chain: &[AccountNode],
) -> Result<Vec<(i64, RoleKind)>, ApiError> {
    if chain.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = chain.iter().map(|node| node.id).collect();
    let rows: Vec<(i64, String)> = sqlx::query_as(
        r#"
        SELECT account_id, role
        FROM account_users
        WHERE user_id = $1 AND account_id = ANY($2)
        "#,
    )
    .bind(user_id)
    .bind(&ids)
    .fetch_all(db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|(account_id, role)| {
            let kind = RoleKind::from_port_name(&role).unwrap_or(RoleKind::AccountMembership);
            (account_id, kind)
        })
        .collect())
}

/// One enrollment, with the base role type it carries.
type EnrollmentGrantRow = (Option<i64>, Option<String>, String, String, Option<String>);

/// The enrollments of the user in a course, with the role each carries.
async fn course_enrollments(
    db: &PgPool,
    user_id: i64,
    course_id: i64,
) -> Result<Vec<Grant>, ApiError> {
    let rows: Vec<EnrollmentGrantRow> = sqlx::query_as(
        r#"
        SELECT e.role_id, e.type, e.role, e.workflow_state, r.base_role_type
        FROM enrollments e
        LEFT JOIN roles r ON r.id = e.role_id
        WHERE e.user_id = $1 AND e.course_id = $2
        "#,
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_all(db)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(
            |(role_id, enrollment_type, role, workflow_state, base_role_type)| {
                // Canvas resolves an enrollment's permission from its ROLE,
                // and a student view carries the StudentEnrollment role
                // (`app/models/enrollment.rb:167`:
                // `role = Role.get_built_in_role("StudentEnrollment", ...)`
                // when the enrollment type is `StudentViewEnrollment`). So a
                // student view is a STUDENT for every permission decision —
                // it is not the `ObserverEnrollment` role, which is a
                // different Canvas enrollment type altogether.
                let canvas_role_name = enrollment_type.as_deref().map(|enrollment_type| {
                    if enrollment_type == "StudentViewEnrollment" {
                        "StudentEnrollment"
                    } else {
                        enrollment_type
                    }
                });
                let kind = base_role_type
                    .as_deref()
                    .and_then(RoleKind::from_name)
                    .or_else(|| canvas_role_name.and_then(RoleKind::from_name))
                    .or_else(|| RoleKind::from_port_name(&role))?;
                let role_id = role_id.unwrap_or_else(|| kind.builtin_role_id());
                Some(Grant {
                    role: kind,
                    role_id,
                    state: EnrollmentState::from_workflow_state(&workflow_state),
                    override_value: None,
                    // Canvas resolves an enrollment's permission with no account
                    // (`RoleOverride.enabled_for?(course, action, role_id, nil)`),
                    // so an `account_only: :root` permission never reaches a
                    // course role.
                    scope: AccountScope::no_account(),
                })
            },
        )
        .collect())
}

/// The account a course belongs to.
async fn course_account_id(db: &PgPool, course_id: i64) -> Result<Option<i64>, ApiError> {
    let row: Option<(Option<i64>,)> = sqlx::query_as(
        r#"SELECT account_id FROM courses WHERE id = $1 AND workflow_state <> 'deleted'"#,
    )
    .bind(course_id)
    .fetch_optional(db)
    .await?;
    Ok(row.and_then(|(account_id,)| account_id))
}

/// The course a group belongs to.
async fn group_course_id(db: &PgPool, group_id: i64) -> Result<Option<i64>, ApiError> {
    let row: Option<(Option<i64>,)> =
        sqlx::query_as(r#"SELECT course_id FROM groups WHERE id = $1"#)
            .bind(group_id)
            .fetch_optional(db)
            .await?;
    Ok(row.and_then(|(course_id,)| course_id))
}

/// The role overrides that apply to `role_id` for `permission`.
///
/// The account chain is walked from the root account down to the context
/// account, and a course override — when the context is a course — is the
/// most specific one, so it comes last.
async fn resolve_override(
    db: &PgPool,
    account_id: Option<i64>,
    course_id: Option<i64>,
    role_id: i64,
    permission: &str,
) -> Result<Option<bool>, ApiError> {
    let mut overrides = match account_id {
        Some(account_id) => crate::role_overrides_for(db, account_id, role_id, permission).await?,
        None => Vec::new(),
    };

    if let Some(course_id) = course_id {
        let course_rows: Vec<crate::RoleOverrideRule> = sqlx::query_as(
            r#"
            SELECT id, permission, enabled, locked, context_type, context_id, role_id
            FROM role_overrides
            WHERE context_type = 'Course'
              AND context_id = $1
              AND role_id = $2
              AND permission = $3
            ORDER BY id ASC
            "#,
        )
        .bind(course_id)
        .bind(role_id)
        .bind(permission)
        .fetch_all(db)
        .await?;
        overrides.extend(course_rows);
    }

    // The deepest unlocked override wins; a locked override is final
    // (Canvas `RoleOverride#locked?`).
    let mut resolved = None;
    for rule in &overrides {
        resolved = Some(rule.enabled);
        if rule.locked {
            break;
        }
    }
    Ok(resolved)
}

/// The port's site admin account.
///
/// Canvas keeps the site admin in its own account (`Account.site_admin`,
/// `app/models/account.rb:2155-2157`); the port models it as the top level
/// account, the one without a parent.
pub async fn site_admin_account_id(db: &PgPool) -> Result<Option<i64>, ApiError> {
    let row: Option<(i64,)> = sqlx::query_as(
        r#"SELECT id FROM accounts WHERE parent_account_id IS NULL ORDER BY id LIMIT 1"#,
    )
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(id,)| id))
}

/// The roles the acting user holds in the context, with the role overrides
/// that apply to `permission` folded in.
pub async fn grants_for(
    db: &PgPool,
    user_id: i64,
    context: &PermissionContext,
    permission: &str,
) -> Result<Vec<Grant>, ApiError> {
    let (account_id, course_id) = match context {
        PermissionContext::Account { account_id } => (Some(*account_id), None),
        PermissionContext::Course { course_id } => {
            (course_account_id(db, *course_id).await?, Some(*course_id))
        }
        PermissionContext::Group { group_id } => match group_course_id(db, *group_id).await? {
            Some(course_id) => (course_account_id(db, course_id).await?, Some(course_id)),
            None => (None, None),
        },
    };

    let chain = match account_id {
        Some(account_id) => account_chain(db, account_id).await?,
        None => Vec::new(),
    };
    let root_account_id = chain.first().map(|node| node.id);
    let site_admin = is_site_admin(db, user_id).await?;

    let mut grants: Vec<Grant> = Vec::new();

    if let Some(course_id) = course_id {
        grants.extend(course_enrollments(db, user_id, course_id).await?);
    }

    for (membership_account_id, role) in account_memberships(db, user_id, &chain).await? {
        let scope = AccountScope {
            role_account_is_root: Some(membership_account_id) == root_account_id,
            role_account_is_site_admin: site_admin
                && Some(membership_account_id) == root_account_id,
        };
        grants.push(Grant {
            role,
            role_id: role.builtin_role_id(),
            state: EnrollmentState::Active,
            override_value: None,
            scope,
        });
    }

    // A site admin is a member of the site admin account, which sits at the
    // top of every account chain, so the site admin holds the account
    // permissions in every context.
    if site_admin {
        grants.push(Grant {
            role: RoleKind::AccountAdmin,
            role_id: RoleKind::AccountAdmin.builtin_role_id(),
            state: EnrollmentState::Active,
            override_value: None,
            scope: AccountScope {
                role_account_is_root: true,
                role_account_is_site_admin: true,
            },
        });
    }

    for grant in grants.iter_mut() {
        grant.override_value =
            resolve_override(db, account_id, course_id, grant.role_id, permission).await?;
    }

    Ok(grants)
}

/// Is `permission` granted to `user_id` in `context`?
///
/// The permission must be one Canvas declares; an unknown name is a wiring
/// bug and fails loudly instead of quietly denying.
pub async fn can(
    db: &PgPool,
    user_id: i64,
    context: &PermissionContext,
    permission: &str,
) -> Result<bool, ApiError> {
    let spec = registry::lookup(permission)
        .ok_or_else(|| ApiError::Db(format!("unknown permission: {permission}")))?;
    let grants = grants_for(db, user_id, context, permission).await?;
    // Canvas gates 45 permissions on `account_allows`, a lambda over the
    // account's settings and feature flags. The port resolves the three the
    // differentiation-tags family needs (the inheritable account setting);
    // the others stay denied until their flags are carried.
    let allowed = account_allows(db, context, spec.name).await?;
    Ok(rules::evaluate(spec, &grants, allowed))
}

/// Canvas `RoleOverride`'s `account_allows` lambda for one permission.
///
/// Canvas gates 45 permissions on an account condition
/// (`config/initializers/permissions_registry.rb`); allowing what Canvas may
/// deny is worse than refusing a route Canvas would have allowed, so the
/// unresolved ones deny. The differentiation-tags family is resolved for
/// real: its condition is the inheritable account setting
/// `allow_assign_to_differentiation_tags`
/// (`app/models/account.rb:459`), which Canvas asks "unlocked?"
/// (`app/models/account.rb:603-609` — true when the value is set, or when
/// no ancestor locked the default off).
async fn account_allows(
    db: &PgPool,
    context: &PermissionContext,
    permission: &str,
) -> Result<bool, ApiError> {
    match permission {
        "manage_tags_add" | "manage_tags_manage" | "manage_tags_delete" => {
            let (value, locked) = allow_assign_to_differentiation_tags(db, context).await?;
            Ok(value || !locked)
        }
        _ => Ok(false),
    }
}

/// Canvas' inheritable account setting `allow_assign_to_differentiation_tags`
/// (`app/models/account.rb:459` — boolean, inheritable, default false,
/// unlocked), resolved for the context's account chain.
///
/// Canvas stores the setting in `accounts.settings` as either a
/// `{"value": …, "locked": …}` hash (the modern shape) or a bare boolean;
/// the deepest account that carries the key wins, and an ancestor that
/// locked the setting forces its value on everything below it. Accounts
/// without the key inherit, so the default is `(false, false)`.
pub async fn allow_assign_to_differentiation_tags(
    db: &PgPool,
    context: &PermissionContext,
) -> Result<(bool, bool), ApiError> {
    let account_id = match context {
        PermissionContext::Account { account_id } => Some(*account_id),
        PermissionContext::Course { course_id } => course_account_id(db, *course_id).await?,
        PermissionContext::Group { group_id } => match group_course_id(db, *group_id).await? {
            Some(course_id) => course_account_id(db, course_id).await?,
            None => None,
        },
    };
    let Some(account_id) = account_id else {
        return Ok((false, false));
    };
    // `account_chain` is root-first; the deepest account is last.
    let chain = account_chain(db, account_id).await?;
    let mut resolved = (false, false);
    for node in chain.iter().rev() {
        // `fetch_one`: the account exists — the chain came from it. The
        // column itself is nullable: an account without the key inherits.
        let stored: Option<serde_json::Value> = sqlx::query_scalar(
            "SELECT settings -> 'allow_assign_to_differentiation_tags' \
             FROM accounts WHERE id = $1",
        )
        .bind(node.id)
        .fetch_one(db)
        .await?;
        let Some(stored) = stored else {
            continue;
        };
        // Canvas `Account#allow_assign_to_differentiation_tags` returns the
        // hash `{value:, locked:}`; a bare boolean is the legacy shape.
        let (value, locked) = match &stored {
            serde_json::Value::Bool(value) => (*value, false),
            other => {
                let value = other
                    .get("value")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let locked = other
                    .get("locked")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                (value, locked)
            }
        };
        resolved = (value, locked);
        if locked {
            break;
        }
    }
    Ok(resolved)
}

/// [`can`] as a guard: `403 Forbidden` when the permission is not granted.
pub async fn require(
    db: &PgPool,
    user_id: i64,
    context: &PermissionContext,
    permission: &str,
) -> Result<(), ApiError> {
    if can(db, user_id, context, permission).await? {
        Ok(())
    } else {
        Err(ApiError::Forbidden)
    }
}

/// [`require`] for a set of permissions, any of which grants access.
///
/// Canvas `grants_any_right?`.
pub async fn require_any(
    db: &PgPool,
    user_id: i64,
    context: &PermissionContext,
    permissions: &[&str],
) -> Result<(), ApiError> {
    for permission in permissions {
        if can(db, user_id, context, permission).await? {
            return Ok(());
        }
    }
    Err(ApiError::Forbidden)
}

/// The accounts a user is associated with (Canvas `User#associated_accounts`).
///
/// Canvas builds the list from the user's `user_account_associations`
/// (`app/models/user.rb:152-153`), which the user sync fills from the
/// accounts the user's pseudonyms live in (`app/models/user.rb:862-938`).
/// The port carries no association table, so it reads the two relations it
/// does have: the accounts of the courses the user is enrolled in, and the
/// accounts the user holds a membership in.
///
/// The difference matters for one case only: a user who belongs to an
/// account only through a pseudonym. Canvas would find that account and
/// the port would not, so the port refuses where Canvas allows.
async fn associated_accounts(db: &PgPool, user_id: i64) -> Result<Vec<i64>, ApiError> {
    let rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        SELECT c.account_id
        FROM enrollments e
        JOIN courses c ON c.id = e.course_id
        WHERE e.user_id = $1
          AND e.workflow_state <> 'deleted'
          AND c.account_id IS NOT NULL
        UNION
        SELECT account_id FROM account_users WHERE user_id = $1
        "#,
    )
    .bind(user_id)
    .fetch_all(db)
    .await?;

    Ok(rows.into_iter().map(|(account_id,)| account_id).collect())
}

/// Canvas `User#check_accounts_right?(user, right)`.
///
/// The right is looked for in the accounts the TARGET user is associated
/// with, not in the caller's own accounts: `app/models/user.rb:1406-1409`
/// hands each of the target's accounts to `Account#grants_right?` and asks
/// whether that account grants the right to the caller.
pub async fn can_via_user_accounts(
    db: &PgPool,
    caller_id: i64,
    target_user_id: i64,
    permissions: &[&str],
) -> Result<bool, ApiError> {
    for account_id in associated_accounts(db, target_user_id).await? {
        let context = PermissionContext::Account { account_id };
        for permission in permissions {
            if can(db, caller_id, &context, permission).await? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Whether the caller may read a user-scoped surface of the target user:
/// the user's files, folders or course list.
///
/// Canvas decides this in the TARGET user's policy
/// (`app/models/user.rb:1469-1533`):
///
/// * the caller IS the target user — yes (`given { |user| user == self }`);
/// * the caller holds `:manage_user_logins` in one of the accounts the
///   target user is associated with — yes (`given { |user|
///   check_accounts_right?(user, :manage_user_logins) }`, `:1528-1531`).
///
/// The port's `users.role` marker cannot express the second case. Canvas
/// has no `users.role` column at all — the account admin lives in
/// `account_users` (`role = 'admin'` in the port's vocabulary, Canvas'
/// `role_id` pointing at `AccountAdmin`) — so a handler that answers "self
/// or admin" with the `users.role` marker refuses the account admin
/// Canvas allows. Measured against the pinned oracle: the account admin of
/// account 6 reads another user's folders, files and course list, and a
/// student is refused all three.
///
/// `extra_permissions` carries the rights the CALLING controller asks for
/// on top of the user's own `:read` / `:read_files`
/// (`CoursesController#require_user_or_observer`, `app/controllers/
/// courses_controller.rb:4540-4549`).
pub async fn can_read_user_scope(
    db: &PgPool,
    caller_id: i64,
    target_user_id: i64,
    extra_permissions: &[&str],
) -> Result<bool, ApiError> {
    if caller_id == target_user_id {
        return Ok(true);
    }
    if is_site_admin(db, caller_id).await? {
        return Ok(true);
    }
    if can_via_user_accounts(db, caller_id, target_user_id, &["manage_user_logins"]).await? {
        return Ok(true);
    }
    if extra_permissions.is_empty() {
        return Ok(false);
    }
    can_via_user_accounts(db, caller_id, target_user_id, extra_permissions).await
}

/// Whether the user may read the account.
///
/// Canvas' Account `:read` right is not a registry permission
/// (`app/models/account.rb:1726-1736`). It is granted to:
///
/// * anyone with an account membership in the account or an ancestor,
/// * a site admin, and
/// * anyone with an admin enrollment (teacher, TA or designer) in one of the
///   account's own courses (`app/models/account.rb:1756-1758`).
///
/// Canvas' `enrollments.active` scope is `workflow_state <> 'deleted'`
/// (`app/models/enrollment.rb:293`), so a concluded enrollment still counts.
pub async fn can_read_account(
    db: &PgPool,
    user_id: i64,
    account_id: i64,
) -> Result<bool, ApiError> {
    let chain = account_chain(db, account_id).await?;
    if chain.is_empty() {
        // The account does not exist; the caller decides whether that is a
        // 404. Canvas loads the account before it checks the right.
        return Ok(false);
    }

    if is_site_admin(db, user_id).await? {
        return Ok(true);
    }

    if !account_memberships(db, user_id, &chain).await?.is_empty() {
        return Ok(true);
    }

    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1
        FROM enrollments e
        JOIN courses c ON c.id = e.course_id
        WHERE e.user_id = $1
          AND c.account_id = $2
          AND e.workflow_state <> 'deleted'
          AND e.role IN ('teacher', 'ta', 'designer')
        LIMIT 1
        "#,
    )
    .bind(user_id)
    .bind(account_id)
    .fetch_optional(db)
    .await?;

    Ok(row.is_some())
}

/// [`can_read_account`] as a guard: `403 Forbidden` when the account may not
/// be read.
pub async fn require_read_account(
    db: &PgPool,
    user_id: i64,
    account_id: i64,
) -> Result<(), ApiError> {
    if can_read_account(db, user_id, account_id).await? {
        Ok(())
    } else {
        Err(ApiError::Forbidden)
    }
}

/// Whether the user may conclude or delete an enrollment.
///
/// Canvas `Enrollment#can_be_concluded_by`
/// (`app/models/enrollment.rb:1010-1015`): a student enrollment is concluded
/// with `manage_students`; every other enrollment needs
/// `allow_course_admin_actions`.
pub async fn can_conclude_enrollment(
    db: &PgPool,
    user_id: i64,
    course_id: i64,
    enrollment_role: RoleKind,
) -> Result<bool, ApiError> {
    let context = PermissionContext::Course { course_id };

    if enrollment_role == RoleKind::StudentEnrollment
        && can(db, user_id, &context, "manage_students").await?
    {
        return Ok(true);
    }

    can(db, user_id, &context, "allow_course_admin_actions").await
}

/// Whether the user may delete an enrollment.
///
/// Canvas `Enrollment#can_be_deleted_by`
/// (`app/models/enrollment.rb:1024-1030`): the granular `remove_*` permission
/// for the enrollment's own role, and — for an account admin — the right to
/// remove anybody. Removing *your own* enrollment additionally needs
/// `allow_course_admin_actions` on the course's account, because Canvas will
/// not let a course admin remove themselves.
pub async fn can_delete_enrollment(
    db: &PgPool,
    user_id: i64,
    course_id: i64,
    enrolled_user_id: i64,
    enrollment_role: RoleKind,
) -> Result<bool, ApiError> {
    let context = PermissionContext::Course { course_id };
    let permission = match enrollment_role {
        RoleKind::TeacherEnrollment => "remove_teacher_from_course",
        RoleKind::TaEnrollment => "remove_ta_from_course",
        RoleKind::DesignerEnrollment => "remove_designer_from_course",
        RoleKind::ObserverEnrollment => "remove_observer_from_course",
        _ => "remove_student_from_course",
    };

    let mut can_remove = can(db, user_id, &context, permission).await?;

    if can_remove && enrolled_user_id == user_id {
        let account_id = course_account_id(db, course_id).await?;
        if let Some(account_id) = account_id {
            let account_context = PermissionContext::Account { account_id };
            can_remove = can(db, user_id, &account_context, "allow_course_admin_actions").await?;
        }
    }

    Ok(can_remove)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_context_reports_its_kind_and_id() {
        let account = PermissionContext::Account { account_id: 7 };
        assert_eq!(account.kind(), ContextKind::Account);
        assert_eq!(account.id(), 7);

        let course = PermissionContext::Course { course_id: 9 };
        assert_eq!(course.kind(), ContextKind::Course);
        assert_eq!(course.id(), 9);

        let group = PermissionContext::Group { group_id: 11 };
        assert_eq!(group.kind(), ContextKind::Group);
        assert_eq!(group.id(), 11);
    }
}

#[cfg(test)]
mod corpus_tests {
    use super::*;
    use crate::rules::RoleKind;
    use std::sync::atomic::{AtomicI64, Ordering};

    /// The recorded corpus is the contract. These tests pin the decisions the
    /// recorded Canvas made for the core families, expressed against the
    /// shared layer.
    ///
    /// The shape is the one `tools/parity/seed_replay_db.py` writes: an
    /// account, a course in it, and a user enrolled as a teacher in that
    /// course. A teacher is not an account admin, so the account's write
    /// rights are denied, while the account's read rights — which Canvas
    /// grants to a course admin of one of the account's courses
    /// (`app/models/account.rb:1756-1758`) — are not.
    struct Scenario {
        pool: PgPool,
        account_id: i64,
        course_id: i64,
        user_id: i64,
    }

    static NEXT_ID: AtomicI64 = AtomicI64::new(0);

    impl Scenario {
        /// Seed the scenario, or `None` when there is no database to seed.
        async fn seed(pool: PgPool) -> Option<Self> {
            let base = 8_000_000_000_000i64 + NEXT_ID.fetch_add(1, Ordering::SeqCst) * 10;
            let account_id = base;
            let course_id = base + 1;
            let user_id = base + 2;

            sqlx::query(
                "INSERT INTO accounts (id, name, parent_account_id, workflow_state) \
                 VALUES ($1, $2, NULL, 'registered')",
            )
            .bind(account_id)
            .bind(format!("permission-layer account {account_id}"))
            .execute(&pool)
            .await
            .expect("seed account");

            sqlx::query(
                "INSERT INTO users (id, name, sortable_name, email, password_hash, role) \
                 VALUES ($1, $2, $2, $3, 'not-a-real-hash', 'teacher')",
            )
            .bind(user_id)
            .bind(format!("permission-layer user {user_id}"))
            .bind(format!("permission-layer-{user_id}@example.com"))
            .execute(&pool)
            .await
            .expect("seed user");

            sqlx::query(
                "INSERT INTO courses (id, name, course_code, account_id) \
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(course_id)
            .bind(format!("permission-layer course {course_id}"))
            .bind(format!("PLC{course_id}"))
            .bind(account_id)
            .execute(&pool)
            .await
            .expect("seed course");

            sqlx::query(
                "INSERT INTO enrollments (id, user_id, course_id, role, workflow_state) \
                 VALUES ($1, $2, $3, 'teacher', 'active')",
            )
            .bind(base + 3)
            .bind(user_id)
            .bind(course_id)
            .execute(&pool)
            .await
            .expect("seed enrollment");

            Some(Scenario {
                pool,
                account_id,
                course_id,
                user_id,
            })
        }

        async fn cleanup(&self) {
            let _ = sqlx::query("DELETE FROM enrollments WHERE course_id = $1")
                .bind(self.course_id)
                .execute(&self.pool)
                .await;
            let _ = sqlx::query("DELETE FROM courses WHERE id = $1")
                .bind(self.course_id)
                .execute(&self.pool)
                .await;
            let _ = sqlx::query("DELETE FROM users WHERE id = $1")
                .bind(self.user_id)
                .execute(&self.pool)
                .await;
            let _ = sqlx::query("DELETE FROM accounts WHERE id = $1")
                .bind(self.account_id)
                .execute(&self.pool)
                .await;
        }
    }

    /// A migrated database, or `None` when there is none.
    async fn pool() -> Option<PgPool> {
        let Ok(database_url) = std::env::var("DATABASE_URL") else {
            println!("SKIP: DATABASE_URL not set");
            return None;
        };
        let pool = match sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&database_url)
            .await
        {
            Ok(pool) => pool,
            Err(err) => {
                println!("SKIP: cannot connect to Postgres: {err}");
                return None;
            }
        };
        let ready: Option<(bool,)> = sqlx::query_as(
            r#"
            SELECT to_regclass('public.users') IS NOT NULL
               AND to_regclass('public.accounts') IS NOT NULL
               AND to_regclass('public.enrollments') IS NOT NULL
               AND to_regclass('public.role_overrides') IS NOT NULL
            "#,
        )
        .fetch_optional(&pool)
        .await
        .expect("probe schema");
        match ready {
            Some((true,)) => Some(pool),
            _ => {
                println!("SKIP: schema not migrated");
                None
            }
        }
    }

    #[tokio::test]
    async fn a_course_admin_may_read_the_account_but_not_manage_it() {
        let Some(pool) = pool().await else {
            return;
        };
        let Some(scenario) = Scenario::seed(pool).await else {
            return;
        };
        let account = PermissionContext::Account {
            account_id: scenario.account_id,
        };

        // Canvas answered 200 for GET /api/v1/accounts/6.
        assert!(
            can_read_account(&scenario.pool, scenario.user_id, scenario.account_id)
                .await
                .expect("read account")
        );

        // Canvas answered 403 for the account's settings and its course list.
        assert!(!can(
            &scenario.pool,
            scenario.user_id,
            &account,
            "manage_account_settings"
        )
        .await
        .expect("manage_account_settings"));
        assert!(!can(
            &scenario.pool,
            scenario.user_id,
            &account,
            "read_course_list"
        )
        .await
        .expect("read_course_list"));
        assert!(!can(
            &scenario.pool,
            scenario.user_id,
            &account,
            "manage_account_memberships"
        )
        .await
        .expect("manage_account_memberships"));
        // `manage_users_in_bulk` is gated on an account feature Canvas had
        // switched off, so the layer denies it.
        assert!(!can(
            &scenario.pool,
            scenario.user_id,
            &account,
            "manage_users_in_bulk"
        )
        .await
        .expect("manage_users_in_bulk"));

        scenario.cleanup().await;
    }

    #[tokio::test]
    async fn a_course_admin_holds_the_course_rights_canvas_granted() {
        let Some(pool) = pool().await else {
            return;
        };
        let Some(scenario) = Scenario::seed(pool).await else {
            return;
        };
        let course = PermissionContext::Course {
            course_id: scenario.course_id,
        };

        // Canvas answered 200 for the enrollment list.
        assert!(
            can(&scenario.pool, scenario.user_id, &course, "read_roster")
                .await
                .expect("read_roster")
        );
        assert!(require_any(
            &scenario.pool,
            scenario.user_id,
            &course,
            &["read_roster", "view_all_grades", "manage_grades"]
        )
        .await
        .is_ok());
        // The teacher may add a student and conclude their own enrollment.
        assert!(can(
            &scenario.pool,
            scenario.user_id,
            &course,
            "add_student_to_course"
        )
        .await
        .expect("add_student_to_course"));
        assert!(can(
            &scenario.pool,
            scenario.user_id,
            &course,
            "allow_course_admin_actions"
        )
        .await
        .expect("allow_course_admin_actions"));
        // ... but not the account-only rights.
        assert!(
            !can(&scenario.pool, scenario.user_id, &course, "manage_sis")
                .await
                .expect("manage_sis")
        );

        scenario.cleanup().await;
    }

    #[tokio::test]
    async fn an_enrollment_of_ones_own_is_not_deletable_by_its_own_course_admin() {
        let Some(pool) = pool().await else {
            return;
        };
        let Some(scenario) = Scenario::seed(pool).await else {
            return;
        };
        // Canvas answered 403 for PUT /api/v1/courses/1/enrollments/1/reactivate
        // and 200 for DELETE /api/v1/courses/1/enrollments/1.
        assert!(!can_delete_enrollment(
            &scenario.pool,
            scenario.user_id,
            scenario.course_id,
            scenario.user_id,
            RoleKind::TeacherEnrollment
        )
        .await
        .expect("delete own enrollment"));
        assert!(can_conclude_enrollment(
            &scenario.pool,
            scenario.user_id,
            scenario.course_id,
            RoleKind::TeacherEnrollment
        )
        .await
        .expect("conclude own enrollment"));

        scenario.cleanup().await;
    }

    #[tokio::test]
    async fn an_unknown_permission_fails_loudly() {
        let Some(pool) = pool().await else {
            return;
        };
        let course = PermissionContext::Course { course_id: 1 };
        let err = can(&pool, 1, &course, "not_a_canvas_permission")
            .await
            .expect_err("unknown permission must not resolve");
        assert!(matches!(err, ApiError::Db(_)));
    }
}
