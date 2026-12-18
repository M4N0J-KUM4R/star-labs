//! Integration tests for the shared user-scope read rule.
//!
//! Canvas decides a user-scoped read (another user's files, folders or
//! course list) in the TARGET user's policy
//! (`app/models/user.rb:1469-1533`): the caller may read it when the
//! caller IS that user, or when the caller holds `:manage_user_logins` over
//! one of the accounts the target user is associated with
//! (`check_accounts_right?`, `app/models/user.rb:1406-1409`).
//!
//! The port's `users.role` marker cannot express the second case — Canvas
//! has no `users.role` column at all, and the account admin lives in
//! `account_users` (`role = 'admin'` in the port's vocabulary). These tests
//! pin the rule in BOTH directions:
//!
//! * the account admin of the account the target belongs to MAY read it;
//! * a student, and a user from another account, are refused.
//!
//! The oracle confirms the same answers: with the parity account admin,
//! `GET /api/v1/users/3/folders`, `/users/3/files` and `/users/3/courses`
//! answer 200, and with the parity student they answer 403.
//!
//! Skipped cleanly when DATABASE_URL is not set; uses a unique per-run
//! prefix plus full teardown so repeat runs against a shared DB are safe.

use sqlx::PgPool;
use star_permissions::PermissionContext;

async fn pool() -> Option<PgPool> {
    let db_url = std::env::var("DATABASE_URL").ok()?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(&db_url)
        .await
        .expect("connect to Postgres");
    star_db::run_migrations(&pool)
        .await
        .expect("run migrations");
    Some(pool)
}

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "usr_{}_{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

async fn seed_user(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO users (name, email, password_hash, role) \
         VALUES ($1, $2, 'not-a-real-hash', 'teacher') RETURNING id",
    )
    .bind(name)
    .bind(format!("{prefix}-{name}@test.local"))
    .fetch_one(pool)
    .await
    .expect("seed user")
}

async fn seed_account(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO accounts (name, workflow_state) VALUES ($1, 'active') RETURNING id",
    )
    .bind(format!("{prefix}-{name}"))
    .fetch_one(pool)
    .await
    .expect("seed account")
}

/// The account admin of `account_id`.
async fn seed_account_admin(pool: &PgPool, account_id: i64, user_id: i64) {
    sqlx::query(
        "INSERT INTO account_users (account_id, user_id, role, workflow_state) \
         VALUES ($1, $2, 'admin', 'active')",
    )
    .bind(account_id)
    .bind(user_id)
    .execute(pool)
    .await
    .expect("seed account membership");
}

/// A course of `account_id`, with `user_id` enrolled as a student.
async fn seed_course_with_student(pool: &PgPool, account_id: i64, user_id: i64) -> i64 {
    let course_id: i64 = sqlx::query_scalar(
        "INSERT INTO courses (name, course_code, account_id, workflow_state) \
         VALUES ('scope course', 'SCOPE', $1, 'available') RETURNING id",
    )
    .bind(account_id)
    .fetch_one(pool)
    .await
    .expect("seed course");

    sqlx::query(
        "INSERT INTO enrollments (user_id, course_id, role, type, workflow_state) \
         VALUES ($1, $2, 'student', 'StudentEnrollment', 'active')",
    )
    .bind(user_id)
    .bind(course_id)
    .execute(pool)
    .await
    .expect("seed enrollment");

    course_id
}

/// Delete every row created by this run, in FK-safe order.
async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query(
        "DELETE FROM enrollments WHERE course_id IN \
         (SELECT id FROM courses WHERE name = 'scope course' AND account_id IN \
          (SELECT id FROM accounts WHERE name LIKE $1))",
    )
    .bind(format!("{prefix}-%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM account_users WHERE account_id IN \
         (SELECT id FROM accounts WHERE name LIKE $1)",
    )
    .bind(format!("{prefix}-%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM courses WHERE name = 'scope course' AND account_id IN \
         (SELECT id FROM accounts WHERE name LIKE $1)",
    )
    .bind(format!("{prefix}-%"))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM accounts WHERE name LIKE $1")
        .bind(format!("{prefix}-%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
}

/// The allowed direction: the account admin of the account the target user
/// belongs to may read the target user's scope.
#[tokio::test]
async fn the_account_admin_may_read_another_users_scope() {
    let Some(pool) = pool().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let prefix = run_prefix();

    let account_id = seed_account(&pool, &prefix, "acct").await;
    let admin_id = seed_user(&pool, &prefix, "admin").await;
    let target_id = seed_user(&pool, &prefix, "target").await;
    seed_account_admin(&pool, account_id, admin_id).await;
    seed_course_with_student(&pool, account_id, target_id).await;

    assert!(
        star_permissions::check::can_read_user_scope(&pool, admin_id, target_id, &[])
            .await
            .expect("can_read_user_scope"),
        "the account admin of the target's account may read the target's scope"
    );

    cleanup(&pool, &prefix).await;
}

/// The denied direction: a student, and a user from another account, are
/// refused the target's scope.
#[tokio::test]
async fn a_student_and_an_outsider_may_not_read_another_users_scope() {
    let Some(pool) = pool().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let prefix = run_prefix();

    let account_id = seed_account(&pool, &prefix, "acct").await;
    let other_account_id = seed_account(&pool, &prefix, "other").await;
    let admin_id = seed_user(&pool, &prefix, "admin").await;
    let target_id = seed_user(&pool, &prefix, "target").await;
    let student_id = seed_user(&pool, &prefix, "student").await;
    let outsider_id = seed_user(&pool, &prefix, "outsider").await;
    seed_account_admin(&pool, account_id, admin_id).await;
    seed_course_with_student(&pool, account_id, target_id).await;
    // The student sits in the same course as the target.
    sqlx::query(
        "INSERT INTO enrollments (user_id, course_id, role, type, workflow_state) \
         SELECT $1, id, 'student', 'StudentEnrollment', 'active' FROM courses \
         WHERE name = 'scope course' AND account_id = $2",
    )
    .bind(student_id)
    .bind(account_id)
    .execute(&pool)
    .await
    .expect("seed student enrollment");

    for (label, caller) in [("student", student_id), ("outsider", outsider_id)] {
        assert!(
            !star_permissions::check::can_read_user_scope(&pool, caller, target_id, &[])
                .await
                .expect("can_read_user_scope"),
            "the {label} may not read another user's scope"
        );
        assert!(
            !star_permissions::check::can_read_user_scope(
                &pool,
                caller,
                target_id,
                &["read_roster", "manage_students"]
            )
            .await
            .expect("can_read_user_scope"),
            "the {label} may not read another user's scope with the extra rights either"
        );
    }

    // The account admin of ANOTHER account is refused too.
    seed_account_admin(&pool, other_account_id, outsider_id).await;
    assert!(
        !star_permissions::check::can_read_user_scope(&pool, outsider_id, target_id, &[])
            .await
            .expect("can_read_user_scope"),
        "the admin of an unrelated account may not read the target's scope"
    );

    cleanup(&pool, &prefix).await;
}

/// The target user reads its own scope.
#[tokio::test]
async fn a_user_may_read_its_own_scope() {
    let Some(pool) = pool().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let prefix = run_prefix();

    let account_id = seed_account(&pool, &prefix, "acct").await;
    let target_id = seed_user(&pool, &prefix, "target").await;
    seed_course_with_student(&pool, account_id, target_id).await;

    assert!(
        star_permissions::check::can_read_user_scope(&pool, target_id, target_id, &[])
            .await
            .expect("can_read_user_scope"),
        "a user may read its own scope"
    );

    cleanup(&pool, &prefix).await;
}

/// The account-scoped right the account roster asks for: `read_roster` on
/// the account itself. The account admin holds it; a student does not.
#[tokio::test]
async fn read_roster_is_the_accounts_own_right() {
    let Some(pool) = pool().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let prefix = run_prefix();

    let account_id = seed_account(&pool, &prefix, "acct").await;
    let admin_id = seed_user(&pool, &prefix, "admin").await;
    let student_id = seed_user(&pool, &prefix, "student").await;
    seed_account_admin(&pool, account_id, admin_id).await;

    let context = PermissionContext::Account { account_id };
    assert!(
        star_permissions::check::can(&pool, admin_id, &context, "read_roster")
            .await
            .expect("can"),
        "the account admin holds read_roster on its own account"
    );
    assert!(
        !star_permissions::check::can(&pool, student_id, &context, "read_roster")
            .await
            .expect("can"),
        "a student does not hold read_roster on an account"
    );

    cleanup(&pool, &prefix).await;
}
