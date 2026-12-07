//! The diagnostic behind `operations.manifest.json`.
//!
//! It runs every operation in the manifest against the mounted schema and
//! prints the outcome and the schema errors, so the manifest's verdicts and
//! reasons can be re-derived from evidence instead of from a guess:
//!
//! ```text
//! cargo test -p star-graphql --test manifest_verdict_probe -- --nocapture
//! ```
//!
//! The output feeds `tools/rewrite_manifest.py`, which rewrites the manifest's
//! verdicts and FAIL reasons from it. The manifest itself is re-checked
//! against the mounted schema by `tests/operations_manifest_integration.rs`.
//!
//! The probe is also a gate, and that is what keeps the manifest reproducible
//! from this probe. `tools/rewrite_manifest.py` derives a verdict from one
//! measurement only: the mounted schema ANSWERED the operation, so the verdict
//! is PASS, and it REJECTED it, so the verdict is FAIL. The probe asserts
//! exactly that rule against the manifest, for every operation, so a stale
//! variable -- an id that matches no seeded row -- or a hand-edited verdict
//! fails HERE, where the verdict was measured, and not in a document that
//! merely quotes the measurement.
//!
//! `cargo test` swallows the stdout of a passing test, so the probe writes
//! its report through a child process (the child inherits the test runner's
//! real stdout, which libtest does not capture) and to `$GITHUB_STEP_SUMMARY`
//! when that variable is set. The log is the channel the manifest is
//! regenerated from in CI.

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use star_common::AppState;

#[path = "support/frontend_operations.rs"]
mod frontend_operations;

use frontend_operations::*;

const MANIFEST: &str = include_str!("../operations.manifest.json");

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "gql-probe-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

async fn setup() -> (TestServer, PgPool, String) {
    let db_url = std::env::var("DATABASE_URL").expect("DATABASE_URL");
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
    (TestServer::new(app).expect("build"), pool, run_prefix())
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

/// An assignment in the course, the way Canvas leaves one behind.
async fn seed_assignment(pool: &PgPool, course_id: i64, title: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO assignments (course_id, title, description, points_possible, \
                                 due_at, anonymize_students) \
         VALUES ($1, $2, NULL, 10, now() + interval '7 days', false) RETURNING id",
    )
    .bind(course_id)
    .bind(title)
    .fetch_one(pool)
    .await
    .expect("seed assignment")
}

/// A graded submission, shaped the way Canvas leaves one behind.
async fn seed_submission(
    pool: &PgPool,
    assignment_id: i64,
    user_id: i64,
    score: f64,
    grade: &str,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO submissions (assignment_id, user_id, body, score, grade, \
         submission_type, workflow_state, graded_at, posted_at) \
         VALUES ($1, $2, 'answer', $3, $4, 'online_text_entry', 'graded', now(), now()) \
         RETURNING id",
    )
    .bind(assignment_id)
    .bind(user_id)
    .bind(score)
    .bind(grade)
    .fetch_one(pool)
    .await
    .expect("seed submission")
}

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token");
    format!("Bearer {token}")
}

#[tokio::test]
async fn probe_prints_every_manifest_outcome() {
    let (server, pool, prefix) = setup().await;
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let course = seed_course(&pool, &prefix, "ProbeCourse").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    let assignment = seed_assignment(&pool, course, "Probe Assignment").await;
    // The student's own submission: `GetStudentAssignment` asks for the
    // assignment and the submission together, so the probe runs it against
    // rows that exist rather than against ids that do not.
    let submission = seed_submission(&pool, assignment, teacher, 88.0, "88").await;
    let token = auth(teacher, "teacher");

    let id = course.to_string();
    let cases: Vec<(&str, &str, Value)> = vec![
        (
            "GetAssignmentGroupsQuery",
            GETASSIGNMENTGROUPSQUERY_DOCUMENT,
            json!({ "courseId": id }),
        ),
        (
            "GetCourseName",
            GETCOURSENAME_DOCUMENT,
            json!({ "courseId": id }),
        ),
        (
            "GetGroupQuery",
            GETGROUPQUERY_DOCUMENT,
            json!({ "groupId": "1" }),
        ),
        (
            "GetInternalSettings",
            GETINTERNALSETTINGS_DOCUMENT,
            json!({}),
        ),
        (
            "GetAssignments",
            GETASSIGNMENTS_DOCUMENT,
            json!({ "courseID": id, "gradingPeriodID": null, "studentId": id, "after": null }),
        ),
        (
            "GetAssignmentsQuery",
            GETASSIGNMENTSQUERY_DOCUMENT,
            json!({ "courseId": id, "searchTerm": null, "after": null }),
        ),
        (
            "GetQuizzesQuery",
            GETQUIZZESQUERY_DOCUMENT,
            json!({ "courseId": id, "searchTerm": null, "after": null }),
        ),
        (
            "GetFilesQuery",
            GETFILESQUERY_DOCUMENT,
            json!({ "courseId": id, "searchTerm": null, "after": null }),
        ),
        (
            "GetPagesQuery",
            GETPAGESQUERY_DOCUMENT,
            json!({ "courseId": id, "searchTerm": null, "after": null }),
        ),
        (
            "GetCourseFolders",
            GETCOURSEFOLDERS_DOCUMENT,
            json!({ "courseId": id }),
        ),
        (
            "GetCourseQuery",
            GETCOURSEQUERY_DOCUMENT,
            json!({ "courseId": id }),
        ),
        (
            "GetCourseUserQuery",
            GETCOURSEUSERQUERY_DOCUMENT,
            json!({ "courseId": id }),
        ),
        (
            "GetCourseProficiencyRatings",
            GETCOURSEPROFICIENCYRATINGS_DOCUMENT,
            json!({ "courseID": id, "cursor": null }),
        ),
        (
            "GetAccountOutcomeProficiency",
            GETACCOUNTOUTCOMEPROFICIENCY_DOCUMENT,
            json!({ "contextId": "1", "proficiencyRatingsCursor": null }),
        ),
        (
            "LearningOutcomesGroupQuery",
            LEARNINGOUTCOMESGROUPQUERY_DOCUMENT,
            json!({ "id": id, "type": "Course", "rootGroupId": "1", "includeGlobalRootGroup": false, "parentAccountsCursor": null }),
        ),
        (
            "SearchOutcomeAlignmentsQuery",
            SEARCHOUTCOMEALIGNMENTSQUERY_DOCUMENT,
            json!({ "id": "1", "outcomesCursor": null, "outcomesContextId": id, "outcomesContextType": "Course", "searchQuery": null, "searchFilter": null }),
        ),
        (
            "SaveAssignment",
            SAVEASSIGNMENT_DOCUMENT,
            // The id is the SEEDED assignment, the same way the neighbouring
            // cases use it. A literal id measures the variable and not the
            // port: `updateAssignment` answers "assignment not found: {id}"
            // for an id that matches no row (mutations.rs:459-463), so the
            // probe would report a REJECTED operation the schema answers.
            json!({ "id": assignment.to_string(), "name": "n", "description": null, "dueAt": null, "unlockAt": null, "lockAt": null, "pointsPossible": 10.0, "state": null, "assignmentOverrides": null }),
        ),
        (
            "CreateSubmission",
            CREATESUBMISSION_DOCUMENT,
            json!({ "assignmentLid": assignment.to_string(), "submissionID": submission.to_string(), "type": "online_text_entry", "body": "b", "fileIds": null, "mediaId": null, "resourceLinkLookupUuid": null, "url": null, "studentId": null }),
        ),
        (
            "PostAssignmentGrades",
            POSTASSIGNMENTGRADES_DOCUMENT,
            json!({ "assignmentId": assignment.to_string(), "gradedOnly": false }),
        ),
        (
            "GetConversationsQuery",
            GETCONVERSATIONSQUERY_DOCUMENT,
            json!({ "userID": teacher.to_string(), "filters": null, "searchTerm": null, "myConversations": false, "includeAllConversations": false }),
        ),
        (
            "GetStudentAssignment",
            GETSTUDENTASSIGNMENT_DOCUMENT,
            json!({
                "assignmentLid": assignment.to_string(),
                "submissionID": submission.to_string(),
            }),
        ),
        (
            "GetSubmissionByAssignmentQuery",
            GETSUBMISSIONBYASSIGNMENTQUERY_DOCUMENT,
            json!({ "assignmentId": "1" }),
        ),
        (
            "GetDiscussionsQuery",
            GETDISCUSSIONSQUERY_DOCUMENT,
            json!({ "courseId": id, "searchTerm": null, "after": null }),
        ),
        (
            "getCoursePeopleQuery",
            GETCOURSEPEOPLEQUERY_DOCUMENT,
            // `EnrollmentsSortFieldType` has three members in Canvas
            // (`app/graphql/types/enrollments_sort_input_type.rb:22-28`):
            // `role`, `section_name`, `last_activity_at`. A value outside
            // them is rejected by the validation, not by the schema, so the
            // probe would measure the variable and not the port.
            json!({ "courseId": id, "searchTerm": null, "enrollmentRoleIds": null, "sortField": "name", "sortDirection": null, "enrollmentsSortField": "role", "enrollmentsSortDirection": null }),
        ),
    ];

    let manifest: Value = serde_json::from_str(MANIFEST).expect("manifest");
    let mut report = String::new();
    report.push_str("\n=== PROBE RESULTS ===\n");
    let mut divergences: Vec<String> = Vec::new();
    for (operation, document, variables) in cases {
        let resp = server
            .post("/api/graphql")
            .add_header(axum::http::header::AUTHORIZATION, &token)
            .json(&json!({ "query": document, "variables": variables }))
            .await;
        let body: Value = resp.json::<Value>();
        let errors: Vec<String> = body
            .get("errors")
            .and_then(|e| e.as_array())
            .map(|a| {
                a.iter()
                    .map(|e| e["message"].as_str().unwrap_or("").to_string())
                    .collect()
            })
            .unwrap_or_default();
        let recorded = manifest["operations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["operation"].as_str() == Some(operation))
            .map(|e| e["verdict"].as_str().unwrap_or("?"))
            .unwrap_or("<not in manifest>");
        let actual = if errors.is_empty() {
            "ANSWERED"
        } else {
            "REJECTED"
        };
        // The verdict `tools/rewrite_manifest.py` would write for this
        // measurement: the mounted schema ANSWERED the operation, so PASS,
        // and it REJECTED it, so FAIL. The manifest must already say that,
        // or the manifest is not what the probe measured.
        let measured = if errors.is_empty() { "PASS" } else { "FAIL" };
        if recorded != measured {
            divergences.push(format!(
                "{operation}: the manifest records {recorded}, the mounted schema {} it",
                if errors.is_empty() {
                    "answered"
                } else {
                    "rejected"
                }
            ));
        }
        use std::fmt::Write as _;
        let _ = writeln!(
            report,
            "--- {operation}: recorded={recorded} actual={actual}"
        );
        for e in errors.iter() {
            let _ = writeln!(report, "      err: {e}");
        }
    }
    report.push_str("=== END PROBE ===\n");

    println!("{report}");

    // `cargo test` swallows the stdout of a passing test, so the report is
    // written a second way: through a child process. The child inherits the
    // test runner's real stdout, which libtest does not capture, so the
    // report is in the CI log on every run. This is the channel
    // `tools/rewrite_manifest.py` is fed from.
    print_report(&report);

    // The report also goes to the job summary, where the web UI shows it.
    if let Ok(summary) = std::env::var("GITHUB_STEP_SUMMARY") {
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(summary.as_str())
        {
            use std::io::Write as _;
            let _ = file.write_all(report.as_bytes());
        }
    }

    // The gate. The report is written first, so a divergence is in the CI log
    // with the whole measurement and not only in the panic message.
    //
    // A divergence means the manifest records a verdict the mounted schema
    // does not support, and the two causes are different: a stale VARIABLE
    // (an id that matches no seeded row) or a hand-edited VERDICT. The
    // SaveAssignment case was the first: the probe sent the literal "1" for
    // an assignment it had seeded, the schema rightly rejected it, and the
    // manifest's PASS was never what the probe measured.
    assert!(
        divergences.is_empty(),
        "the manifest's verdicts and this probe disagree: {}",
        divergences.join("; ")
    );
}

/// Write the report where the CI log keeps it.
///
/// libtest captures the stdout of a passing test and the job summary is not
/// readable from the API, so a child process is the one channel that reaches
/// the log every time.
fn print_report(report: &str) {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    let Ok(mut child) = Command::new("sh")
        .arg("-c")
        .arg("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(report.as_bytes());
    }
    let _ = child.wait();
}
