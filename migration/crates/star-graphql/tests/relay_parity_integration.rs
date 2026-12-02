//! The three Canvas relay-parity gaps, verified against the mounted schema.
//!
//! 1. **`nodes` on the connections.** Canvas declares `nodes` on every relay
//!    connection type (`schema.graphql`: `edges: [XEdge]`, `nodes: [X]`,
//!    `pageInfo: PageInfo!`). The port used to expose only `edges`.
//! 2. **`PageInfo`.** Canvas declares exactly four fields
//!    (`schema.graphql:8224-8244`): `endCursor: String`, `hasNextPage:
//!    Boolean!`, `hasPreviousPage: Boolean!`, `startCursor: String`. The port
//!    used to expose only `hasNextPage` and `endCursor`.
//! 3. **`_id` on the object types.** Canvas declares `_id: ID!` — the legacy
//!    canvas id — on every type that implements `Interfaces::LegacyIDInterface`
//!    (`app/graphql/interfaces/legacy_id_interface.rb:22`). The port's
//!    `Course`, `Assignment`, `Account`, `User` and `Quiz` carried no `_id`.
//!
//! The schema shape is checked by introspection against the mounted schema,
//! and the *semantics* are checked by running the queries: `nodes` must carry
//! the same list as `edges`, `startCursor` must be the first edge's cursor,
//! and `hasPreviousPage` must follow Canvas' rule — it is **not** the
//! negation of `hasNextPage`.

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use star_common::AppState;

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "gql-relay-{}-{}",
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
    let prefix = run_prefix();
    Some((server, pool, prefix))
}

async fn seed_user(pool: &PgPool, prefix: &str, name: &str, role: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO users (name, email, password_hash, role) VALUES ($1,$2,$3,$4) RETURNING id",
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
    sqlx::query_scalar("INSERT INTO courses (name, course_code) VALUES ($1,$2) RETURNING id")
        .bind(name)
        .bind(format!("{prefix}-{name}"))
        .fetch_one(pool)
        .await
        .expect("seed course")
}

async fn seed_enrollment(pool: &PgPool, user_id: i64, course_id: i64, role: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO enrollments (user_id, course_id, role, workflow_state) \
         VALUES ($1,$2,$3,'active') RETURNING id",
    )
    .bind(user_id)
    .bind(course_id)
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed enrollment")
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
    resp.json::<Value>()
}

fn error_messages(body: &Value) -> String {
    body.get("errors")
        .and_then(|e| e.as_array())
        .map(|arr| {
            arr.iter()
                .map(|e| e["message"].as_str().unwrap_or("").to_string())
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .unwrap_or_default()
}

/// The type of one field, rendered the way GraphQL renders it.
fn field_type(type_: &Value) -> String {
    match type_["kind"].as_str().unwrap_or("") {
        "NON_NULL" => format!("{}!", field_type(&type_["ofType"])),
        "LIST" => format!("[{}]", field_type(&type_["ofType"])),
        other => type_["name"].as_str().unwrap_or(other).to_string(),
    }
}

fn field_of(type_: &Value, name: &str) -> Option<Value> {
    type_["fields"]
        .as_array()?
        .iter()
        .find(|f| f["name"].as_str() == Some(name))
        .cloned()
}

// ---------------------------------------------------------------------------
// 1. `nodes` on the connections
// ---------------------------------------------------------------------------

/// Every relay connection the port mounts exposes `nodes`, with Canvas' shape:
/// a nullable list of nullable nodes (`nodes: [X]`, `schema.graphql`).
#[tokio::test]
async fn connections_expose_nodes_with_canvas_shape() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;

    // Every connection type the port mounts, and the node type Canvas pairs
    // it with (`schema.graphql`).
    let expected: &[(&str, &str)] = &[
        ("AssignmentConnection", "Assignment"),
        ("AssignmentGroupConnection", "AssignmentGroup"),
        ("ConversationMessageConnection", "ConversationMessage"),
        (
            "ConversationParticipantConnection",
            "ConversationParticipant",
        ),
        ("DiscussionConnection", "Discussion"),
        ("DiscussionEntryConnection", "DiscussionEntry"),
        ("EnrollmentConnection", "Enrollment"),
        ("ExternalToolConnection", "ExternalTool"),
        ("FolderConnection", "Folder"),
        ("GroupConnection", "Group"),
        ("GroupMembershipConnection", "GroupMembership"),
        ("GroupSetConnection", "GroupSet"),
        ("InstitutionalTagConnection", "InstitutionalTag"),
        ("ModuleConnection", "Module"),
        ("ModuleItemConnection", "ModuleItem"),
        ("PageConnection", "Page"),
        ("ProficiencyRatingConnection", "ProficiencyRating"),
        ("QuizConnection", "Quiz"),
        ("QuizSubmissionConnection", "QuizSubmission"),
        ("RubricConnection", "Rubric"),
        ("SubmissionConnection", "Submission"),
        ("UserConnection", "User"),
    ];

    let body = gql_post(
        &server,
        &auth(admin, "admin"),
        r#"
        query {
          assignmentConnection: __type(name: "AssignmentConnection") {
            name
            fields { name type { kind name ofType { kind name ofType { kind name } } } }
          }
          userConnection: __type(name: "UserConnection") {
            name
            fields { name type { kind name ofType { kind name ofType { kind name } } } }
          }
          folderConnection: __type(name: "FolderConnection") {
            name
            fields { name type { kind name ofType { kind name ofType { kind name } } } }
          }
          quizConnection: __type(name: "QuizConnection") {
            name
            fields { name type { kind name ofType { kind name ofType { kind name } } } }
          }
          submissionConnection: __type(name: "SubmissionConnection") {
            name
            fields { name type { kind name ofType { kind name ofType { kind name } } } }
          }
        }
        "#,
        json!({}),
    )
    .await;

    let errors = error_messages(&body);
    assert!(errors.is_empty(), "introspection must not fail: {errors}");

    // The five sampled above are checked against Canvas' exact shape; the
    // rest are checked for the presence of the field below.
    for (alias, connection, node) in [
        ("assignmentConnection", "AssignmentConnection", "Assignment"),
        ("userConnection", "UserConnection", "User"),
        ("folderConnection", "FolderConnection", "Folder"),
        ("quizConnection", "QuizConnection", "Quiz"),
        ("submissionConnection", "SubmissionConnection", "Submission"),
    ] {
        let type_ = &body["data"][alias];
        assert_eq!(
            type_["name"], connection,
            "the schema must mount {connection}: {body}"
        );
        let nodes = field_of(type_, "nodes")
            .unwrap_or_else(|| panic!("{connection} must expose `nodes`: {body}"));
        assert_eq!(
            field_type(&nodes["type"]),
            format!("[{node}]"),
            "Canvas declares `nodes: [{node}]` on {connection} (a nullable list of nullable \
             nodes): {body}"
        );
    }

    // Every other connection type must carry the field too.
    // Two connection types the port mounts that Canvas does not declare at
    // all, so there is no Canvas shape to match: `LearningOutcomeConnection`
    // carries `LearningOutcome` (Canvas' equivalent is
    // `LearningOutcomeGroupConnection`, whose nodes are `LearningOutcomeGroup`)
    // and `QuizQuestionConnection` carries the port's `QuizItem` row. They
    // still have to expose `nodes`.
    let port_specific: &[(&str, &str)] = &[
        ("LearningOutcomeConnection", "LearningOutcome"),
        ("QuizQuestionConnection", "QuizItem"),
    ];

    let body = gql_post(
        &server,
        &auth(admin, "admin"),
        &format!(
            "query {{ {} }}",
            expected
                .iter()
                .enumerate()
                .map(|(i, (name, _))| format!(
                    "c{i}: __type(name: \"{name}\") {{ name fields {{ name type {{ kind name ofType \
                     {{ kind name ofType {{ kind name }} }} }} }} }}"
                ))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        json!({}),
    )
    .await;
    let errors = error_messages(&body);
    assert!(errors.is_empty(), "introspection must not fail: {errors}");

    let port_body = gql_post(
        &server,
        &auth(admin, "admin"),
        &format!(
            "query {{ {} }}",
            port_specific
                .iter()
                .enumerate()
                .map(|(i, (name, _))| format!(
                    "p{i}: __type(name: \"{name}\") {{ name fields {{ name type {{ kind name ofType \
                     {{ kind name ofType {{ kind name }} }} }} }} }}"
                ))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        json!({}),
    )
    .await;
    let errors = error_messages(&port_body);
    assert!(errors.is_empty(), "introspection must not fail: {errors}");
    for (i, (name, node)) in port_specific.iter().enumerate() {
        let type_ = &port_body["data"][&format!("p{i}")];
        assert!(
            !type_.is_null(),
            "the schema must mount {name}: {port_body}"
        );
        let nodes = field_of(type_, "nodes")
            .unwrap_or_else(|| panic!("{name} must expose `nodes`: {port_body}"));
        assert_eq!(
            field_type(&nodes["type"]),
            format!("[{node}]"),
            "{name} must expose `nodes: [{node}]`: {port_body}"
        );
    }

    for (i, (name, node)) in expected.iter().enumerate() {
        let type_ = &body["data"][&format!("c{i}")];
        assert!(!type_.is_null(), "the schema must mount {name}: {body}");
        let nodes = field_of(type_, "nodes")
            .unwrap_or_else(|| panic!("{name} must expose `nodes`: {body}"));
        assert_eq!(
            field_type(&nodes["type"]),
            format!("[{node}]"),
            "Canvas declares `nodes: [{node}]` on {name}: {body}"
        );
    }

    cleanup(&pool, &prefix).await;
}

/// `nodes` carries the same list as `edges`, in the same order.
#[tokio::test]
async fn nodes_and_edges_carry_the_same_list() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "RelayCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    // A second enrolled user, so the connection is not a single edge.
    let other = seed_user(&pool, &prefix, "Other", "student").await;
    seed_enrollment(&pool, other, course, "student").await;

    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        r#"
        query($courseId: ID!) {
          course(id: $courseId) {
            usersConnection {
              edges { cursor node { id } }
              nodes { id }
              pageInfo { hasNextPage hasPreviousPage endCursor startCursor }
            }
          }
        }
        "#,
        json!({ "courseId": course.to_string() }),
    )
    .await;

    let errors = error_messages(&body);
    assert!(errors.is_empty(), "the query must be answered: {errors}");

    let conn = &body["data"]["course"]["usersConnection"];
    let edges = conn["edges"].as_array().expect("edges array");
    let nodes = conn["nodes"].as_array().expect("nodes array");
    assert!(
        !edges.is_empty(),
        "the seeded course must have edges: {body}"
    );
    assert_eq!(
        edges.len(),
        nodes.len(),
        "nodes must carry the same list as edges: {body}"
    );
    for (edge, node) in edges.iter().zip(nodes.iter()) {
        assert_eq!(
            edge["node"]["id"],
            node["id"],
            "node {i} must be the edge's node: {body}",
            i = nodes.iter().position(|n| n == node).unwrap_or(0)
        );
    }
}

// ---------------------------------------------------------------------------
// 2. `PageInfo`
// ---------------------------------------------------------------------------

/// `PageInfo` carries exactly the four fields Canvas declares, with Canvas'
/// types.
#[tokio::test]
async fn page_info_carries_canvas_fields() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;

    let body = gql_post(
        &server,
        &auth(admin, "admin"),
        r#"
        query {
          __type(name: "PageInfo") {
            name
            fields { name type { kind name ofType { kind name ofType { kind name } } } }
          }
        }
        "#,
        json!({}),
    )
    .await;

    let errors = error_messages(&body);
    assert!(errors.is_empty(), "introspection must not fail: {errors}");

    let page_info = &body["data"]["__type"];
    assert_eq!(
        page_info["name"], "PageInfo",
        "PageInfo must be mounted: {body}"
    );

    let expected = [
        ("endCursor", "String"),
        ("hasNextPage", "Boolean!"),
        ("hasPreviousPage", "Boolean!"),
        ("startCursor", "String"),
    ];
    for (name, want) in expected {
        let field = field_of(page_info, name)
            .unwrap_or_else(|| panic!("PageInfo must expose `{name}`: {body}"));
        assert_eq!(
            field_type(&field["type"]),
            want,
            "Canvas declares `{name}: {want}` on PageInfo (schema.graphql:8224-8244): {body}"
        );
    }

    let fields: Vec<&str> = page_info["fields"]
        .as_array()
        .expect("fields")
        .iter()
        .map(|f| f["name"].as_str().expect("field name"))
        .collect();
    assert_eq!(
        fields.len(),
        expected.len(),
        "Canvas declares exactly four fields on PageInfo: {fields:?}"
    );

    cleanup(&pool, &prefix).await;
}

/// `hasPreviousPage` follows Canvas: it is true when the client resumed the
/// connection with an `after` cursor, and it is **not** the negation of
/// `hasNextPage`. `startCursor` is the first edge's cursor and is null when
/// the page is empty.
#[tokio::test]
async fn page_info_semantics_follow_canvas() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "RelayCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    for n in 0..3 {
        let student = seed_user(&pool, &prefix, &format!("Student{n}"), "student").await;
        seed_enrollment(&pool, student, course, "student").await;
    }

    let query = r#"
        query($courseId: ID!, $after: String, $first: Int) {
          course(id: $courseId) {
            usersConnection(first: $first, after: $after) {
              edges { cursor node { id } }
              pageInfo { hasNextPage hasPreviousPage endCursor startCursor }
            }
          }
        }
        "#;

    // -- the first page ----------------------------------------------------
    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        query,
        json!({ "courseId": course.to_string(), "after": null, "first": 2 }),
    )
    .await;
    let errors = error_messages(&body);
    assert!(errors.is_empty(), "the query must be answered: {errors}");

    let conn = &body["data"]["course"]["usersConnection"];
    let page = &conn["pageInfo"];
    let edges = conn["edges"].as_array().expect("edges array");

    assert_eq!(
        page["hasPreviousPage"], false,
        "a connection entered without an `after` cursor starts at the head of the \
         collection, so Canvas answers hasPreviousPage: false: {body}"
    );
    assert_eq!(
        page["hasNextPage"], true,
        "there are more users on the next page: {body}"
    );
    assert_eq!(
        page["startCursor"], edges[0]["cursor"],
        "startCursor is the first edge's cursor: {body}"
    );
    assert_eq!(
        page["endCursor"],
        edges[edges.len() - 1]["cursor"],
        "endCursor is the last edge's cursor: {body}"
    );

    // -- the second page, resumed with `after` -----------------------------
    let after = page["endCursor"].as_str().expect("endCursor").to_string();
    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        query,
        json!({ "courseId": course.to_string(), "after": after, "first": 2 }),
    )
    .await;
    let errors = error_messages(&body);
    assert!(errors.is_empty(), "the query must be answered: {errors}");

    let conn = &body["data"]["course"]["usersConnection"];
    let page = &conn["pageInfo"];
    let edges = conn["edges"].as_array().expect("edges array");

    assert_eq!(
        page["hasPreviousPage"], true,
        "a connection entered with an `after` cursor may have items before the current \
         window, so Canvas answers hasPreviousPage: true: {body}"
    );
    assert_eq!(
        page["startCursor"], edges[0]["cursor"],
        "startCursor is the first edge's cursor: {body}"
    );
    // The last page: hasNextPage is false while hasPreviousPage is true —
    // the two are not negations of each other.
    assert_eq!(
        page["hasNextPage"], false,
        "the last page has no next page: {body}"
    );
    assert_eq!(
        page["hasPreviousPage"], true,
        "the last page still hasPreviousPage: true, which is why hasPreviousPage is not \
         the negation of hasNextPage: {body}"
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// 3. `_id` on the object types
// ---------------------------------------------------------------------------

/// The types the frontend selects `_id` on carry it with Canvas' shape:
/// `_id: ID!`, the legacy canvas id.
#[tokio::test]
async fn object_types_carry_the_legacy_id() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let admin = seed_user(&pool, &prefix, "Admin", "admin").await;

    let body = gql_post(
        &server,
        &auth(admin, "admin"),
        r#"
        query {
          course: __type(name: "Course") { name fields { name type { kind name ofType { kind name } } } }
          assignment: __type(name: "Assignment") { name fields { name type { kind name ofType { kind name } } } }
          account: __type(name: "Account") { name fields { name type { kind name ofType { kind name } } } }
          user: __type(name: "User") { name fields { name type { kind name ofType { kind name } } } }
          quiz: __type(name: "Quiz") { name fields { name type { kind name ofType { kind name } } } }
        }
        "#,
        json!({}),
    )
    .await;

    let errors = error_messages(&body);
    assert!(errors.is_empty(), "introspection must not fail: {errors}");

    for (alias, name) in [
        ("course", "Course"),
        ("assignment", "Assignment"),
        ("account", "Account"),
        ("user", "User"),
        ("quiz", "Quiz"),
    ] {
        let type_ = &body["data"][alias];
        assert_eq!(type_["name"], name, "the schema must mount {name}: {body}");
        let id =
            field_of(type_, "_id").unwrap_or_else(|| panic!("{name} must expose `_id`: {body}"));
        assert_eq!(
            field_type(&id["type"]),
            "ID!",
            "Canvas declares `_id: ID!` on {name} (app/graphql/interfaces/\
             legacy_id_interface.rb:22): {body}"
        );
    }

    cleanup(&pool, &prefix).await;
}

/// `_id` carries the legacy canvas id — the same value the port renders on
/// `id` — and it round-trips through `legacyNode(_id:, type:)`, which is how
/// the Canvas frontend uses it.
#[tokio::test]
async fn legacy_id_round_trips_through_legacy_node() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "RelayCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;

    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        r#"
        query($courseId: ID!) {
          course(id: $courseId) { id _id name }
          node: legacyNode(_id: $courseId, type: Course) {
            ... on Course { id _id name }
          }
        }
        "#,
        json!({ "courseId": course.to_string() }),
    )
    .await;

    let errors = error_messages(&body);
    assert!(errors.is_empty(), "the query must be answered: {errors}");

    let course = &body["data"]["course"];
    let node = &body["data"]["node"];
    assert_eq!(
        course["_id"], node["_id"],
        "the `_id` the course query returns must be the one legacyNode resolves: {body}"
    );
    assert_eq!(
        course["_id"], course["id"],
        "the port renders the plain legacy id on both `id` and `_id`: {body}"
    );
    assert_eq!(node["name"], course["name"], "{body}");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// Teardown
// ---------------------------------------------------------------------------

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
