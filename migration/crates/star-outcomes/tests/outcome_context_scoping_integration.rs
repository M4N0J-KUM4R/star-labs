//! Context scoping for the global outcome-group GET and the course
//! outcome-group DELETE (ledger OUT-01).
//!
//! Canvas scopes **every** outcome-group lookup to the context in the URL.
//! `context_outcome_groups` is
//! `LearningOutcomeGroup.for_context(@context).active`
//! (`app/models/learning_outcome_group.rb:302-304`), and
//! `course.learning_outcome_groups` / `account.learning_outcome_groups` are
//! `has_many :learning_outcome_groups, as: :context`
//! (`lib/learning_outcome_context.rb:26`). Two consequences this suite pins
//! down:
//!
//! 1. `GET /global/outcome_groups/{id}/outcomes` reads the **global scope
//!    only** — `LearningOutcomeGroup.global`, the groups whose `context_id` is
//!    NULL (`app/models/learning_outcome_group.rb:298`). A group that belongs
//!    to a course or to an account is 404: the global route cannot read across
//!    contexts, and the course route cannot read the global scope either.
//!
//! 2. `DELETE /courses/{course_id}/outcome_groups/{id}` only reaches a group
//!    whose context is that course, and it refuses a group that has **no
//!    parent** — the context's root — with `400` and the body `"error"`
//!    (`app/controllers/outcome_groups_api_controller.rb:313-320`):
//!
//!    ```ruby
//!    @outcome_group = context_outcome_groups.find(params[:id])
//!    if @outcome_group.learning_outcome_group_id.nil?
//!      render json: "error".to_json, status: :bad_request
//!!      return
//!    end
//!    ```
//!
//!    The refusal happens before the destroy, so the group and its outcome
//!    links are still there afterwards.
//!
//! The suite also runs the two behaviours in **both orders** — the GET first
//! and the DELETE first — and across **tenants**: a group that belongs to one
//! account or course must not be reachable or deletable through another's
//! path.
//!
//! Skipped cleanly when DATABASE_URL is not set.

use axum_test::TestServer;
use serde_json::Value;
use sqlx::PgPool;
use star_common::AppState;

const JWT_SECRET: &str = "test-jwt-secret";

fn run_prefix() -> String {
    // The counter makes the prefix unique inside the process: two tests that
    // start in the same millisecond would otherwise seed the same email and
    // collide on the users' unique key.
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "outscope-tests-{}-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis(),
        n
    )
}

async fn setup() -> Option<(TestServer, PgPool, String)> {
    let db_url = std::env::var("DATABASE_URL").ok()?;
    if db_url.trim().is_empty() {
        println!("SKIP: DATABASE_URL is not set");
        return None;
    }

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
        jwt_secret: JWT_SECRET.to_string(),
    };
    let server =
        TestServer::new(star_outcomes::router().with_state(state)).expect("build TestServer");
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

async fn seed_account(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar("INSERT INTO accounts (name) VALUES ($1) RETURNING id")
        .bind(format!("{prefix}-{name}"))
        .fetch_one(pool)
        .await
        .expect("seed account")
}

async fn seed_account_admin(pool: &PgPool, account_id: i64, user_id: i64) {
    sqlx::query("INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'admin')")
        .bind(account_id)
        .bind(user_id)
        .execute(pool)
        .await
        .expect("seed account admin");
}

async fn seed_course(pool: &PgPool, prefix: &str, account_id: i64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO courses (name, course_code, account_id) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(format!("{prefix}-course"))
    .bind(format!("{prefix}-course"))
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
        .expect("seed teacher enrollment");
}

/// A group in a context.
///
/// `parent` is `None` for a context's **root** group — the group Canvas
/// refuses to delete — and the root's id for a child.
async fn seed_group(
    pool: &PgPool,
    prefix: &str,
    label: &str,
    context_type: &str,
    context_id: Option<i64>,
    course_id: Option<i64>,
    parent: Option<i64>,
) -> i64 {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO outcome_groups
            (course_id, context_type, context_id, parent_outcome_group_id, title)
         VALUES ($1, $2, $3, $4, $5)
         RETURNING id",
    )
    .bind(course_id)
    .bind(context_type)
    .bind(context_id)
    .bind(parent)
    .bind(format!("{prefix} {label}"))
    .fetch_one(pool)
    .await
    .expect("seed group");
    id
}

async fn seed_outcome(pool: &PgPool, prefix: &str, label: &str) -> i64 {
    sqlx::query_scalar("INSERT INTO learning_outcomes (title) VALUES ($1) RETURNING id")
        .bind(format!("{prefix} {label}"))
        .fetch_one(pool)
        .await
        .expect("seed outcome")
}

async fn seed_link(
    pool: &PgPool,
    outcome_id: i64,
    group_id: i64,
    context_type: &str,
    context_id: Option<i64>,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO outcome_links (outcome_id, outcome_group_id, context_type, context_id)
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(outcome_id)
    .bind(group_id)
    .bind(context_type)
    .bind(context_id)
    .fetch_one(pool)
    .await
    .expect("seed outcome link")
}

/// The group's workflow state, as the row still stands.
async fn group_state(pool: &PgPool, group_id: i64) -> Option<String> {
    sqlx::query_scalar("SELECT workflow_state FROM outcome_groups WHERE id = $1")
        .bind(group_id)
        .fetch_optional(pool)
        .await
        .expect("read the group state")
}

/// How many active outcome links the group still has.
async fn active_link_count(pool: &PgPool, group_id: i64) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM outcome_links WHERE outcome_group_id = $1 AND workflow_state = 'active'",
    )
    .bind(group_id)
    .fetch_one(pool)
    .await
    .expect("count the group's links")
}

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, JWT_SECRET).expect("mint token");
    format!("Bearer {token}")
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query(
        "DELETE FROM outcome_links WHERE outcome_id IN \
         (SELECT id FROM learning_outcomes WHERE title LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM learning_outcomes WHERE title LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM outcome_groups WHERE title LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
    let _ = sqlx::query(
        "DELETE FROM enrollments WHERE course_id IN \
         (SELECT id FROM courses WHERE course_code LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
    let _ = sqlx::query(
        "DELETE FROM account_users WHERE user_id IN \
         (SELECT id FROM users WHERE email LIKE $1)",
    )
    .bind(format!("{prefix}%@test.local"))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM accounts WHERE name LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
}

// ---------------------------------------------------------------------------
// The global outcome-group GET reads only the global scope
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_global_outcome_group_get_reads_only_the_global_scope() {
    let Some((server, pool, prefix)) = setup().await else {
        return;
    };

    let account_a = seed_account(&pool, &prefix, "AcctA").await;
    let account_b = seed_account(&pool, &prefix, "AcctB").await;
    let course_a = seed_course(&pool, &prefix, account_a).await;
    let course_b = seed_course(&pool, &prefix, account_b).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    seed_teacher(&pool, teacher, course_a).await;
    seed_teacher(&pool, teacher, course_b).await;
    seed_account_admin(&pool, account_a, teacher).await;
    seed_account_admin(&pool, account_b, teacher).await;

    // A course's root group, an account's group and a global group — each with
    // one outcome link, so a leak would be visible in the body.
    let course_group = seed_group(
        &pool,
        &prefix,
        "course root",
        "Course",
        Some(course_a),
        Some(course_a),
        None,
    )
    .await;
    let account_group = seed_group(
        &pool,
        &prefix,
        "account group",
        "Account",
        Some(account_a),
        None,
        None,
    )
    .await;
    let global_group = seed_group(&pool, &prefix, "global group", "Global", None, None, None).await;

    let outcome = seed_outcome(&pool, &prefix, "outcome").await;
    seed_link(&pool, outcome, course_group, "Course", Some(course_a)).await;
    seed_link(&pool, outcome, account_group, "Account", Some(account_a)).await;
    seed_link(&pool, outcome, global_group, "Global", None).await;

    let token = auth(teacher, "teacher");

    // The global scope holds only the global group: a course's group and an
    // account's group are 404 — not "forbidden", and not a body with the
    // group's links.
    for (label, group_id) in [
        ("course group", course_group),
        ("account group", account_group),
    ] {
        let resp = server
            .get(&format!("/global/outcome_groups/{group_id}/outcomes"))
            .add_header(axum::http::header::AUTHORIZATION, token.clone())
            .await;
        assert_eq!(
            resp.status_code(),
            404,
            "the global route must not read the {label}: {}",
            resp.text()
        );
        assert_eq!(
            resp.json::<Value>(),
            serde_json::json!({"errors":[{"message":"The specified resource does not exist."}]}),
            "the {label} must not leak through the global route"
        );
    }

    // The global group itself is readable — `read_global_outcomes` is held by
    // every logged-in user (`app/models/account.rb:1748-1750`), not only by an
    // admin.
    let resp = server
        .get(&format!("/global/outcome_groups/{global_group}/outcomes"))
        .add_header(axum::http::header::AUTHORIZATION, token.clone())
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let rows: Vec<Value> = resp.json();
    assert_eq!(rows.len(), 1, "rows: {rows:?}");
    assert_eq!(rows[0]["outcome"]["id"], serde_json::json!(outcome));

    // And the other way round: the course's route does not reach the global
    // scope, nor the account's scope.
    for (label, group_id) in [
        ("global group", global_group),
        ("account group", account_group),
    ] {
        let resp = server
            .get(&format!(
                "/courses/{course_a}/outcome_groups/{group_id}/outcomes"
            ))
            .add_header(axum::http::header::AUTHORIZATION, token.clone())
            .await;
        assert_eq!(
            resp.status_code(),
            404,
            "the course route must not read the {label}: {}",
            resp.text()
        );
    }

    // The course's own group is still readable through the course's route.
    let resp = server
        .get(&format!(
            "/courses/{course_a}/outcome_groups/{course_group}/outcomes"
        ))
        .add_header(axum::http::header::AUTHORIZATION, token.clone())
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The course outcome-group DELETE refuses the course's root group
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_course_outcome_group_delete_refuses_the_root_group_and_keeps_it() {
    let Some((server, pool, prefix)) = setup().await else {
        return;
    };

    let account = seed_account(&pool, &prefix, "Acct").await;
    let course = seed_course(&pool, &prefix, account).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    seed_teacher(&pool, teacher, course).await;

    // The course's root group (no parent) with two links, and a child of it
    // with one link.
    let root = seed_group(
        &pool,
        &prefix,
        "root",
        "Course",
        Some(course),
        Some(course),
        None,
    )
    .await;
    let child = seed_group(
        &pool,
        &prefix,
        "child",
        "Course",
        Some(course),
        Some(course),
        Some(root),
    )
    .await;

    let outcome = seed_outcome(&pool, &prefix, "outcome").await;
    seed_link(&pool, outcome, root, "Course", Some(course)).await;
    let other_outcome = seed_outcome(&pool, &prefix, "other outcome").await;
    seed_link(&pool, other_outcome, root, "Course", Some(course)).await;
    seed_link(&pool, other_outcome, child, "Course", Some(course)).await;

    let token = auth(teacher, "teacher");

    // Canvas refuses to delete the course's root group: 400, body "error".
    let resp = server
        .delete(&format!("/courses/{course}/outcome_groups/{root}"))
        .add_header(axum::http::header::AUTHORIZATION, token.clone())
        .await;
    assert_eq!(resp.status_code(), 400, "body: {}", resp.text());
    assert_eq!(
        resp.text(),
        "\"error\"",
        "Canvas' body for a refused destroy"
    );

    // The refused delete changed nothing: the group is still there and so are
    // its outcome links.
    assert_eq!(
        group_state(&pool, root).await.as_deref(),
        Some("active"),
        "the refused delete must leave the group alone"
    );
    assert_eq!(
        active_link_count(&pool, root).await,
        2,
        "the refused delete must leave the group's links alone"
    );

    // A child of the course's root is deletable, and Canvas answers 200 with
    // the deleted group.
    let resp = server
        .delete(&format!("/courses/{course}/outcome_groups/{child}"))
        .add_header(axum::http::header::AUTHORIZATION, token.clone())
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    // Canvas renders the deleted group through `outcome_group_json`
    // (`app/controllers/outcome_groups_api_controller.rb:325`).
    assert_eq!(body["id"], serde_json::json!(child));
    assert_eq!(
        body["url"],
        serde_json::json!(format!("/api/v1/courses/{course}/outcome_groups/{child}"))
    );

    assert_eq!(
        group_state(&pool, child).await.as_deref(),
        Some("deleted"),
        "the allowed delete soft-deletes the group"
    );
    // The root and its links are still untouched by the allowed delete.
    assert_eq!(group_state(&pool, root).await.as_deref(), Some("active"));
    assert_eq!(active_link_count(&pool, root).await, 2);

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The delete is scoped to the course in the path — across tenants
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_course_outcome_group_delete_does_not_reach_another_course() {
    let Some((server, pool, prefix)) = setup().await else {
        return;
    };

    let account_a = seed_account(&pool, &prefix, "AcctA").await;
    let account_b = seed_account(&pool, &prefix, "AcctB").await;
    let course_a = seed_course(&pool, &prefix, account_a).await;
    let course_b = seed_course(&pool, &prefix, account_b).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    seed_teacher(&pool, teacher, course_a).await;
    seed_teacher(&pool, teacher, course_b).await;
    seed_account_admin(&pool, account_a, teacher).await;
    seed_account_admin(&pool, account_b, teacher).await;

    // A group that belongs to course B, with a link.
    let group_b = seed_group(
        &pool,
        &prefix,
        "course b group",
        "Course",
        Some(course_b),
        Some(course_b),
        None,
    )
    .await;
    let outcome = seed_outcome(&pool, &prefix, "outcome").await;
    seed_link(&pool, outcome, group_b, "Course", Some(course_b)).await;

    let token = auth(teacher, "teacher");

    // The caller may manage outcomes in BOTH courses, so this reaches
    // Canvas' `context_outcome_groups.find` — and the context scope refuses
    // it: the group is not a child of the course in the path.
    let resp = server
        .delete(&format!("/courses/{course_a}/outcome_groups/{group_b}"))
        .add_header(axum::http::header::AUTHORIZATION, token.clone())
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    // Nothing changed on the other side of the tenant boundary.
    assert_eq!(group_state(&pool, group_b).await.as_deref(), Some("active"));
    assert_eq!(active_link_count(&pool, group_b).await, 1);

    // The same across accounts: account A's group is not reachable through
    // account B's path.
    let account_group = seed_group(
        &pool,
        &prefix,
        "account a group",
        "Account",
        Some(account_a),
        None,
        None,
    )
    .await;
    seed_link(&pool, outcome, account_group, "Account", Some(account_a)).await;

    let resp = server
        .get(&format!(
            "/accounts/{account_b}/outcome_groups/{account_group}/outcomes"
        ))
        .add_header(axum::http::header::AUTHORIZATION, token.clone())
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    let resp = server
        .delete(&format!(
            "/accounts/{account_b}/outcome_groups/{account_group}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, token.clone())
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    assert_eq!(
        group_state(&pool, account_group).await.as_deref(),
        Some("active")
    );
    assert_eq!(active_link_count(&pool, account_group).await, 1);

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The two behaviours do not depend on the order they run in
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_get_and_the_delete_do_not_depend_on_the_order() {
    let Some((server, pool, prefix)) = setup().await else {
        return;
    };

    let account = seed_account(&pool, &prefix, "Acct").await;
    let course = seed_course(&pool, &prefix, account).await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    seed_teacher(&pool, teacher, course).await;
    let token = auth(teacher, "teacher");

    // Two courses, each with its own root group and one link, so the same two
    // steps can run in the two orders against two separate fixtures.
    let mut roots = Vec::new();
    for label in ["get-first", "delete-first"] {
        let root = seed_group(
            &pool,
            &prefix,
            label,
            "Course",
            Some(course),
            Some(course),
            None,
        )
        .await;
        let outcome = seed_outcome(&pool, &prefix, label).await;
        seed_link(&pool, outcome, root, "Course", Some(course)).await;
        roots.push(root);
    }
    let (get_first_root, delete_first_root) = (roots[0], roots[1]);

    // Order A: the global GET first, then the DELETE.
    let resp = server
        .get(&format!("/global/outcome_groups/{get_first_root}/outcomes"))
        .add_header(axum::http::header::AUTHORIZATION, token.clone())
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    let resp = server
        .delete(&format!(
            "/courses/{course}/outcome_groups/{get_first_root}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, token.clone())
        .await;
    assert_eq!(resp.status_code(), 400, "body: {}", resp.text());

    // Order B: the DELETE first, then the GET.
    let resp = server
        .delete(&format!(
            "/courses/{course}/outcome_groups/{delete_first_root}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, token.clone())
        .await;
    assert_eq!(resp.status_code(), 400, "body: {}", resp.text());

    let resp = server
        .get(&format!(
            "/global/outcome_groups/{delete_first_root}/outcomes"
        ))
        .add_header(axum::http::header::AUTHORIZATION, token.clone())
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    // Both orders leave the same state: the group and its link are intact.
    for root in [get_first_root, delete_first_root] {
        assert_eq!(
            group_state(&pool, root).await.as_deref(),
            Some("active"),
            "a refused delete preserves the group whatever the order"
        );
        assert_eq!(
            active_link_count(&pool, root).await,
            1,
            "a refused delete preserves the links whatever the order"
        );
    }

    cleanup(&pool, &prefix).await;
}
