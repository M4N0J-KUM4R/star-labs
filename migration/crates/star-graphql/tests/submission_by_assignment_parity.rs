//! Parity for the Canvas frontend operation `GetSubmissionByAssignmentQuery`
//! (`ui/features/discussion_topics_post/graphql/Queries.js:213-233`).
//!
//! The operation is run **verbatim** — the frontend's own text, with every
//! fragment inlined, from `tests/support/frontend_operations.rs` — against
//! the port's mounted schema, as the actors the Canvas journey uses:
//!
//! * an authorised reader (the course teacher) gets the Canvas answer;
//! * a second student in the same course is **not** exposed — the roster
//!   rule of Canvas' `SubmissionSearch` still holds;
//! * an actor outside the course gets a null node, not an error;
//! * a student does not see a grade that Canvas has not posted yet;
//! * `Query.submission` refuses another student's submission, the way
//!   Canvas' node loader does.
//!
//! Mirrors the conventions of `submissions_discussions_integration.rs`:
//! mounted at `/api/graphql` through axum-test against a real Postgres, raw
//! JSON bodies, unique-per-run email prefix with full teardown, SKIP when
//! DATABASE_URL is unset.

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use star_common::AppState;

#[allow(dead_code)]
#[path = "support/frontend_operations.rs"]
mod frontend_operations;

use frontend_operations::*;

// ---------------------------------------------------------------------------
// Test harness
// ---------------------------------------------------------------------------

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "gql-sbq-{}-{}",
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

async fn seed_course(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO courses (name, course_code)
        VALUES ($1, $2)
        RETURNING id
        "#,
    )
    .bind(name)
    .bind(format!("{prefix}-{name}"))
    .fetch_one(pool)
    .await
    .expect("seed course")
}

async fn seed_enrollment(pool: &PgPool, user_id: i64, course_id: i64, role: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO enrollments (user_id, course_id, role, workflow_state)
        VALUES ($1, $2, $3, 'active')
        RETURNING id
        "#,
    )
    .bind(user_id)
    .bind(course_id)
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed enrollment")
}

/// An assignment in the course. `anonymize_students` is Canvas'
/// `assignments.anonymize_students` (migration 0231): it hides the names of
/// the students from everyone but the student themselves.
async fn seed_assignment(
    pool: &PgPool,
    course_id: i64,
    title: &str,
    anonymize_students: bool,
) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO assignments (course_id, title, description, points_possible,
                                 due_at, anonymize_students)
        VALUES ($1, $2, NULL, 10, now() + interval '7 days', $3)
        RETURNING id
        "#,
    )
    .bind(course_id)
    .bind(title)
    .bind(anonymize_students)
    .fetch_one(pool)
    .await
    .expect("seed assignment")
}

/// A graded submission, shaped the way Canvas leaves one behind.
///
/// Canvas stores the grade in its own `submissions.grade` column as text
/// (`app/models/abstract_assignment.rb:1793-1834`, `score_to_grade`: the score
/// as a string, 88.0 becomes "88"), and an assignment that does not post its
/// grades by hand stamps `posted_at` on the submission
/// (`app/models/submission.rb:1890`). `posted` false reproduces the state
/// before Canvas releases the grade.
async fn seed_submission(
    pool: &PgPool,
    assignment_id: i64,
    user_id: i64,
    score: f64,
    grade: &str,
    posted: bool,
) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO submissions (assignment_id, user_id, body, score, grade,
                                 submission_type, workflow_state, graded_at, posted_at)
        VALUES ($1, $2, 'answer', $3, $4, 'online_text_entry', 'graded', now(),
                CASE WHEN $5 THEN now() ELSE NULL END)
        RETURNING id
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .bind(score)
    .bind(grade)
    .bind(posted)
    .fetch_one(pool)
    .await
    .expect("seed submission")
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

/// Every string in the response, so a negative test can look for a value
/// that must not be there.
fn collect_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => out.push(s.clone()),
        Value::Array(items) => {
            for item in items {
                collect_strings(item, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_strings(v, out);
            }
        }
        _ => {}
    }
}

fn strings_of(value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    collect_strings(value, &mut out);
    out
}

/// The `submissionsConnection.nodes` of the operation's answer.
fn submission_nodes(body: &Value) -> Vec<&Value> {
    assert!(
        body.get("errors").is_none(),
        "unexpected graphql errors: {body}"
    );
    body["data"]["legacyNode"]["submissionsConnection"]["nodes"]
        .as_array()
        .unwrap_or_else(|| panic!("submission nodes array missing: {body}"))
        .iter()
        .collect()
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

// ---------------------------------------------------------------------------
// The authorised reader gets the Canvas answer
// ---------------------------------------------------------------------------

/// The frontend operation, run verbatim, answered for the course teacher.
///
/// Canvas' `Assignment.submissionsConnection` returns every submission of the
/// assignment to a reader who may view the grades
/// (`lib/submission_search.rb:96-106`), and `Submission.grade` /
/// `Submission.user` carry the grade text and the submitter
/// (`app/graphql/interfaces/submission_interface.rb:159-162` and `:261-264`).
#[tokio::test]
async fn frontend_submission_by_assignment_query_returns_the_canvas_result_for_an_authorized_user()
{
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student_a = seed_user(&pool, &prefix, "StudentA", "student").await;
    let student_b = seed_user(&pool, &prefix, "StudentB", "student").await;
    let course = seed_course(&pool, &prefix, "SbqCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student_a, course, "student").await;
    seed_enrollment(&pool, student_b, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Parity Assignment", false).await;
    let sub_a = seed_submission(&pool, assignment, student_a, 88.0, "88", true).await;
    let sub_b = seed_submission(&pool, assignment, student_b, 77.0, "77", true).await;

    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        GETSUBMISSIONBYASSIGNMENTQUERY_DOCUMENT,
        json!({ "assignmentId": assignment.to_string() }),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "unexpected graphql errors: {body}"
    );
    let node = &body["data"]["legacyNode"];
    assert!(
        !node.is_null(),
        "the teacher may read the assignment: {body}"
    );
    assert_eq!(node["id"], assignment.to_string(), "{body}");
    assert_eq!(node["_id"], assignment.to_string(), "{body}");
    assert_eq!(node["name"], "Parity Assignment", "{body}");

    let nodes = submission_nodes(&body);
    assert_eq!(nodes.len(), 2, "the teacher sees both submissions: {body}");

    let find = |sub_id: i64| {
        let want = sub_id.to_string();
        nodes
            .iter()
            .find(|n| n["_id"].as_str() == Some(want.as_str()))
            .unwrap_or_else(|| panic!("no submission node {sub_id}: {body}"))
    };

    let a = find(sub_a);
    assert_eq!(a["id"], sub_a.to_string(), "{body}");
    assert_eq!(a["grade"], "88", "{body}");
    assert_eq!(a["score"], 88.0, "{body}");
    assert_eq!(a["state"], "graded", "{body}");
    assert_eq!(a["user"]["id"], student_a.to_string(), "{body}");
    assert_eq!(a["user"]["_id"], student_a.to_string(), "{body}");
    assert_eq!(a["user"]["name"], "StudentA", "{body}");

    let b = find(sub_b);
    assert_eq!(b["grade"], "77", "{body}");
    assert_eq!(b["score"], 77.0, "{body}");
    assert_eq!(b["user"]["name"], "StudentB", "{body}");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The roster rule still holds: no other student's submission
// ---------------------------------------------------------------------------

/// A student sees their own submission only.
///
/// Canvas' `SubmissionSearch` gives a reader who may only read their own
/// grades (`read_grades`) the submissions of that reader alone
/// (`lib/submission_search.rb:96-106`), and the port's roster rule does the
/// same. The negative half matters as much as the positive one: the answer
/// must not carry the other student's name anywhere.
#[tokio::test]
async fn the_same_query_never_exposes_another_students_submission() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student_a = seed_user(&pool, &prefix, "StudentA", "student").await;
    let student_b = seed_user(&pool, &prefix, "StudentB", "student").await;
    let course = seed_course(&pool, &prefix, "SbqRosterCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student_a, course, "student").await;
    seed_enrollment(&pool, student_b, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Roster Assignment", false).await;
    let sub_a = seed_submission(&pool, assignment, student_a, 88.0, "88", true).await;
    let sub_b = seed_submission(&pool, assignment, student_b, 77.0, "77", true).await;

    let variables = json!({ "assignmentId": assignment.to_string() });

    // Student A: their own submission, and nothing else.
    let body = gql_post(
        &server,
        &auth(student_a, "student"),
        GETSUBMISSIONBYASSIGNMENTQUERY_DOCUMENT,
        variables.clone(),
    )
    .await;
    let nodes = submission_nodes(&body);
    assert_eq!(nodes.len(), 1, "a student sees one submission: {body}");
    assert_eq!(nodes[0]["_id"], sub_a.to_string(), "{body}");
    assert_eq!(nodes[0]["user"]["id"], student_a.to_string(), "{body}");
    assert_eq!(nodes[0]["user"]["name"], "StudentA", "{body}");

    // The other student's submission and name are nowhere in the answer.
    let strings = strings_of(&body);
    assert!(
        !strings.contains(&"StudentB".to_string()),
        "the other student's name must not appear: {body}"
    );
    // Every submission in the answer is the caller's own: the submitter's id
    // and name travel together, so this cannot be fooled by an id that
    // happens to equal another row's id.
    for node in &nodes {
        assert_eq!(
            node["user"]["id"],
            student_a.to_string(),
            "every submission in the answer must be the caller's own: {body}"
        );
        assert_eq!(
            node["user"]["name"], "StudentA",
            "every submission in the answer must be the caller's own: {body}"
        );
    }

    // Student B, the same other way round.
    let body = gql_post(
        &server,
        &auth(student_b, "student"),
        GETSUBMISSIONBYASSIGNMENTQUERY_DOCUMENT,
        variables.clone(),
    )
    .await;
    let nodes = submission_nodes(&body);
    assert_eq!(nodes.len(), 1, "a student sees one submission: {body}");
    assert_eq!(nodes[0]["_id"], sub_b.to_string(), "{body}");

    // The teacher still sees both: the roster rule is a rule about students.
    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        GETSUBMISSIONBYASSIGNMENTQUERY_DOCUMENT,
        variables,
    )
    .await;
    let nodes = submission_nodes(&body);
    assert_eq!(nodes.len(), 2, "the teacher sees both: {body}");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The read gate still holds for an actor outside the course
// ---------------------------------------------------------------------------

/// An actor who is not in the course gets a null node, not an error.
///
/// Canvas answers a node whose read permission is missing with a null node
/// (`app/graphql/graphql_node_loader.rb:23` and `:356-360`), and the port's
/// per-node read gate does the same.
#[tokio::test]
async fn an_actor_outside_the_course_gets_a_null_node() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let outsider = seed_user(&pool, &prefix, "Outsider", "student").await;
    let course = seed_course(&pool, &prefix, "SbqHiddenCourse").await;
    let other_course = seed_course(&pool, &prefix, "SbqOtherCourse").await;
    seed_enrollment(&pool, student, course, "student").await;
    seed_enrollment(&pool, outsider, other_course, "student").await;
    let assignment = seed_assignment(&pool, course, "Hidden Assignment", false).await;
    seed_submission(&pool, assignment, student, 88.0, "88", true).await;

    let body = gql_post(
        &server,
        &auth(outsider, "student"),
        GETSUBMISSIONBYASSIGNMENTQUERY_DOCUMENT,
        json!({ "assignmentId": assignment.to_string() }),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "a permission miss is null, not an error: {body}"
    );
    assert!(
        body["data"]["legacyNode"].is_null(),
        "an outsider must not read the assignment: {body}"
    );

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// A grade Canvas has not posted is not the student's to read
// ---------------------------------------------------------------------------

/// A student does not see a grade that has not been released.
///
/// Canvas hides the grade of a submission whose grade is not posted
/// (`Submission#hide_grade_from_student?`,
/// `app/models/submission.rb:3246-3254`) and answers null for both `grade`
/// and `score` (`protect_submission_grades`,
/// `app/graphql/interfaces/submission_interface.rb:116-121`). The teacher,
/// who may view the grades, sees it either way.
#[tokio::test]
async fn a_student_does_not_see_a_grade_that_is_not_posted_yet() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "SbqPostingCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Posting Assignment", false).await;
    let sub = seed_submission(&pool, assignment, student, 88.0, "88", false).await;

    let variables = json!({ "assignmentId": assignment.to_string() });

    // The student: the grade is not posted, so it is null.
    let body = gql_post(
        &server,
        &auth(student, "student"),
        GETSUBMISSIONBYASSIGNMENTQUERY_DOCUMENT,
        variables.clone(),
    )
    .await;
    let nodes = submission_nodes(&body);
    assert_eq!(nodes.len(), 1, "{body}");
    assert!(nodes[0]["grade"].is_null(), "unposted grade: {body}");
    assert!(nodes[0]["score"].is_null(), "unposted score: {body}");

    // The teacher may view the grades, so the grade is there.
    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        GETSUBMISSIONBYASSIGNMENTQUERY_DOCUMENT,
        variables.clone(),
    )
    .await;
    let nodes = submission_nodes(&body);
    assert_eq!(nodes[0]["grade"], "88", "{body}");
    assert_eq!(nodes[0]["score"], 88.0, "{body}");

    // Canvas posts the grade, and the student sees it from then on.
    sqlx::query("UPDATE submissions SET posted_at = now() WHERE id = $1")
        .bind(sub)
        .execute(&pool)
        .await
        .expect("post the grade");

    let body = gql_post(
        &server,
        &auth(student, "student"),
        GETSUBMISSIONBYASSIGNMENTQUERY_DOCUMENT,
        variables,
    )
    .await;
    let nodes = submission_nodes(&body);
    assert_eq!(nodes[0]["grade"], "88", "posted grade: {body}");
    assert_eq!(nodes[0]["score"], 88.0, "posted score: {body}");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// `Query.submission` refuses another student's submission
// ---------------------------------------------------------------------------

/// `Query.submission(assignmentId:, userId:)` is a null for another
/// student's submission.
///
/// Canvas routes that branch through `GraphQLNodeLoader.load`, which applies
/// the submission's read permission
/// (`app/graphql/types/query_type.rb:152-162` and
/// `app/graphql/graphql_node_loader.rb:213-220`), so a student asking for
/// somebody else's submission gets a null submission.
#[tokio::test]
async fn query_submission_never_answers_another_students_submission() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student_a = seed_user(&pool, &prefix, "StudentA", "student").await;
    let student_b = seed_user(&pool, &prefix, "StudentB", "student").await;
    let outsider = seed_user(&pool, &prefix, "Outsider", "student").await;
    let course = seed_course(&pool, &prefix, "SbqQueryCourse").await;
    let other_course = seed_course(&pool, &prefix, "SbqQueryOtherCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student_a, course, "student").await;
    seed_enrollment(&pool, student_b, course, "student").await;
    seed_enrollment(&pool, outsider, other_course, "student").await;
    let assignment = seed_assignment(&pool, course, "Query Assignment", false).await;
    let sub_a = seed_submission(&pool, assignment, student_a, 88.0, "88", true).await;
    let sub_b = seed_submission(&pool, assignment, student_b, 77.0, "77", true).await;

    let query = "query ($assignmentId: ID!, $userId: ID!) { \
                 submission(assignmentId: $assignmentId, userId: $userId) \
                 { id grade score user { id name } } }";

    // Student A asking for student B: null.
    let body = gql_post(
        &server,
        &auth(student_a, "student"),
        query,
        json!({ "assignmentId": assignment.to_string(), "userId": student_b.to_string() }),
    )
    .await;
    assert!(
        body.get("errors").is_none(),
        "a permission miss is null, not an error: {body}"
    );
    assert!(
        body["data"]["submission"].is_null(),
        "another student's submission must not be answered: {body}"
    );
    let strings = strings_of(&body);
    assert!(
        !strings.contains(&"StudentB".to_string()),
        "another student's name must not appear: {body}"
    );

    // Student A asking for their own: the submission.
    let body = gql_post(
        &server,
        &auth(student_a, "student"),
        query,
        json!({ "assignmentId": assignment.to_string(), "userId": student_a.to_string() }),
    )
    .await;
    assert_eq!(
        body["data"]["submission"]["id"],
        sub_a.to_string(),
        "{body}"
    );
    assert_eq!(body["data"]["submission"]["grade"], "88", "{body}");

    // An outsider asking for student A: null.
    let body = gql_post(
        &server,
        &auth(outsider, "student"),
        query,
        json!({ "assignmentId": assignment.to_string(), "userId": student_a.to_string() }),
    )
    .await;
    assert!(
        body["data"]["submission"].is_null(),
        "an outsider must not read the submission: {body}"
    );

    // The teacher asking for student B: the submission.
    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        query,
        json!({ "assignmentId": assignment.to_string(), "userId": student_b.to_string() }),
    )
    .await;
    assert_eq!(
        body["data"]["submission"]["id"],
        sub_b.to_string(),
        "{body}"
    );
    assert_eq!(body["data"]["submission"]["grade"], "77", "{body}");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// An anonymised assignment hides the submitter
// ---------------------------------------------------------------------------

/// `Submission.user` is null for an anonymised assignment.
///
/// Canvas hides the submitter when the assignment anonymises its students and
/// the caller is not the student themselves
/// (`Submission#can_read_submission_user_name?`,
/// `app/models/submission.rb:761-769`).
#[tokio::test]
async fn an_anonymised_assignment_hides_the_submitter() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "SbqAnonCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Anonymous Assignment", true).await;
    seed_submission(&pool, assignment, student, 88.0, "88", true).await;

    let variables = json!({ "assignmentId": assignment.to_string() });

    // The teacher: the submitter's name is hidden.
    let body = gql_post(
        &server,
        &auth(teacher, "teacher"),
        GETSUBMISSIONBYASSIGNMENTQUERY_DOCUMENT,
        variables.clone(),
    )
    .await;
    let nodes = submission_nodes(&body);
    assert_eq!(nodes.len(), 1, "{body}");
    assert!(nodes[0]["user"].is_null(), "the name is hidden: {body}");
    assert_eq!(nodes[0]["grade"], "88", "the grade is not hidden: {body}");

    // The student: they may read their own name.
    let body = gql_post(
        &server,
        &auth(student, "student"),
        GETSUBMISSIONBYASSIGNMENTQUERY_DOCUMENT,
        variables,
    )
    .await;
    let nodes = submission_nodes(&body);
    assert_eq!(nodes.len(), 1, "{body}");
    assert_eq!(nodes[0]["user"]["name"], "Student", "{body}");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The mounted schema carries Canvas' field shapes
// ---------------------------------------------------------------------------

/// `Submission.grade` is a nullable String and `Submission.user` is a
/// nullable User — Canvas' own declarations
/// (`app/graphql/interfaces/submission_interface.rb:159-162` and `:261-264`).
#[tokio::test]
async fn the_mounted_schema_carries_the_canvas_submission_fields() {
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
          __type(name: "Submission") {
            fields { name type { kind name ofType { kind name } } }
          }
        }
        "#,
        json!({}),
    )
    .await;

    assert!(
        body.get("errors").is_none(),
        "introspection must not fail: {body}"
    );
    let fields = body["data"]["__type"]["fields"]
        .as_array()
        .expect("fields array")
        .iter()
        .map(|f| {
            (
                f["name"].as_str().unwrap_or_default().to_string(),
                f["type"]["kind"].as_str().unwrap_or_default().to_string(),
                f["type"]["name"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect::<Vec<_>>();

    let find = |name: &str| -> (String, String, String) {
        fields
            .iter()
            .find(|(n, _, _)| n == name)
            .cloned()
            .unwrap_or_else(|| panic!("Submission has no {name} field: {fields:?}"))
    };

    assert_eq!(
        find("grade"),
        (
            "grade".to_string(),
            "SCALAR".to_string(),
            "String".to_string()
        ),
        "Canvas declares `grade` as a nullable String: {fields:?}"
    );
    assert_eq!(
        find("user"),
        ("user".to_string(), "OBJECT".to_string(), "User".to_string()),
        "Canvas declares `user` as a nullable User: {fields:?}"
    );
    assert_eq!(
        find("score"),
        (
            "score".to_string(),
            "SCALAR".to_string(),
            "Float".to_string()
        ),
        "Canvas declares `score` as a nullable Float: {fields:?}"
    );

    cleanup(&pool, &prefix).await;
}
