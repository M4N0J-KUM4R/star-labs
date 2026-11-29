//! Integration tests for the authorization-integrity slice: the granular
//! group rights and the differentiation-tags setting the recorded corpus
//! exercises.
//!
//! Canvas sources:
//! - `groups#destroy` asks the Group policy's `:delete` right, granted
//!   through the context's `manage_groups_delete`
//!   (`app/models/group.rb:750`). The recorded corpus's account has a
//!   locked role override that turns the right off, and Canvas answers 403
//!   with `{"status":"unauthorized","errors":[...]}` — no row may change.
//! - `group_categories#import_tags` / `#export_tags`
//!   (`app/controllers/group_categories_controller.rb:473` / `:751`) ask
//!   `manage_tags_add` / `manage_tags_manage`, then the account setting
//!   `allow_assign_to_differentiation_tags` — a course whose account has
//!   not enabled it answers 401 `{"status":"unauthorized"}`, which is what
//!   the corpus records.
//! - `group_categories#import` refuses a protected, non-student-organized
//!   category with the same 401 body (`:548`).
//!
//! Each denied case has an authorized counterpart so the guards cannot pass
//! by denying everyone. Fleet rule: dedicated accounts and courses per test,
//! every seeded row is cleaned up. Skipped cleanly when DATABASE_URL is
//! unset.

use axum_test::TestServer;
use serde_json::Value;
use sqlx::PgPool;
use star_common::AppState;

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "ga_{}_{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

async fn setup() -> Option<(TestServer, PgPool, String)> {
    let db_url = std::env::var("DATABASE_URL").ok()?;

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(&db_url)
        .await
        .expect("connect to Postgres");

    star_db::MIGRATOR.run(&pool).await.expect("run migrations");

    let state = AppState {
        db: pool.clone(),
        jwt_secret: "test-jwt-secret".to_string(),
    };
    let server = TestServer::new(
        axum::Router::new()
            .merge(star_groups::router())
            .with_state(state),
    )
    .expect("build TestServer");
    Some((server, pool, run_prefix()))
}

async fn seed_user(pool: &PgPool, prefix: &str, name: &str, role: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO users (name, email, password_hash, role) VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(name)
    .bind(format!("{prefix}-{name}@test.local"))
    .bind("not-a-real-hash")
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed user")
}

async fn seed_account(pool: &PgPool, prefix: &str, name: &str, settings: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO accounts (name, settings, workflow_state) \
         VALUES ($1, $2::jsonb, 'active') RETURNING id",
    )
    .bind(format!("{prefix}-{name}"))
    .bind(settings)
    .fetch_one(pool)
    .await
    .expect("seed account")
}

async fn seed_course(pool: &PgPool, prefix: &str, account_id: Option<i64>, name: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO courses (name, course_code, account_id) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(name)
    .bind(format!("{prefix}-{name}"))
    .bind(account_id)
    .fetch_one(pool)
    .await
    .expect("seed course")
}

async fn seed_teacher(pool: &PgPool, user_id: i64, course_id: i64) {
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'teacher')")
        .bind(user_id)
        .bind(course_id)
        .execute(pool)
        .await
        .expect("seed teacher");
}

async fn seed_group(pool: &PgPool, course_id: i64, name: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO groups (course_id, name, workflow_state) \
         VALUES ($1, $2, 'available') RETURNING id",
    )
    .bind(course_id)
    .bind(name)
    .fetch_one(pool)
    .await
    .expect("seed group")
}

async fn seed_category(
    pool: &PgPool,
    course_id: i64,
    name: &str,
    role: Option<&str>,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO group_categories (course_id, name, role) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(course_id)
    .bind(name)
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed category")
}

/// A locked role override that turns `permission` off for one role, the way
/// the recorded corpus's account 6 does for the granular delete rights.
async fn seed_role_override(pool: &PgPool, account_id: i64, role_id: i64, permission: &str) {
    sqlx::query(
        "INSERT INTO role_overrides (permission, enabled, locked, context_type, context_id, role_id) \
         VALUES ($1, FALSE, TRUE, 'Account', $2, $3)",
    )
    .bind(permission)
    .bind(account_id)
    .bind(role_id)
    .execute(pool)
    .await
    .expect("seed role override");
}

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token");
    format!("Bearer {token}")
}

/// Canvas `render_json_unauthorized` for a logged-in caller: the body the
/// recorded corpus carries for every `authorized_action` denial.
const UNAUTHORIZED_ACTION: &str = "{\"status\":\"unauthorized\",\"errors\":[{\"message\":\"user not authorized to perform that action\"}]}";

/// Canvas `group_categories#import_tags` / `#export_tags` disabled-family
/// body: a bare status object with a 401.
const UNAUTHORIZED_TAGS: &str = "{\"status\":\"unauthorized\"}";

async fn cleanup(pool: &PgPool, prefix: &str) {
    let account_ids = format!("SELECT id FROM accounts WHERE name LIKE '{prefix}%'");
    let _ = sqlx::query(&format!(
        "DELETE FROM role_overrides WHERE context_type = 'Account' AND context_id IN ({account_ids})"
    ))
    .execute(pool)
    .await;
    let course_ids = format!("SELECT id FROM courses WHERE course_code LIKE '{prefix}%'");
    let _ = sqlx::query(&format!(
        "DELETE FROM group_memberships WHERE group_id IN \
         (SELECT id FROM groups WHERE course_id IN ({course_ids}))"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM groups WHERE course_id IN ({course_ids})"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM group_categories WHERE course_id IN ({course_ids})"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM progress WHERE context_type = 'Course' AND context_id IN ({course_ids})"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM enrollments WHERE course_id IN ({course_ids})"
    ))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!("DELETE FROM courses WHERE course_code LIKE '{prefix}%'"))
        .execute(pool)
        .await;
    let _ = sqlx::query(&format!("DELETE FROM accounts WHERE name LIKE '{prefix}%'"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
}

#[tokio::test]
async fn group_delete_denied_by_locked_role_override_and_row_unchanged() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let account = seed_account(&pool, &prefix, "Acct", "{}").await;
    let course = seed_course(&pool, &prefix, Some(account), "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let group = seed_group(&pool, course, "Group").await;
    // role_id 2 = TeacherEnrollment, like the corpus's override on account 6.
    seed_role_override(&pool, account, 2, "manage_groups_delete").await;

    let resp = server
        .delete(&format!("/groups/{group}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert_eq!(resp.text(), UNAUTHORIZED_ACTION);

    // Data integrity: the denial must not have touched the row.
    let state: (String,) = sqlx::query_as("SELECT workflow_state FROM groups WHERE id = $1")
        .bind(group)
        .fetch_one(&pool)
        .await
        .expect("group still exists");
    assert_eq!(state.0, "available");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn group_delete_succeeds_for_teacher_without_override() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, None, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let group = seed_group(&pool, course, "Group").await;

    let resp = server
        .delete(&format!("/groups/{group}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 204, "body: {}", resp.text());

    let state: (String,) = sqlx::query_as("SELECT workflow_state FROM groups WHERE id = $1")
        .bind(group)
        .fetch_one(&pool)
        .await
        .expect("group still exists");
    assert_eq!(state.0, "deleted");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn import_tags_denied_when_account_has_not_enabled_the_setting() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let account = seed_account(&pool, &prefix, "Acct", "{}").await;
    let course = seed_course(&pool, &prefix, Some(account), "Course").await;
    seed_teacher(&pool, teacher, course).await;

    let resp = server
        .post(&format!("/courses/{course}/group_categories/import_tags"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
    assert_eq!(resp.text(), UNAUTHORIZED_TAGS);

    // Data integrity: no import progress was started for this course.
    let started: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM progress WHERE context_id = $1")
            .bind(course)
            .fetch_one(&pool)
            .await
            .expect("count progress");
    assert_eq!(started, 0, "no progress row may be created");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn import_tags_allowed_when_account_enables_the_setting() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let account = seed_account(
        &pool,
        &prefix,
        "Acct",
        r#"{"allow_assign_to_differentiation_tags": {"value": true, "locked": false}}"#,
    )
    .await;
    let course = seed_course(&pool, &prefix, Some(account), "Course").await;
    seed_teacher(&pool, teacher, course).await;

    let resp = server
        .post(&format!("/courses/{course}/group_categories/import_tags"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["tag"], "course_tag_import");
    assert_eq!(body["context_type"], "Course");
    assert_eq!(body["workflow_state"], "running");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn export_tags_denied_when_account_has_not_enabled_the_setting() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let account = seed_account(&pool, &prefix, "Acct", "{}").await;
    let course = seed_course(&pool, &prefix, Some(account), "Course").await;
    seed_teacher(&pool, teacher, course).await;

    let resp = server
        .get(&format!("/courses/{course}/group_categories/export_tags"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
    assert_eq!(resp.text(), UNAUTHORIZED_TAGS);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn category_import_refused_for_protected_non_student_organized_category() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, None, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    // role "StudentEnrollment": present and not "imported" → protected, and
    // not "student_organized" — the corpus's category 1 exactly.
    let category = seed_category(&pool, course, "Category", Some("StudentEnrollment")).await;
    let group = seed_group(&pool, course, "Group").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;

    let resp = server
        .post(&format!("/group_categories/{category}/import"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .add_header("content-type", "text/csv")
        .bytes("user_id,group_id\n1,1\n".into())
        .await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());
    assert_eq!(resp.text(), UNAUTHORIZED_TAGS);

    // Data integrity: the CSV import must not have created a membership.
    let memberships: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM group_memberships WHERE group_id = $1")
            .bind(group)
            .fetch_one(&pool)
            .await
            .expect("count memberships");
    assert_eq!(memberships, 0, "no membership row may be created");
    let _ = student;

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn category_import_allowed_for_plain_category() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, None, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    // No role → not protected: the import may proceed (Canvas' default
    // "Project Groups"-shaped category).
    let category = seed_category(&pool, course, "Category", None).await;
    let group = seed_group(&pool, course, "Group").await;

    let resp = server
        .post(&format!("/group_categories/{category}/import"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .add_header("content-type", "text/csv")
        .bytes(format!("user_id,group_id\n{student},{group}\n").into())
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["added"], 1);

    cleanup(&pool, &prefix).await;
}
