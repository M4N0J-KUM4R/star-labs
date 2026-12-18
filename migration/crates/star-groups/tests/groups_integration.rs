//! Integration tests for star-groups.
//!
//! Exercises the real groups router (POST /courses/{courseId}/groups, POST
//! /groups/{groupId}/memberships) through axum-test against a real Postgres.
//!
//! Regression scope: every `SELECT 1 ...` existence probe in
//! star-groups/src/lib.rs must decode as (i32,), because Postgres types the
//! literal 1 as INT4. Decoding into (i64,) only fails when the probe finds a
//! row, so each test below uses an existing course/group/user: before the fix
//! these requests returned 500 instead of 201.
//!
//! Skipped cleanly when DATABASE_URL is not set. Run with:
//! DATABASE_URL=postgres://... cargo test -p star-groups

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use star_common::AppState;

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "grp-tests-{}-{}",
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

    star_db::run_migrations(&pool)
        .await
        .expect("run migrations");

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
    .bind(star_auth::hash_password("pw-test-1234").expect("hash"))
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed user")
}

async fn seed_course(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar("INSERT INTO courses (name, course_code) VALUES ($1, $2) RETURNING id")
        .bind(name)
        .bind(format!("{prefix}-{name}"))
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
        .expect("seed teacher enrollment");
}

async fn seed_group(pool: &PgPool, course_id: i64, name: &str) -> i64 {
    sqlx::query_scalar("INSERT INTO groups (course_id, name) VALUES ($1, $2) RETURNING id")
        .bind(course_id)
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("seed group")
}

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token");
    format!("Bearer {token}")
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query(
        "DELETE FROM groups WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM group_categories \
         WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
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

#[tokio::test]
async fn create_group_for_existing_course_succeeds() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;

    let resp = server
        .post(&format!("/courses/{course}/groups"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "name": "Study Group" }))
        .await;

    assert_eq!(resp.status_code(), 201, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["name"], "Study Group");
    assert_eq!(body["course_id"].as_i64(), Some(course));

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn create_membership_for_existing_group_and_user_succeeds() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let group = seed_group(&pool, course, &format!("{prefix}-Group")).await;

    let resp = server
        .post(&format!("/groups/{group}/memberships"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "user_id": student }))
        .await;

    assert_eq!(resp.status_code(), 201, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["user_id"].as_i64(), Some(student));
    assert_eq!(body["workflow_state"], "invited");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// PATCH /groups/{id} — Canvas emits both PATCH and PUT for updates
// ---------------------------------------------------------------------------

#[tokio::test]
async fn patch_group_updates_like_put() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let group = seed_group(&pool, course, &format!("{prefix}-PatchGroup")).await;
    sqlx::query("UPDATE groups SET description = 'original desc', join_level = 'parent_context_request' WHERE id = $1")
        .bind(group)
        .execute(&pool)
        .await
        .expect("seed group fields");

    // PATCH-style partial body: only name changes, like PUT's partial update.
    let resp = server
        .put(&format!("/groups/{group}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "name": "Patched Group" }))
        .await;

    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["name"], "Patched Group");
    assert_eq!(body["description"], "original desc");
    assert_eq!(body["join_level"], "parent_context_request");

    // Change persisted in the DB, same as PUT.
    let (name, join_level): (String, String) =
        sqlx::query_as("SELECT name, join_level FROM groups WHERE id = $1")
            .bind(group)
            .fetch_one(&pool)
            .await
            .expect("fetch group");
    assert_eq!(name, "Patched Group");
    assert_eq!(join_level, "parent_context_request");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn patch_group_requires_teacher_authz() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student')")
        .bind(student)
        .bind(course)
        .execute(&pool)
        .await
        .expect("seed student enrollment");
    let group = seed_group(&pool, course, &format!("{prefix}-Locked")).await;

    // Existing PUT authz applies to the PATCH alias too.
    let resp = server
        .put(&format!("/groups/{group}"))
        .json(&json!({ "name": "Anonymous Edit" }))
        .await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());

    let resp = server
        .put(&format!("/groups/{group}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "name": "Student Edit" }))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // Rejected patches leave the row untouched.
    let (name,): (String,) = sqlx::query_as("SELECT name FROM groups WHERE id = $1")
        .bind(group)
        .fetch_one(&pool)
        .await
        .expect("fetch group");
    assert_eq!(name, format!("{prefix}-Locked"));

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// Group categories — Canvas parity for GET/POST /courses/{courseId}/group_categories,
// GET/PUT/DELETE /group_categories/{id}, GET /group_categories/{id}/groups
// ---------------------------------------------------------------------------

async fn seed_category(pool: &PgPool, course_id: i64, name: &str, role: Option<&str>) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO group_categories (course_id, name, role) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(course_id)
    .bind(name)
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed group category")
}

async fn seed_group_in_category(
    pool: &PgPool,
    course_id: i64,
    category_id: i64,
    name: &str,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO groups (course_id, name, group_category_id) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(course_id)
    .bind(name)
    .bind(category_id)
    .fetch_one(pool)
    .await
    .expect("seed group in category")
}

#[tokio::test]
async fn group_category_crud_returns_canvas_shape() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student')")
        .bind(student)
        .bind(course)
        .execute(&pool)
        .await
        .expect("seed student enrollment");

    // Invalid enum values are rejected like Canvas (400, not 422).
    let resp = server
        .post(&format!("/courses/{course}/group_categories"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "name": "Bad", "self_signup": "sometimes" }))
        .await;
    assert_eq!(resp.status_code(), 400, "body: {}", resp.text());

    // Create returns the Canvas category shape.
    let resp = server
        .post(&format!("/courses/{course}/group_categories"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({
            "name": "Project Groups",
            "self_signup": "enabled",
            "group_limit": 3
        }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let category_id = body["id"].as_i64().expect("category id");
    assert_eq!(body["name"], "Project Groups");
    assert_eq!(body["context_type"], "Course");
    assert_eq!(body["course_id"].as_i64(), Some(course));
    assert_eq!(body["self_signup"], "enabled");
    assert_eq!(body["group_limit"].as_i64(), Some(3));
    assert_eq!(body["protected"], false);
    assert_eq!(body["allows_multiple_memberships"], false);

    // Canvas index requires manage-groups permission; students are forbidden.
    let resp = server
        .get(&format!("/courses/{course}/group_categories"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let list: Value = resp.json();
    assert_eq!(list.as_array().map(|a| a.len()), Some(1));

    let resp = server
        .get(&format!("/courses/{course}/group_categories"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // Show is readable by enrolled students and reports is_member.
    let resp = server
        .get(&format!("/group_categories/{category_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["is_member"], false);
    assert_eq!(body["self_signup"], "enabled");

    // Partial update keeps unspecified fields.
    let resp = server
        .put(&format!("/group_categories/{category_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "name": "Renamed Groups" }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["name"], "Renamed Groups");
    assert_eq!(body["self_signup"], "enabled");
    assert_eq!(body["group_limit"].as_i64(), Some(3));

    // create_group_count creates the groups inline (Canvas on create).
    let resp = server
        .post(&format!("/courses/{course}/group_categories"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "name": "Teams", "create_group_count": 2 }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let teams_id = body["id"].as_i64().expect("teams category id");

    let resp = server
        .get(&format!("/group_categories/{teams_id}/groups"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let groups: Value = resp.json();
    let groups = groups.as_array().expect("groups array");
    assert_eq!(groups.len(), 2);
    assert!(groups
        .iter()
        .all(|g| g["group_category_id"].as_i64() == Some(teams_id)));

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn delete_group_category_soft_deletes_it_and_protects_builtin_roles() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let category = seed_category(&pool, course, "Project Groups", None).await;
    let group = seed_group_in_category(&pool, course, category, "Group A").await;

    let resp = server
        .delete(&format!("/group_categories/{category}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    // Canvas destroy renders the category JSON (200), and destroys its groups.
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["id"].as_i64(), Some(category));

    let (category_state,): (String,) =
        sqlx::query_as("SELECT workflow_state FROM group_categories WHERE id = $1")
            .bind(category)
            .fetch_one(&pool)
            .await
            .expect("fetch category");
    assert_eq!(category_state, "deleted");
    let (group_state,): (String,) =
        sqlx::query_as("SELECT workflow_state FROM groups WHERE id = $1")
            .bind(group)
            .fetch_one(&pool)
            .await
            .expect("fetch group");
    assert_eq!(group_state, "deleted");

    let resp = server
        .get(&format!("/group_categories/{category}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    // Protected built-in roles cannot be deleted (Canvas 401 "unauthorized").
    let protected = seed_category(&pool, course, "Communities", Some("communities")).await;
    let resp = server
        .delete(&format!("/group_categories/{protected}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 401, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

// POST /group_categories/{id}/groups (Canvas groups#create, config/routes.rb:2129)
// shares its path with GET (group_categories#groups, config/routes.rb:2595).
// Regression: registering the POST under a differently named param
// ({groupCategoryId} vs {id}) panicked the router at startup.
#[tokio::test]
async fn create_group_in_category_shares_path_with_list_route() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let category = seed_category(&pool, course, "Study Groups", Some("student")).await;

    // Teacher creates a group inside the category (Canvas 201).
    let resp = server
        .post(&format!("/group_categories/{category}/groups"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "name": "Blue Team" }))
        .await;
    assert_eq!(resp.status_code(), 201, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["name"], "Blue Team");
    assert_eq!(body["group_category_id"].as_i64(), Some(category));
    assert_eq!(body["course_id"].as_i64(), Some(course));
    let group_id = body["id"].as_i64().expect("group id");

    // Creating groups in a category requires manage permissions.
    let resp = server
        .post(&format!("/group_categories/{category}/groups"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "name": "Nope" }))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // GET on the same path still lists the category's groups.
    let resp = server
        .get(&format!("/group_categories/{category}/groups"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let groups: Value = resp.json();
    let groups = groups.as_array().expect("groups array");
    assert!(groups.iter().any(|g| g["id"].as_i64() == Some(group_id)));

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// Canvas group users / invitations / files — GET/POST/DELETE /groups/{groupId}/users,
// POST /groups/{groupId}/invite, GET /groups/{groupId}/files,
// GET /users/self/groups
// ---------------------------------------------------------------------------

#[tokio::test]
async fn group_users_add_list_remove_and_bulk_delete() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let other = seed_user(&pool, &prefix, "Other", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let group = seed_group(&pool, course, &format!("{prefix}-Users")).await;

    // POST /groups/{groupId}/users creates the membership (Canvas 200).
    let resp = server
        .post(&format!("/groups/{group}/users"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "user_id": student }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["user_id"].as_i64(), Some(student));
    assert_eq!(body["workflow_state"], "invited");
    assert_eq!(body["just_created"], true);
    assert_eq!(body["moderator"], false);

    // Re-adding returns the existing membership, not a duplicate.
    let resp = server
        .post(&format!("/groups/{group}/users"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "user_id": student }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["just_created"], false);

    // Group members can read the roster (Canvas :read).
    let resp = server
        .get(&format!("/groups/{group}/users"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let users: Value = resp.json();
    let users = users.as_array().expect("users array");
    assert_eq!(users.len(), 1);
    assert_eq!(users[0]["id"].as_i64(), Some(student));
    // Canvas renders the user json (`lib/api/v1/user.rb:26-29`): the
    // attributes, the methods and the SIS keys -- and no membership state.
    assert!(users[0]["name"].is_string(), "users: {users:?}");
    assert!(users[0]["created_at"].is_string(), "users: {users:?}");
    assert!(users[0]["sortable_name"].is_string(), "users: {users:?}");
    assert!(users[0].get("workflow_state").is_none(), "users: {users:?}");

    // DELETE /groups/{groupId}/users/{userId} responds {"ok": true}.
    let resp = server
        .delete(&format!("/groups/{group}/users/{student}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["ok"], true);

    // Bulk delete via DELETE /groups/{groupId}/users { user_ids }.
    sqlx::query("INSERT INTO group_memberships (group_id, user_id, workflow_state) VALUES ($1, $2, 'accepted')")
        .bind(group)
        .bind(other)
        .execute(&pool)
        .await
        .expect("seed membership");
    let resp = server
        .delete(&format!("/groups/{group}/users"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "user_ids": [other] }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["deleted_user_ids"], json!([other]));
    assert_eq!(body["unauthorized_user_ids"], json!([]));

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn invite_creates_invited_membership_and_records_email() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let group = seed_group(&pool, course, &format!("{prefix}-Invite")).await;
    let email = format!("{prefix}-student@test.local");

    let resp = server
        .post(&format!("/groups/{group}/invite"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "invitees": [email, format!("{prefix}-nobody@test.local")] }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let memberships: Value = resp.json();
    let memberships = memberships.as_array().expect("memberships array");
    assert_eq!(memberships.len(), 1);
    assert_eq!(memberships[0]["user_id"].as_i64(), Some(student));
    assert_eq!(memberships[0]["workflow_state"], "invited");

    // Unmatched emails are recorded as pending invitations only.
    let (invitation_count,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM group_invitations WHERE group_id = $1")
            .bind(group)
            .fetch_one(&pool)
            .await
            .expect("count invitations");
    assert_eq!(invitation_count, 2);

    // Re-inviting returns the same membership (Canvas add_user semantics).
    let resp = server
        .post(&format!("/groups/{group}/invite"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "invitees": [email] }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let memberships: Value = resp.json();
    assert_eq!(memberships.as_array().map(|a| a.len()), Some(1));

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn self_groups_and_group_file_metadata_are_member_scoped() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let outsider = seed_user(&pool, &prefix, "Outsider", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let group = seed_group(&pool, course, &format!("{prefix}-Self")).await;
    sqlx::query("INSERT INTO group_memberships (group_id, user_id, workflow_state) VALUES ($1, $2, 'accepted')")
        .bind(group)
        .bind(student)
        .execute(&pool)
        .await
        .expect("seed membership");
    sqlx::query("INSERT INTO group_files (group_id, filename) VALUES ($1, 'week1.pdf')")
        .bind(group)
        .execute(&pool)
        .await
        .expect("seed group file");

    let resp = server
        .get("/users/self/groups")
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let groups: Value = resp.json();
    let groups = groups.as_array().expect("groups array");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["id"].as_i64(), Some(group));

    // Account-level filter excludes course groups.
    let resp = server
        .get("/users/self/groups?context_type=Account")
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body.as_array().map(|groups| groups.len()), Some(0));

    // Members read group file metadata; display_name falls back to filename.
    let resp = server
        .get(&format!("/groups/{group}/files"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let files: Value = resp.json();
    let files = files.as_array().expect("files array");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["filename"], "week1.pdf");
    assert_eq!(files[0]["display_name"], "week1.pdf");
    assert_eq!(files[0]["group_id"].as_i64(), Some(group));

    // Non-members cannot read the group's files.
    let resp = server
        .get(&format!("/groups/{group}/files"))
        .add_header(axum::http::header::AUTHORIZATION, auth(outsider, "student"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// C4: POST /courses/{courseId}/group_categories/bulk_manage_differentiation_tag
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bulk_manage_differentiation_tag_forbidden_for_student() {
    let (server, pool, prefix) = setup().await.expect("setup");
    let teacher = seed_user(&pool, &prefix, "teacher", "admin").await;
    let student = seed_user(&pool, &prefix, "student", "student").await;
    let course = seed_course(&pool, &prefix, "c1").await;
    seed_teacher(&pool, teacher, course).await;

    // Create a diff-tag category in this course.
    let gc: (i64,) = sqlx::query_as(
        "INSERT INTO group_categories (course_id, name, non_collaborative) VALUES ($1, $2, true) RETURNING id",
    )
    .bind(course)
    .bind("Diff Tag 1")
    .fetch_one(&pool)
    .await
    .expect("seed diff tag category");

    let payload = json!({
        "operations": { "create": [{ "name": "Group A" }] },
        "group_category": { "id": gc.0 }
    });

    // Student → 403.
    let resp = server
        .post(&format!(
            "/courses/{course}/group_categories/bulk_manage_differentiation_tag"
        ))
        .json(&payload)
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn bulk_manage_differentiation_tag_creates_and_updates_groups() {
    let (server, pool, prefix) = setup().await.expect("setup");
    let teacher = seed_user(&pool, &prefix, "teacher", "admin").await;
    let course = seed_course(&pool, &prefix, "c1").await;
    seed_teacher(&pool, teacher, course).await;

    // Create diff-tag category.
    let gc: (i64,) = sqlx::query_as(
        "INSERT INTO group_categories (course_id, name, non_collaborative) VALUES ($1, $2, true) RETURNING id",
    )
    .bind(course)
    .bind("Diff Tag 1")
    .fetch_one(&pool)
    .await
    .expect("seed diff tag category");

    // Teacher: create groups via bulk_manage.
    let payload = json!({
        "operations": {
            "create": [{ "name": "Morning Group" }, { "name": "Afternoon Group" }],
            "update": [],
            "delete": []
        },
        "group_category": { "id": gc.0 }
    });

    let resp = server
        .post(&format!(
            "/courses/{course}/group_categories/bulk_manage_differentiation_tag"
        ))
        .json(&payload)
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let created = body["created"].as_array().expect("created array");
    assert_eq!(created.len(), 2);

    // Update a group name.
    let group_id = created[0]["id"].as_i64().unwrap();
    let update_payload = json!({
        "operations": {
            "create": [],
            "update": [{ "id": group_id, "name": "Morning Group Renamed" }],
            "delete": []
        },
        "group_category": { "id": gc.0 }
    });
    let resp = server
        .post(&format!(
            "/courses/{course}/group_categories/bulk_manage_differentiation_tag"
        ))
        .json(&update_payload)
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["updated"][0]["name"], "Morning Group Renamed");

    // Delete a group.
    let delete_payload = json!({
        "operations": {
            "create": [],
            "update": [],
            "delete": [{ "id": group_id }]
        },
        "group_category": { "id": gc.0 }
    });
    let resp = server
        .post(&format!(
            "/courses/{course}/group_categories/bulk_manage_differentiation_tag"
        ))
        .json(&delete_payload)
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["deleted"].as_array().unwrap().len(), 1);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn bulk_manage_differentiation_tag_rejects_non_collaborative() {
    let (server, pool, prefix) = setup().await.expect("setup");
    let teacher = seed_user(&pool, &prefix, "teacher", "admin").await;
    let course = seed_course(&pool, &prefix, "c1").await;
    seed_teacher(&pool, teacher, course).await;

    // Create a regular (collaborative) category — not a diff tag.
    let gc: (i64,) = sqlx::query_as(
        "INSERT INTO group_categories (course_id, name, non_collaborative) VALUES ($1, $2, false) RETURNING id",
    )
    .bind(course)
    .bind("Regular Group")
    .fetch_one(&pool)
    .await
    .expect("seed category");

    let payload = json!({
        "operations": { "create": [{ "name": "Group A" }] },
        "group_category": { "id": gc.0 }
    });

    let resp = server
        .post(&format!(
            "/courses/{course}/group_categories/bulk_manage_differentiation_tag"
        ))
        .json(&payload)
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "admin"))
        .await;
    assert_eq!(resp.status_code(), 400, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// C5: POST /courses/{courseId}/group_categories/import_tags
// ---------------------------------------------------------------------------

#[tokio::test]
async fn import_tags_returns_progress_for_teacher() {
    let (server, pool, prefix) = setup().await.expect("setup");
    let teacher = seed_user(&pool, &prefix, "teacher", "admin").await;
    let course = seed_course(&pool, &prefix, "c1").await;
    seed_teacher(&pool, teacher, course).await;
    // Canvas answers the tags import only for an account that enabled
    // `allow_assign_to_differentiation_tags` (default false) — the test's
    // authorizing account.
    let account: i64 = sqlx::query_scalar(
        "INSERT INTO accounts (name, settings, workflow_state) \
         VALUES ($1, '{\"allow_assign_to_differentiation_tags\": {\"value\": true, \"locked\": false}}'::jsonb, 'active') RETURNING id",
    )
    .bind(format!("{prefix}-acct"))
    .fetch_one(&pool)
    .await
    .expect("seed account");
    sqlx::query("UPDATE courses SET account_id = $1 WHERE id = $2")
        .bind(account)
        .bind(course)
        .execute(&pool)
        .await
        .expect("attach account");

    let resp = server
        .post(&format!("/courses/{course}/group_categories/import_tags"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["workflow_state"], "running");
    assert_eq!(body["tag"], "course_tag_import");
    assert!(body["id"].is_number(), "progress id present");

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn import_tags_forbidden_for_student() {
    let (server, pool, prefix) = setup().await.expect("setup");
    let teacher = seed_user(&pool, &prefix, "teacher", "admin").await;
    let student = seed_user(&pool, &prefix, "student", "student").await;
    let course = seed_course(&pool, &prefix, "c1").await;
    seed_teacher(&pool, teacher, course).await;

    let resp = server
        .post(&format!("/courses/{course}/group_categories/import_tags"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// C6: GET /courses/{courseId}/group_categories/export_tags
// ---------------------------------------------------------------------------

#[tokio::test]
async fn export_tags_returns_csv_for_teacher() {
    let (server, pool, prefix) = setup().await.expect("setup");
    let teacher = seed_user(&pool, &prefix, "teacher", "admin").await;
    let student = seed_user(&pool, &prefix, "student", "student").await;
    let course = seed_course(&pool, &prefix, "c1").await;
    seed_teacher(&pool, teacher, course).await;
    // Canvas answers the tags export only for an account that enabled
    // `allow_assign_to_differentiation_tags` (default false) — the test's
    // authorizing account.
    let account: i64 = sqlx::query_scalar(
        "INSERT INTO accounts (name, settings, workflow_state) \
         VALUES ($1, '{\"allow_assign_to_differentiation_tags\": {\"value\": true, \"locked\": false}}'::jsonb, 'active') RETURNING id",
    )
    .bind(format!("{prefix}-acct"))
    .fetch_one(&pool)
    .await
    .expect("seed account");
    sqlx::query("UPDATE courses SET account_id = $1 WHERE id = $2")
        .bind(account)
        .bind(course)
        .execute(&pool)
        .await
        .expect("attach account");
    sqlx::query("INSERT INTO enrollments (user_id, course_id, role) VALUES ($1, $2, 'student')")
        .bind(student)
        .bind(course)
        .execute(&pool)
        .await
        .expect("seed student enrollment");

    let resp = server
        .get(&format!("/courses/{course}/group_categories/export_tags"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "admin"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(
        resp.headers()
            .get("content-type")
            .map(|v| v.to_str().unwrap()),
        Some("text/csv")
    );
    assert!(
        resp.headers()
            .get("content-disposition")
            .map(|v| v.to_str().unwrap())
            .unwrap_or("")
            .contains("Tags.csv"),
        "content-disposition should contain Tags.csv"
    );
    // CSV must have header row.
    let text = resp.text();
    assert!(
        text.starts_with("name,canvas_user_id,login_id"),
        "header row must match export_tags_headers: {}",
        text
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn export_tags_forbidden_for_student() {
    let (server, pool, prefix) = setup().await.expect("setup");
    let teacher = seed_user(&pool, &prefix, "teacher", "admin").await;
    let student = seed_user(&pool, &prefix, "student", "student").await;
    let course = seed_course(&pool, &prefix, "c1").await;
    seed_teacher(&pool, teacher, course).await;

    let resp = server
        .get(&format!("/courses/{course}/group_categories/export_tags"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// POST /groups/{groupId}/preview_html — auth check
// ---------------------------------------------------------------------------

// Canvas groups#preview_html (config/routes.rb:2128) is guarded by
// `authorized_action(@group, @current_user, :read)` (groups_controller.rb,
// preview_html action). Canvas's own API specs show a teacher of the group's
// course — without being a group member — succeeding
// (spec/apis/v1/groups_api_spec.rb, "/preview_html" → "sanitizes html and
// process links"), while a user with no enrollment and no membership is
// forbidden (same spec, "requires permission to preview" → 403).
#[tokio::test]
async fn preview_html_allows_course_teacher_but_forbids_unaffiliated_user() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let group = seed_group(&pool, course, &format!("{prefix}-PreviewGroup")).await;
    // Teacher is enrolled as teacher but not a group member: Canvas still
    // grants group :read through the course context, so preview succeeds.
    let resp = server
        .post(&format!("/groups/{group}/preview_html"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "html": "<p>test</p>" }))
        .await;
    assert_eq!(
        resp.status_code(),
        200,
        "course teacher should get 200: {}",
        resp.text()
    );
    let body: Value = resp.json();
    assert_eq!(
        body.get("html").and_then(|v| v.as_str()),
        Some("<p>test</p>")
    );

    // Student is not enrolled in the course and not a group member: 403,
    // like Canvas's "requires permission to preview" spec.
    let resp = server
        .post(&format!("/groups/{group}/preview_html"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "html": "<p>test</p>" }))
        .await;
    assert_eq!(
        resp.status_code(),
        403,
        "unaffiliated user should get 403: {}",
        resp.text()
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn preview_html_succeeds_for_group_member() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let group = seed_group(&pool, course, &format!("{prefix}-PreviewGroup2")).await;
    // Add student as a group membership.
    sqlx::query("INSERT INTO group_memberships (group_id, user_id, workflow_state) VALUES ($1, $2, 'invited')")
        .bind(group)
        .bind(student)
        .execute(&pool)
        .await
        .expect("seed group membership");

    let resp = server
        .post(&format!("/groups/{group}/preview_html"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "html": "<p>hello</p>" }))
        .await;
    assert_eq!(
        resp.status_code(),
        200,
        "member should get 200: {}",
        resp.text()
    );
    let body: Value = resp.json();
    assert_eq!(
        body.get("html").and_then(|v| v.as_str()),
        Some("<p>hello</p>")
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn get_membership_returns_membership_with_user() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let group = seed_group(&pool, course, &format!("{prefix}-Group")).await;

    // Create membership
    let resp = server
        .post(&format!("/groups/{group}/memberships"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "user_id": student }))
        .await;
    assert_eq!(resp.status_code(), 201, "body: {}", resp.text());
    let created: Value = resp.json();
    let membership_id = created["id"].as_i64().expect("membership id");

    // Teacher reads the membership
    let resp = server
        .get(&format!("/groups/{group}/memberships/{membership_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["id"].as_i64(), Some(membership_id));
    assert_eq!(body["user_id"].as_i64(), Some(student));
    assert_eq!(body["group_id"].as_i64(), Some(group));
    assert!(body["user_name"].is_string());
    assert!(body["user_email"].is_string());
    assert!(body["moderator"].is_boolean());

    // The member themselves can also read their own membership
    let resp = server
        .get(&format!("/groups/{group}/memberships/{membership_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    // Outsider cannot read
    let outsider = seed_user(&pool, &prefix, "Outsider", "student").await;
    let resp = server
        .get(&format!("/groups/{group}/memberships/{membership_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(outsider, "student"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn get_membership_by_user_returns_membership() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let group = seed_group(&pool, course, &format!("{prefix}-Group")).await;

    // Create membership
    let resp = server
        .post(&format!("/groups/{group}/memberships"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "user_id": student }))
        .await;
    assert_eq!(resp.status_code(), 201, "body: {}", resp.text());

    // GET by user id
    let resp = server
        .get(&format!("/groups/{group}/users/{student}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["user_id"].as_i64(), Some(student));
    assert_eq!(body["group_id"].as_i64(), Some(group));

    // "self" resolves to the authenticated user
    let resp = server
        .get(&format!("/groups/{group}/users/self"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["user_id"].as_i64(), Some(student));

    // Non-existent user returns 404
    let resp = server
        .get(&format!("/groups/{group}/users/99999999"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn update_membership_accepts_and_sets_moderator() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_teacher(&pool, teacher, course).await;
    let group = seed_group(&pool, course, &format!("{prefix}-Group")).await;

    // Create membership (invited state)
    let resp = server
        .post(&format!("/groups/{group}/memberships"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "user_id": student }))
        .await;
    assert_eq!(resp.status_code(), 201, "body: {}", resp.text());
    let created: Value = resp.json();
    let membership_id = created["id"].as_i64().expect("membership id");
    assert_eq!(created["workflow_state"], "invited");

    // Accept the membership (teacher promotes to accepted)
    let resp = server
        .put(&format!("/groups/{group}/memberships/{membership_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "workflow_state": "accepted" }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["workflow_state"], "accepted");

    // Set moderator flag
    let resp = server
        .put(&format!("/groups/{group}/memberships/{membership_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "moderator": true }))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["moderator"], true);

    // Non-teacher cannot accept a membership (not owner)
    let outsider = seed_user(&pool, &prefix, "Outsider", "student").await;
    let resp = server
        .put(&format!("/groups/{group}/memberships/{membership_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(outsider, "student"))
        .json(&json!({ "workflow_state": "accepted" }))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // Cannot set invalid workflow_state
    let resp = server
        .put(&format!("/groups/{group}/memberships/{membership_id}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "workflow_state": "invalid_state" }))
        .await;
    assert_eq!(resp.status_code(), 400, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}
