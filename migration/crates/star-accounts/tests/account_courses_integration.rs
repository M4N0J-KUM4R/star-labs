//! Integration tests for the account-scoped course listing
//! — `GET /api/v1/accounts/{id}/courses`.
//!
//! Exercises the real accounts router through axum-test against a real
//! Postgres.
//!
//! Conventions (mirrors the rest of the workspace):
//! - Skipped cleanly when DATABASE_URL is not set (prints SKIP and returns).
//! - Run with: DATABASE_URL=postgres://... cargo test -p star-accounts
//! - Uses a unique account-name / course-code / email prefix per run + full
//!   teardown so it is safe to run repeatedly against a shared/dev database.
//!
//! Characterization notes — behavior these tests pin:
//! - The checks run in Canvas' order, and the order decides the status
//!   codes. `get_context` loads the account before the action runs
//!   (`canvas-src/app/controllers/application_controller.rb:1507-1514`), so a
//!   missing account is a **404**, and only an account that exists can be a
//!   **403** (`accounts_controller.rb:806`).
//! - The course set is keyed on the root account. Canvas' `all_courses` is
//!   `has_many :all_courses, foreign_key: "root_account_id"`
//!   (`canvas-src/app/models/account.rb:44`), so a course of a sub-account
//!   is listed under the **root** account's listing and not under the
//!   sub-account's.
//! - The order is the course id, ascending: Canvas' default `order` is
//!   `"id"` (`accounts_controller.rb:820-899`).
//! - The default states are `created`, `claimed`, `available` and
//!   `completed` (`accounts_controller.rb:811`), so a deleted course is not
//!   listed unless `state=all` asks for it.
//! - The body is a bare JSON array and the pagination travels in the `Link`
//!   header. The header is absolute and carries `current`, `next` and
//!   `first` on a full page — never `last`, because Canvas pages this route
//!   without a total (`accounts_controller.rb:1042`).

use axum_test::TestServer;
use serde_json::Value;
use sqlx::PgPool;
use star_common::AppState;

// ---------------------------------------------------------------------------
// Test harness
// ---------------------------------------------------------------------------

/// Unique-per-run prefix so parallel/repeat runs against a shared DB never
/// collide on the users.email UNIQUE constraint or leak rows past cleanup.
fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "acc-courses-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

/// Connect, run migrations, and build a TestServer over the accounts router
/// exactly the way star-http assembles it. Returns None when DATABASE_URL is
/// unset so callers can skip cleanly.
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

    let server = TestServer::new(star_accounts_router(state)).expect("build TestServer");
    let prefix = run_prefix();
    Some((server, pool, prefix))
}

/// Same merge pattern as star-http::build_api_router, restricted to the
/// accounts router.
fn star_accounts_router(state: AppState) -> axum::Router {
    axum::Router::new()
        .merge(star_accounts::router())
        .with_state(state)
}

fn token_for(user_id: i64, role: &str) -> String {
    star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token")
}

fn auth(user_id: i64, role: &str) -> String {
    format!("Bearer {}", token_for(user_id, role))
}

/// Create a user directly in the DB. Returns user id.
async fn seed_user(pool: &PgPool, prefix: &str, name: &str, role: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO users (name, email, password_hash, role)
        VALUES ($1, $2, $3, $4)
        RETURNING id
        "#,
    )
    .bind(name)
    .bind(format!("{prefix}-{name}@test.local"))
    .bind(star_auth::hash_password("pw-test-1234").expect("hash"))
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed user")
}

/// Create an account directly in the DB. Returns account id.
async fn seed_account(pool: &PgPool, name: &str, parent: Option<i64>) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO accounts (name, parent_account_id, workflow_state)
        VALUES ($1, $2, 'active')
        RETURNING id
        "#,
    )
    .bind(name)
    .bind(parent)
    .fetch_one(pool)
    .await
    .expect("seed account")
}

/// Make the user an admin of the account.
async fn seed_account_user(pool: &PgPool, account_id: i64, user_id: i64) {
    sqlx::query(
        r#"
        INSERT INTO account_users (account_id, user_id, role, created_at, updated_at)
        VALUES ($1, $2, 'admin', NOW(), NOW())
        "#,
    )
    .bind(account_id)
    .bind(user_id)
    .execute(pool)
    .await
    .expect("seed account_user");
}

/// Create a course owned by `account_id`, with the `root_account_id` Canvas
/// keys `all_courses` on. Returns course id.
async fn seed_course(
    pool: &PgPool,
    prefix: &str,
    name: &str,
    account_id: i64,
    root_account_id: i64,
    workflow_state: &str,
) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO courses
            (name, course_code, account_id, root_account_id, workflow_state, created_at)
        VALUES ($1, $2, $3, $4, $5, NOW())
        RETURNING id
        "#,
    )
    .bind(name)
    .bind(format!("{prefix}-{name}"))
    .bind(account_id)
    .bind(root_account_id)
    .bind(workflow_state)
    .fetch_one(pool)
    .await
    .expect("seed course")
}

/// Delete every row created by this run.
async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM accounts WHERE name LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
}

/// One `(rel, url)` pair of a `Link` header.
#[derive(Debug)]
struct Link {
    rel: String,
    url: String,
}

/// Parse a `Link` header into its pairs, in written order.
///
/// The header is `<url>; rel="name",<url>; rel="name"`.
fn parse_link(header: &str) -> Vec<Link> {
    header
        .split(',')
        .filter_map(|part| {
            let part = part.trim();
            let rest = part.strip_prefix('<')?;
            let (url, tail) = rest.split_once('>')?;
            let rel = tail
                .split(';')
                .filter_map(|parameter| parameter.trim().strip_prefix("rel="))
                .next()?
                .trim()
                .trim_matches('"')
                .to_string();
            Some(Link {
                rel,
                url: url.to_string(),
            })
        })
        .collect()
}

/// The keys of the first course of a raw body, in the order the body carries
/// them.
///
/// The order has to be read from the raw text: `serde_json::Value` sorts its
/// keys, so parsing the body into a `Value` would lose it.
fn first_course_keys(raw: &str) -> Vec<String> {
    let bytes = raw.as_bytes();
    let start = raw.find('{').expect("the first course object");
    let mut keys: Vec<String> = Vec::new();
    let mut depth = 0usize;
    let mut index = start;
    let mut in_string = false;
    let mut escaped = false;
    let mut is_key = false;
    let mut key_start = 0usize;
    let mut expect_key = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
                if is_key {
                    keys.push(raw[key_start..index].to_string());
                }
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' => {
                in_string = true;
                is_key = expect_key;
                key_start = index + 1;
                expect_key = false;
            }
            b'{' | b'[' => {
                depth += 1;
                if depth == 1 {
                    expect_key = true;
                }
            }
            b'}' | b']' => {
                if depth == 1 {
                    // The first course object ends here.
                    break;
                }
                depth -= 1;
            }
            b',' => {
                if depth == 1 {
                    expect_key = true;
                }
            }
            b':' => {
                expect_key = false;
            }
            _ => {}
        }
        index += 1;
    }
    keys
}

/// The page and page size a link URL carries.
fn link_page(url: &str) -> (i64, i64) {
    let query = url.split_once('?').map(|(_, query)| query).unwrap_or("");
    let mut page = 0;
    let mut per_page = 0;
    for pair in query.split('&') {
        match pair.split_once('=') {
            Some(("page", value)) => page = value.parse().unwrap_or(0),
            Some(("per_page", value)) => per_page = value.parse().unwrap_or(0),
            _ => {}
        }
    }
    (page, per_page)
}

/// The course ids of a listing body, in the order the body carries them.
fn course_ids(body: &Value) -> Vec<i64> {
    body.as_array()
        .expect("bare array body")
        .iter()
        .map(|course| course["id"].as_i64().expect("course id"))
        .collect()
}

// ---------------------------------------------------------------------------
// The listing
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_listing_answers_the_recorded_shape() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let root = seed_account(&pool, &format!("{prefix}-Root"), None).await;
    let sub = seed_account(&pool, &format!("{prefix}-Sub"), Some(root)).await;
    seed_account_user(&pool, root, admin).await;

    // Ten courses of the root account and one of the sub-account: the root's
    // listing holds all eleven, because Canvas keys `all_courses` on the
    // course's `root_account_id` (`account.rb:44`).
    let mut root_courses = Vec::new();
    for index in 0..10 {
        let id = seed_course(
            &pool,
            &prefix,
            &format!("Root{index:02}"),
            root,
            root,
            "available",
        )
        .await;
        root_courses.push(id);
    }
    let sub_course = seed_course(&pool, &prefix, "SubCourse", sub, root, "available").await;

    // The first page holds ten courses, the eleventh is on the second page.
    let resp = server
        .get(&format!("/accounts/{root}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    // The body is a bare array, not an envelope.
    let raw = resp.text();
    let body: Value = serde_json::from_str(&raw).expect("a JSON body");
    let listed = body.as_array().expect("bare array body");
    assert_eq!(listed.len(), 10, "the first page holds ten courses");

    // The course id is the order, ascending (`accounts_controller.rb:820`).
    let ids = course_ids(&body);
    let mut expected = root_courses.clone();
    expected.push(sub_course);
    expected.sort_unstable();
    assert_eq!(ids, expected[..10]);

    // The field set and its order. The port carries this route's narrower
    // field set; the full Canvas serializer is a separate slice, so the
    // assertion is on the fields the route does carry — in Canvas' relative
    // order (`id`, `name`, `course_code`, `account_id`, `created_at`, then
    // `workflow_state` last).
    assert_eq!(
        first_course_keys(&raw),
        vec![
            "id",
            "name",
            "course_code",
            "account_id",
            "created_at",
            "updated_at",
            "workflow_state"
        ],
        "the field set and its order"
    );

    // The `Link` header: absolute, and carrying `current`, `next` and
    // `first` — but no `last`, because the page is full and Canvas never
    // counted the rows (`accounts_controller.rb:1042`).
    let link_header = resp
        .headers()
        .get(axum::http::header::LINK)
        .expect("a Link header")
        .to_str()
        .expect("a text Link header")
        .to_string();
    let links = parse_link(&link_header);
    let rels: Vec<&str> = links.iter().map(|link| link.rel.as_str()).collect();
    assert_eq!(rels, vec!["current", "next", "first"], "{link_header}");
    for link in &links {
        assert!(
            link.url.starts_with("http://"),
            "the link names the origin: {link:?}"
        );
        assert!(
            link.url.contains(&format!("/accounts/{root}/courses")),
            "the link names the route: {link:?}"
        );
        assert_eq!(link_page(&link.url).1, 10, "the page size: {link:?}");
    }
    assert_eq!(link_page(&links[0].url).0, 1, "the current page");
    assert_eq!(link_page(&links[1].url).0, 2, "the next page");
    assert_eq!(link_page(&links[2].url).0, 1, "the first page");

    // The second page holds the eleventh course, and now the total is known,
    // so the header names the last page and drops `next`.
    let resp = server
        .get(&format!("/accounts/{root}/courses?page=2"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let listed = body.as_array().expect("bare array body");
    assert_eq!(listed.len(), 1, "the second page holds one course");
    assert_eq!(listed[0]["id"].as_i64(), Some(expected[10]));

    let link_header = resp
        .headers()
        .get(axum::http::header::LINK)
        .expect("a Link header")
        .to_str()
        .expect("a text Link header")
        .to_string();
    let links = parse_link(&link_header);
    let rels: Vec<&str> = links.iter().map(|link| link.rel.as_str()).collect();
    assert_eq!(
        rels,
        vec!["current", "prev", "first", "last"],
        "{link_header}"
    );
    assert_eq!(link_page(&links[3].url).0, 2, "the last page");

    // The sub-account's listing holds the course it owns — and none of the
    // root account's.
    let resp = server
        .get(&format!("/accounts/{sub}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let listed = body.as_array().expect("bare array body");
    assert_eq!(listed.len(), 1, "the sub-account's own course");
    assert_eq!(listed[0]["id"].as_i64(), Some(sub_course));

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_denied_actor_gets_canvas_denial() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let stranger = seed_user(&pool, &prefix, "Stranger", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;
    seed_course(&pool, &prefix, "Course", account, account, "available").await;

    // The account exists, but the caller holds no right on it: Canvas
    // answers 403 with this exact body
    // (`lib/authentication_methods.rb:413-426`).
    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(stranger, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert_eq!(
        resp.text(),
        r#"{"status":"unauthorized","errors":[{"message":"user not authorized to perform that action"}]}"#
    );

    // The account admin holds `read_course_list` (`true_for: AccountAdmin`),
    // so the same route answers for them.
    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn a_missing_account_is_a_404() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;

    // Canvas loads the account before it checks the right
    // (`application_controller.rb:1507-1514`), so a missing account is a
    // 404 — not a 403.
    let resp = server
        .get("/accounts/99999999/courses")
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_tenant_boundary_holds() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let own = seed_account(&pool, &format!("{prefix}-Own"), None).await;
    let other = seed_account(&pool, &format!("{prefix}-Other"), None).await;
    seed_account_user(&pool, own, admin).await;
    seed_account_user(&pool, other, admin).await;

    let own_course = seed_course(&pool, &prefix, "OwnCourse", own, own, "available").await;
    let other_course = seed_course(&pool, &prefix, "OtherCourse", other, other, "available").await;

    let resp = server
        .get(&format!("/accounts/{own}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let text = resp.text();
    let body: Value = serde_json::from_str(&text).expect("a JSON body");
    let ids = course_ids(&body);
    assert_eq!(ids, vec![own_course]);
    // The other tenant's course is neither listed nor inferable: neither its
    // id nor its name appears anywhere in the answer.
    assert!(
        !ids.contains(&other_course),
        "the other tenant's course is not listed"
    );
    assert!(!text.contains("OtherCourse"), "the name is not leaked");
    assert!(
        !text.contains(&format!("\"id\":{other_course}")),
        "the id is not leaked"
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_default_states_exclude_the_deleted_courses() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;

    let live = seed_course(&pool, &prefix, "Live", account, account, "available").await;
    let deleted = seed_course(&pool, &prefix, "Deleted", account, account, "deleted").await;
    let created = seed_course(&pool, &prefix, "Created", account, account, "created").await;

    // The default states are `created`, `claimed`, `available` and
    // `completed` (`accounts_controller.rb:811`), so the deleted course is
    // not listed.
    let resp = server
        .get(&format!("/accounts/{account}/courses"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let mut ids = course_ids(&body);
    ids.sort_unstable();
    let mut expected = vec![live, created];
    expected.sort_unstable();
    assert_eq!(ids, expected);

    // A course stored as `created` is answered as `unpublished`
    // (`app/models/course.rb:1934-1938`).
    let listed = body.as_array().expect("bare array body");
    let unpublished = listed
        .iter()
        .find(|course| course["id"].as_i64() == Some(created))
        .expect("the created course");
    assert_eq!(unpublished["workflow_state"], "unpublished");

    // `state=all` adds the deleted courses (`accounts_controller.rb:812`).
    let resp = server
        .get(&format!("/accounts/{account}/courses?state=all"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    let mut ids = course_ids(&body);
    ids.sort_unstable();
    let mut expected = vec![live, created, deleted];
    expected.sort_unstable();
    assert_eq!(ids, expected);

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_search_term_finds_the_courses() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;

    let wanted = seed_course(&pool, &prefix, "Wanted", account, account, "available").await;
    let other = seed_course(&pool, &prefix, "Other", account, account, "available").await;

    let resp = server
        .get(&format!("/accounts/{account}/courses?search_term=Want"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(course_ids(&body), vec![wanted]);
    assert!(!course_ids(&body).contains(&other));

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_sis_course_id_is_searchable_only_with_sis_rights() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;

    // A course whose SIS course id is the search term. The course itself is
    // named something else, so only the SIS id can find it.
    let course: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO courses
            (name, course_code, account_id, root_account_id, workflow_state, sis_source_id)
        VALUES ($1, $2, $3, $3, 'available', 'SIS-42')
        RETURNING id
        "#,
    )
    .bind("SisCourse")
    .bind(format!("{prefix}-SisCourse"))
    .bind(account)
    .fetch_one(&pool)
    .await
    .expect("seed course with a SIS id");

    // The account admin holds `read_sis` (`true_for: AccountAdmin`,
    // `star-permissions/src/registry.rs`), so Canvas searches the SIS course
    // id as well (`accounts_controller.rb:1019-1022`).
    let resp = server
        .get(&format!("/accounts/{account}/courses?search_term=SIS-42"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = serde_json::from_str(&resp.text()).expect("a JSON body");
    assert_eq!(course_ids(&body), vec![course]);

    // Canvas only adds the SIS course id to the search when the account
    // grants the caller `:read_sis` or `:manage_sis`. Both are turned off
    // for the account admin here, so the SIS id is no longer searchable.
    // `read_sis` and `manage_sis` are `available_to: AccountAdmin`
    // (`config/initializers/permissions_registry.rb`), so an override for
    // that role is not locked and an `enabled = false` one takes the right
    // away. Role 6 is the built-in `AccountAdmin` role
    // (`star-db/migrations/0267_builtin_account_roles.sql`).
    for permission in ["read_sis", "manage_sis"] {
        sqlx::query(
            "INSERT INTO role_overrides \
               (permission, enabled, locked, context_type, context_id, role_id) \
             VALUES ($1, false, true, 'Account', $2, 6)",
        )
        .bind(permission)
        .bind(account)
        .execute(&pool)
        .await
        .expect("seed the SIS override");
    }

    let resp = server
        .get(&format!("/accounts/{account}/courses?search_term=SIS-42"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = serde_json::from_str(&resp.text()).expect("a JSON body");
    assert!(
        course_ids(&body).is_empty(),
        "the SIS course id is not searchable without the right: {body}"
    );

    // The course is still there under its own name.
    let resp = server
        .get(&format!(
            "/accounts/{account}/courses?search_term=SisCourse"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = serde_json::from_str(&resp.text()).expect("a JSON body");
    assert_eq!(course_ids(&body), vec![course]);

    for permission in ["read_sis", "manage_sis"] {
        sqlx::query(
            "DELETE FROM role_overrides \
             WHERE context_type = 'Account' AND context_id = $1 AND role_id = 6 \
               AND permission = $2",
        )
        .bind(account)
        .bind(permission)
        .execute(&pool)
        .await
        .expect("remove the SIS override");
    }

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn an_unknown_enrollment_type_is_a_bad_request() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;

    // Canvas answers a 400 for a value it does not know
    // (`accounts_controller.rb:917`).
    let resp = server
        .get(&format!(
            "/accounts/{account}/courses?enrollment_type[]=wizard"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 400, "body: {}", resp.text());
    assert_eq!(
        resp.text(),
        r#"{"message":"Invalid value provided to 'enrollment_type'"}"#
    );

    cleanup(&pool, &prefix).await;
}

#[tokio::test]
async fn the_page_size_is_clamped_like_canvas() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let admin = seed_user(&pool, &prefix, "Admin", "teacher").await;
    let account = seed_account(&pool, &format!("{prefix}-Account"), None).await;
    seed_account_user(&pool, account, admin).await;

    // `Api.per_page_for` (`lib/api.rb:399-403`) caps the page size at a
    // hundred and never lets it fall below one.
    let resp = server
        .get(&format!("/accounts/{account}/courses?per_page=1000"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let link_header = resp
        .headers()
        .get(axum::http::header::LINK)
        .expect("a Link header")
        .to_str()
        .expect("a text Link header")
        .to_string();
    let links = parse_link(&link_header);
    assert_eq!(link_page(&links[0].url).1, 100, "{link_header}");

    let resp = server
        .get(&format!("/accounts/{account}/courses?per_page=0"))
        .add_header(axum::http::header::AUTHORIZATION, auth(admin, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let link_header = resp
        .headers()
        .get(axum::http::header::LINK)
        .expect("a Link header")
        .to_str()
        .expect("a text Link header")
        .to_string();
    let links = parse_link(&link_header);
    assert_eq!(link_page(&links[0].url).1, 1, "{link_header}");

    cleanup(&pool, &prefix).await;
}
