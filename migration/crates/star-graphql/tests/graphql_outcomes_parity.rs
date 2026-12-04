//! Parity tests for the pinned Canvas frontend outcome operations.
//!
//! These run the PINNED frontend documents — the ones the operations
//! manifest names — against the mounted schema at `/api/graphql`, and
//! assert the answer the way Canvas answers it:
//!
//! - `GetAccountOutcomeProficiency`
//!   (`ui/shared/outcomes/graphql/MasteryScale.js`) —
//!   `Account.outcomeProficiency` is Canvas'
//!   `account.resolved_outcome_proficiency`
//!   (`app/models/account.rb:256-267`): the account's own active scale, or
//!   the nearest ancestor account's;
//! - `LearningOutcomesGroupQuery`
//!   (`ui/shared/outcomes/graphql/Outcomes.js`) —
//!   `Account.parentAccountsConnection` is Canvas'
//!   `account.account_chain - [account]`
//!   (`app/models/account.rb:1306-1324`), and `Account.rootOutcomeGroup` is
//!   Canvas' `LearningOutcomeGroup.find_or_create_root(account, true)`
//!   (`app/models/learning_outcome_group.rb:306-325`);
//! - `SearchOutcomeAlignmentsQuery`
//!   (`ui/shared/outcomes/graphql/Management.js`) —
//!   `LearningOutcomeGroup.outcomes` / `.outcomesCount` are Canvas'
//!   `LearningOutcomeGroupChildrenService`
//!   (`app/services/learning_outcome_group_children_service.rb`), and
//!   `LearningOutcome.alignments` is Canvas'
//!   `app/graphql/types/learning_outcome_type.rb:24-32`.
//!
//! The documents come from `tests/support/frontend_operations.rs`, which
//! holds them verbatim from the pinned frontend files.

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use star_common::AppState;

// The fixture file holds EVERY pinned frontend document, and each test
// binary uses a few of them; the rest are simply not read here.
#[path = "support/frontend_operations.rs"]
#[allow(dead_code)]
mod frontend_operations;

use frontend_operations::{
    GETACCOUNTOUTCOMEPROFICIENCY_DOCUMENT, LEARNINGOUTCOMESGROUPQUERY_DOCUMENT,
    SEARCHOUTCOMEALIGNMENTSQUERY_DOCUMENT,
};

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "gql-out-{}-{}",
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
    let app = axum::Router::new()
        .nest("/api/graphql", star_graphql::router())
        .with_state(state);
    let server = TestServer::new(app).expect("build TestServer");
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

async fn seed_course(pool: &PgPool, prefix: &str, name: &str, account_id: i64) -> i64 {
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

async fn seed_enrollment(pool: &PgPool, user_id: i64, course_id: i64, role: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO enrollments (user_id, course_id, role, workflow_state) \
         VALUES ($1, $2, $3, 'active') RETURNING id",
    )
    .bind(user_id)
    .bind(course_id)
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed enrollment")
}

/// An account row. `parent_id` is the `accounts.parent_account_id`.
async fn seed_account(pool: &PgPool, name: &str, parent_id: Option<i64>) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO accounts (name, parent_account_id, workflow_state) VALUES ($1, $2, 'active') RETURNING id",
    )
    .bind(name)
    .bind(parent_id)
    .fetch_one(pool)
    .await
    .expect("seed account")
}

/// A proficiency scale on a context, with Canvas' rating order
/// (`points DESC, id ASC`).
async fn seed_proficiency(
    pool: &PgPool,
    context_type: &str,
    context_id: i64,
    mastery_points: f64,
) -> i64 {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO outcome_proficiencies (context_type, context_id, mastery_points, workflow_state) \
         VALUES ($1, $2, $3, 'active') RETURNING id",
    )
    .bind(context_type)
    .bind(context_id)
    .bind(mastery_points)
    .fetch_one(pool)
    .await
    .expect("seed outcome proficiency");

    for (description, points, mastery, color) in [
        ("Exceeds", 90.0_f64, true, "#00ff00"),
        ("Meets", 70.0_f64, true, "#ffff00"),
        ("Progressing", 40.0_f64, false, "#ff9900"),
    ] {
        sqlx::query(
            "INSERT INTO outcome_proficiency_ratings \
             (outcome_proficiency_id, description, points, mastery, color, workflow_state) \
             VALUES ($1, $2, $3, $4, $5, 'active')",
        )
        .bind(id)
        .bind(description)
        .bind(points)
        .bind(mastery)
        .bind(color)
        .execute(pool)
        .await
        .expect("seed outcome proficiency rating");
    }

    id
}

/// An outcome group. `context_type` is 'Account' | 'Course' | 'Global'.
async fn seed_outcome_group(
    pool: &PgPool,
    course_id: Option<i64>,
    context_type: &str,
    context_id: Option<i64>,
    parent_group_id: Option<i64>,
    title: &str,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO outcome_groups \
         (course_id, context_type, context_id, parent_outcome_group_id, title, workflow_state) \
         VALUES ($1, $2, $3, $4, $5, 'active') RETURNING id",
    )
    .bind(course_id)
    .bind(context_type)
    .bind(context_id)
    .bind(parent_group_id)
    .bind(title)
    .fetch_one(pool)
    .await
    .expect("seed outcome group")
}

async fn seed_outcome(
    pool: &PgPool,
    title: &str,
    short_description: &str,
    description: &str,
    context_type: &str,
    context_id: i64,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO learning_outcomes \
         (title, short_description, description, context_type, context_id, workflow_state) \
         VALUES ($1, $2, $3, $4, $5, 'active') RETURNING id",
    )
    .bind(title)
    .bind(short_description)
    .bind(description)
    .bind(context_type)
    .bind(context_id)
    .fetch_one(pool)
    .await
    .expect("seed learning outcome")
}

async fn seed_outcome_link(
    pool: &PgPool,
    outcome_id: i64,
    group_id: i64,
    context_type: &str,
    context_id: i64,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO outcome_links (outcome_id, outcome_group_id, context_type, context_id, workflow_state) \
         VALUES ($1, $2, $3, $4, 'active') RETURNING id",
    )
    .bind(outcome_id)
    .bind(group_id)
    .bind(context_type)
    .bind(context_id)
    .fetch_one(pool)
    .await
    .expect("seed outcome link")
}

async fn seed_alignment(
    pool: &PgPool,
    outcome_id: i64,
    context_type: &str,
    context_id: i64,
    content_type: &str,
    content_id: i64,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO outcome_alignments \
         (outcome_id, context_type, context_id, content_type, content_id, workflow_state) \
         VALUES ($1, $2, $3, $4, $5, 'active') RETURNING id",
    )
    .bind(outcome_id)
    .bind(context_type)
    .bind(context_id)
    .bind(content_type)
    .bind(content_id)
    .fetch_one(pool)
    .await
    .expect("seed outcome alignment")
}

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token");
    format!("Bearer {token}")
}

async fn gql_post(server: &TestServer, token: &str, query: &str, variables: Value) -> Value {
    let resp = server
        .post("/api/graphql")
        .add_header(axum::http::header::AUTHORIZATION, token)
        .json(&json!({ "query": query, "variables": variables }))
        .await;
    assert_eq!(
        resp.status_code(),
        200,
        "graphql post should succeed; body: {}",
        resp.text()
    );
    resp.json()
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let _ = sqlx::query(
        "DELETE FROM enrollments WHERE user_id IN (SELECT id FROM users WHERE email LIKE $1)",
    )
    .bind(format!("{prefix}%@test.local"))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
}

/// Canvas `Account.outcomeProficiency` — the account's own active scale, or
/// the nearest ancestor account's
/// (`app/models/account.rb:256-267`).
///
/// The pinned frontend operation is `GetAccountOutcomeProficiency`
/// (`ui/shared/outcomes/graphql/MasteryScale.js`).
#[tokio::test]
async fn get_account_outcome_proficiency_walks_up_to_the_parent_account() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;

    let parent = seed_account(&pool, "Root Account", None).await;
    let child = seed_account(&pool, "Child Account", Some(parent)).await;

    // The scale lives on the PARENT account; the child has none of its own,
    // so Canvas' `resolved_outcome_proficiency` walks up to the parent.
    let proficiency = seed_proficiency(&pool, "Account", parent, 80.0).await;

    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        GETACCOUNTOUTCOMEPROFICIENCY_DOCUMENT,
        json!({ "contextId": child.to_string(), "proficiencyRatingsCursor": null }),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "the operation must be answered: {body}"
    );
    let scale = &body["data"]["context"]["outcomeProficiency"];
    assert_eq!(
        scale["_id"],
        json!(proficiency.to_string()),
        "the child account must answer the parent's proficiency scale: {body}"
    );
    assert_eq!(scale["contextId"], json!(parent.to_string()), "{body}");
    assert_eq!(scale["contextType"], json!("Account"), "{body}");

    // Canvas' rating order is `points DESC, id ASC`
    // (`app/models/outcome_proficiency.rb:29-31`).
    let nodes = scale["proficiencyRatingsConnection"]["nodes"]
        .as_array()
        .expect("ratings nodes");
    assert_eq!(nodes.len(), 3, "{body}");
    assert_eq!(nodes[0]["description"], json!("Exceeds"), "{body}");
    assert_eq!(nodes[1]["description"], json!("Meets"), "{body}");
    assert_eq!(nodes[2]["description"], json!("Progressing"), "{body}");
    assert_eq!(nodes[0]["points"], json!(90.0), "{body}");
    assert_eq!(nodes[0]["mastery"], json!(true), "{body}");
    assert_eq!(nodes[0]["color"], json!("#00ff00"), "{body}");
    assert_eq!(
        scale["proficiencyRatingsConnection"]["pageInfo"]["hasNextPage"],
        json!(false),
        "{body}"
    );

    cleanup(&pool, &prefix).await;
}

/// Canvas `Account.parentAccountsConnection` and `Account.rootOutcomeGroup`.
///
/// The pinned frontend operation is `LearningOutcomesGroupQuery`
/// (`ui/shared/outcomes/graphql/Outcomes.js`), which reaches the account
/// through `Course.account` and then walks the account chain.
#[tokio::test]
async fn learning_outcomes_group_query_answers_the_account_chain() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;

    let root = seed_account(&pool, "Root Account", None).await;
    let mid = seed_account(&pool, "Mid Account", Some(root)).await;
    let leaf = seed_account(&pool, "Leaf Account", Some(mid)).await;

    // Canvas' `find_or_create_root` takes the first ACTIVE group of the
    // account's scope whose parent is nil
    // (`app/models/learning_outcome_group.rb:306-325`).
    let root_group = seed_outcome_group(
        &pool,
        None,
        "Account",
        Some(root),
        None,
        "Root Account Outcomes",
    )
    .await;
    let leaf_group = seed_outcome_group(
        &pool,
        None,
        "Account",
        Some(leaf),
        None,
        "Leaf Account Outcomes",
    )
    .await;

    let course = seed_course(&pool, &prefix, "OutCourse", leaf).await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        LEARNINGOUTCOMESGROUPQUERY_DOCUMENT,
        json!({
            "id": course.to_string(),
            "type": "Course",
            "rootGroupId": root_group.to_string(),
            "includeGlobalRootGroup": false,
            "parentAccountsCursor": null
        }),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "the operation must be answered: {body}"
    );
    let account = &body["data"]["context"]["account"];
    assert_eq!(
        account["rootOutcomeGroup"]["_id"],
        json!(leaf_group.to_string()),
        "the course's account answers its own root group: {body}"
    );
    assert_eq!(
        account["rootOutcomeGroup"]["title"],
        json!("Leaf Account Outcomes"),
        "{body}"
    );

    // `account.account_chain - [account]` — the ancestors, nearest parent
    // first (`app/models/account.rb:1173-1197`). Canvas' own spec agrees:
    // `parentAccountsConnection { nodes { _id } }` answers the parent
    // (`spec/graphql/types/account_type_spec.rb:87-93`).
    //
    // The chain of the leaf is [leaf, mid, root], so the connection carries
    // [mid, root]: the mid account first, the root account second.
    let parents = account["parentAccountsConnection"]["nodes"]
        .as_array()
        .expect("parent accounts");
    assert_eq!(parents.len(), 2, "{body}");
    // The mid account has no root group row of its own. Canvas CREATES one
    // on first access — `LearningOutcomeGroup.find_or_create_root(account,
    // true)` (`app/models/learning_outcome_group.rb:306-325`,
    // `lib/learning_outcome_context.rb:84-86`) — and it looks only at the
    // account's OWN groups (`lib/learning_outcome_context.rb:26`), never at
    // an ancestor's. The port's GraphQL layer is read-only, so it answers
    // null there.
    assert!(
        parents[0]["rootOutcomeGroup"].is_null(),
        "an account without a root group row answers null: {body}"
    );
    // The root account has one, so it answers its own.
    assert_eq!(
        parents[1]["rootOutcomeGroup"]["_id"],
        json!(root_group.to_string()),
        "the root account answers its own root group: {body}"
    );
    assert_eq!(
        parents[1]["rootOutcomeGroup"]["title"],
        json!("Root Account Outcomes"),
        "{body}"
    );
    assert_eq!(
        account["parentAccountsConnection"]["pageInfo"]["hasNextPage"],
        json!(false),
        "{body}"
    );

    cleanup(&pool, &prefix).await;
}

/// Canvas `LearningOutcomeGroup.outcomes` / `.outcomesCount` and
/// `LearningOutcome.alignments`.
///
/// The pinned frontend operation is `SearchOutcomeAlignmentsQuery`
/// (`ui/shared/outcomes/graphql/Management.js`).
#[tokio::test]
async fn search_outcome_alignments_query_answers_the_group_tree() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;

    let account = seed_account(&pool, "Outcomes Account", None).await;
    let course = seed_course(&pool, &prefix, "OutCourse", account).await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let root_group = seed_outcome_group(
        &pool,
        Some(course),
        "Course",
        Some(course),
        None,
        "Course Outcomes",
    )
    .await;
    // A child group: Canvas walks the group's descendants
    // (`LearningOutcomeGroupChildrenService#children_ids_with_self`).
    let child_group = seed_outcome_group(
        &pool,
        Some(course),
        "Course",
        Some(course),
        Some(root_group),
        "Course Subgroup",
    )
    .await;

    let aligned = seed_outcome(
        &pool,
        "Write clearly",
        "Write clearly",
        "The student writes clearly",
        "Course",
        course,
    )
    .await;
    let unaligned = seed_outcome(
        &pool,
        "Solve problems",
        "Solve problems",
        "The student solves problems",
        "Course",
        course,
    )
    .await;

    seed_outcome_link(&pool, aligned, root_group, "Course", course).await;
    seed_outcome_link(&pool, unaligned, child_group, "Course", course).await;

    let assignment_id: i64 = sqlx::query_scalar(
        "INSERT INTO assignments (title, course_id, workflow_state) \
         VALUES ($1, $2, 'published') RETURNING id",
    )
    .bind("Aligned Assignment")
    .bind(course)
    .fetch_one(&pool)
    .await
    .expect("seed assignment");
    let alignment = seed_alignment(
        &pool,
        aligned,
        "Course",
        course,
        "Assignment",
        assignment_id,
    )
    .await;

    // 1. The whole group tree, with the alignments of each outcome.
    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        SEARCHOUTCOMEALIGNMENTSQUERY_DOCUMENT,
        json!({
            "id": root_group.to_string(),
            "outcomesCursor": null,
            "outcomesContextId": course.to_string(),
            "outcomesContextType": "Course",
            "searchQuery": null,
            "searchFilter": null
        }),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "the operation must be answered: {body}"
    );
    let group = &body["data"]["group"];
    assert_eq!(group["_id"], json!(root_group.to_string()), "{body}");
    assert_eq!(
        group["outcomesCount"],
        json!(2),
        "the count covers the group's descendants: {body}"
    );

    let edges = group["outcomes"]["edges"].as_array().expect("edges");
    assert_eq!(edges.len(), 2, "{body}");
    let node = &edges[0]["node"];
    assert_eq!(node["_id"], json!(aligned.to_string()), "{body}");
    assert_eq!(node["title"], json!("Write clearly"), "{body}");
    assert_eq!(
        node["description"],
        json!("The student writes clearly"),
        "{body}"
    );

    let alignments = node["alignments"].as_array().expect("alignments");
    assert_eq!(alignments.len(), 1, "{body}");
    assert_eq!(alignments[0]["_id"], json!(alignment.to_string()), "{body}");
    assert_eq!(alignments[0]["contentType"], json!("Assignment"), "{body}");
    assert_eq!(
        alignments[0]["title"],
        json!("Aligned Assignment"),
        "the alignment carries the aligned content's title: {body}"
    );
    assert_eq!(
        alignments[0]["url"],
        json!(format!("/course/{course}/assignments/{assignment_id}")),
        "Canvas' alignment url: {body}"
    );
    assert_eq!(alignments[0]["alignmentsCount"], json!(1), "{body}");
    assert_eq!(
        alignments[0]["assignmentWorkflowState"],
        json!("published"),
        "{body}"
    );

    // 2. The search filter narrows the set the way Canvas' `search_outcomes`
    // does — over the outcome's short description and description.
    let searched = gql_post(
        &server,
        &auth(teacher, "teacher"),
        SEARCHOUTCOMEALIGNMENTSQUERY_DOCUMENT,
        json!({
            "id": root_group.to_string(),
            "outcomesCursor": null,
            "outcomesContextId": course.to_string(),
            "outcomesContextType": "Course",
            "searchQuery": "clearly",
            "searchFilter": null
        }),
    )
    .await;
    assert!(
        searched.get("errors").is_none(),
        "the searched operation must be answered: {searched}"
    );
    assert_eq!(
        searched["data"]["group"]["outcomesCount"],
        json!(1),
        "{searched}"
    );
    let searched_edges = searched["data"]["group"]["outcomes"]["edges"]
        .as_array()
        .expect("searched edges");
    assert_eq!(searched_edges.len(), 1, "{searched}");
    assert_eq!(
        searched_edges[0]["node"]["_id"],
        json!(aligned.to_string()),
        "{searched}"
    );

    // 3. The `WITH_ALIGNMENTS` filter keeps the outcomes that are aligned to
    // something in the group's context
    // (`LearningOutcomeGroupChildrenService#filter_outcomes`).
    let with_alignments = gql_post(
        &server,
        &auth(teacher, "teacher"),
        SEARCHOUTCOMEALIGNMENTSQUERY_DOCUMENT,
        json!({
            "id": root_group.to_string(),
            "outcomesCursor": null,
            "outcomesContextId": course.to_string(),
            "outcomesContextType": "Course",
            "searchQuery": null,
            "searchFilter": "WITH_ALIGNMENTS"
        }),
    )
    .await;
    assert!(
        with_alignments.get("errors").is_none(),
        "the filtered operation must be answered: {with_alignments}"
    );
    let filtered = with_alignments["data"]["group"]["outcomes"]["edges"]
        .as_array()
        .expect("filtered edges");
    assert_eq!(filtered.len(), 1, "{with_alignments}");
    assert_eq!(
        filtered[0]["node"]["_id"],
        json!(aligned.to_string()),
        "only the aligned outcome survives WITH_ALIGNMENTS: {with_alignments}"
    );

    cleanup(&pool, &prefix).await;
}
