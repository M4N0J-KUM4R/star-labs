//! The assignment → submit → grade → reload workflow, through the real
//! router and PostgreSQL.
//!
//! Canvas' contract, verified step by step against the pinned Rails source
//! and the recorded corpus:
//!
//! * a teacher creates the assignment
//!   (`AssignmentsApiController#create` — `manage_assignments_add`);
//! * the enrolled student submits on the Canvas-shaped nested route
//!   (`config/routes.rb:1549` — `POST /courses/:course_id/assignments/
//!   :assignment_id/submissions`);
//! * an authorized teacher grades with `submission[posted_grade]`
//!   (`submissions_api_controller.rb:910` — the only grade key Canvas
//!   reads), which stores the score, its points-form text as the grade,
//!   the grader, `graded_at`, `posted_at` and moves the row to `graded`
//!   (`abstract_assignment.rb#grade_student`);
//! * the student sees the posted grade after reload (`show` — the `self`
//!   spelling of `:user_id` resolves to the caller, `lib/api.rb`), and
//!   does NOT see an unposted grade (`Submission#user_can_read_grade?`,
//!   `app/models/submission.rb:656-663` — the muted/unposted answer the
//!   official submissions_api_spec pins as `score`/`grade` nil for the
//!   student while the teacher still reads the grade);
//! * an outsider — a student enrolled in another course — is denied on
//!   both the read and the grade, and the denial changes nothing.
//!
//! Fleet rule: dedicated users, courses and assignments per test, every
//! seeded or created row is cleaned up. Skipped cleanly when DATABASE_URL
//! is unset, mirroring submissions_api_integration.rs.

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use star_common::AppState;

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "wf-tests-{}-{}",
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

    let server = TestServer::new(submissions_router(state)).expect("build TestServer");
    Some((server, pool, run_prefix()))
}

fn submissions_router(state: AppState) -> axum::Router {
    axum::Router::new()
        .merge(star_assignments::router())
        .with_state(state)
}

async fn seed_user(pool: &PgPool, prefix: &str, name: &str, role: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO users (name, email, password_hash, role)
        VALUES ($1, $2, 'x', $3)
        RETURNING id
        "#,
    )
    .bind(name)
    .bind(format!("{prefix}-{name}@test.local"))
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

async fn seed_enrollment(pool: &PgPool, user_id: i64, course_id: i64, role: &str) {
    sqlx::query(
        "INSERT INTO enrollments (user_id, course_id, role, workflow_state) VALUES ($1, $2, $3, 'active')",
    )
    .bind(user_id)
    .bind(course_id)
    .bind(role)
    .execute(pool)
    .await
    .expect("seed enrollment");
}

fn auth(user_id: i64, role: &str) -> String {
    format!(
        "Bearer {}",
        star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token")
    )
}

/// The persisted grade state of one submission: score, grade, grader,
/// graded_at, posted_at, workflow_state, excused.
///
/// `posted_at` is a `TIMESTAMP WITHOUT TIME ZONE` column
/// (`0231_canvas_authored_column_parity.sql:473`), so it decodes as a
/// `NaiveDateTime`, not a `DateTime<Utc>` — the same TIMESTAMPTZ↔DateTime
/// trap the workflow guards the handlers against.
#[derive(Debug, sqlx::FromRow)]
struct GradeState {
    score: Option<f64>,
    grade: Option<String>,
    grader_id: Option<i64>,
    graded_at: Option<chrono::DateTime<chrono::Utc>>,
    posted_at: Option<chrono::NaiveDateTime>,
    workflow_state: String,
    excused: bool,
}

async fn grade_state(pool: &PgPool, assignment_id: i64, user_id: i64) -> Option<GradeState> {
    sqlx::query_as::<_, GradeState>(
        r#"
        SELECT score::float8, grade, grader_id, graded_at, posted_at,
               workflow_state, excused
        FROM submissions
        WHERE assignment_id = $1 AND user_id = $2
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .expect("load grade state")
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let user_ids = "SELECT id FROM users WHERE email LIKE $1";
    let course_ids = "SELECT id FROM courses WHERE course_code LIKE $1";
    let _ = sqlx::query(&format!(
        "DELETE FROM submissions WHERE user_id IN ({user_ids}) \
         OR assignment_id IN (SELECT id FROM assignments WHERE course_id IN ({course_ids}))",
    ))
    .bind(format!("{prefix}%@test.local"))
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM submission_reads WHERE user_id IN ({user_ids})",
    ))
    .bind(format!("{prefix}%@test.local"))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM assignments WHERE course_id IN ({course_ids})",
    ))
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM enrollments WHERE user_id IN ({user_ids})",
    ))
    .bind(format!("{prefix}%@test.local"))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
}

// ---------------------------------------------------------------------------
// The workflow
// ---------------------------------------------------------------------------

#[tokio::test]
async fn teacher_creates_student_submits_teacher_grades_student_reads() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let outsider = seed_user(&pool, &prefix, "Outsider", "student").await;
    let course = seed_course(&pool, &prefix, "Workflow").await;
    let other_course = seed_course(&pool, &prefix, "Other").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    seed_enrollment(&pool, outsider, other_course, "student").await;

    // -- 1. The teacher creates the assignment -----------------------------

    let created = server
        .post(&format!("/courses/{course}/assignments"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "title": "Essay", "points_possible": 10.0 }))
        .await;
    assert_eq!(created.status_code(), 201, "create: {}", created.text());
    let created: Value = created.json();
    let assignment = created["id"].as_i64().expect("assignment id");
    assert_eq!(created["title"], "Essay");
    assert_eq!(created["points_possible"], 10.0);

    let (title, points): (String, f64) =
        sqlx::query_as("SELECT title, points_possible::float8 FROM assignments WHERE id = $1")
            .bind(assignment)
            .fetch_one(&pool)
            .await
            .expect("assignment persisted");
    assert_eq!(title, "Essay");
    assert_eq!(points, 10.0);

    // -- 2. The enrolled student submits on the Canvas-shaped route --------

    let submitted = server
        .post(&format!(
            "/courses/{course}/assignments/{assignment}/submissions"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "body": "My answer" }))
        .await;
    assert_eq!(submitted.status_code(), 201, "submit: {}", submitted.text());
    let submitted: Value = submitted.json();
    assert_eq!(submitted["assignment_id"], assignment);
    assert_eq!(submitted["user_id"], student);
    assert_eq!(submitted["body"], "My answer");
    assert!(submitted["submitted_at"].is_string(), "{submitted}");
    assert!(submitted.get("score").is_none(), "ungraded: {submitted}");

    let ungraded = grade_state(&pool, assignment, student)
        .await
        .expect("submission row persisted");
    assert!(ungraded.score.is_none());
    assert!(ungraded.grade.is_none());
    assert!(ungraded.graded_at.is_none());
    assert!(ungraded.posted_at.is_none());
    assert!(ungraded.grader_id.is_none());
    assert_eq!(ungraded.workflow_state, "submitted");

    // -- 3. The authorized teacher grades with posted_grade ----------------

    let graded = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "submission": { "posted_grade": 8 } }))
        .await;
    assert_eq!(graded.status_code(), 200, "grade: {}", graded.text());
    let graded: Value = graded.json();
    assert_eq!(graded["score"].as_f64(), Some(8.0), "{graded}");
    // Canvas stores the points-form grade text ("8" for 8.0 —
    // `AbstractAssignment#score_to_grade` drops the whole fraction).
    assert_eq!(graded["grade"], "8");
    assert_eq!(graded["workflow_state"], "graded");
    assert_eq!(graded["grader_id"], teacher);
    assert!(graded["posted_at"].is_string(), "{graded}");

    let persisted = grade_state(&pool, assignment, student)
        .await
        .expect("grade persisted");
    assert_eq!(persisted.score, Some(8.0));
    assert_eq!(persisted.grade.as_deref(), Some("8"));
    assert_eq!(persisted.grader_id, Some(teacher));
    assert!(persisted.graded_at.is_some(), "graded_at: {persisted:?}");
    assert!(persisted.posted_at.is_some(), "posted_at: {persisted:?}");
    assert_eq!(persisted.workflow_state, "graded");
    assert!(!persisted.excused);

    // -- 4. The student sees the posted grade after reload -----------------

    // Canvas' `self` spelling of :user_id resolves to the caller.
    let reloaded = server
        .get(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/self"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(reloaded.status_code(), 200, "reload: {}", reloaded.text());
    let reloaded: Value = reloaded.json();
    assert_eq!(reloaded["score"].as_f64(), Some(8.0), "{reloaded}");
    assert_eq!(reloaded["grade"], "8");
    assert_eq!(reloaded["entered_score"].as_f64(), Some(8.0));
    assert_eq!(reloaded["entered_grade"], "8");
    assert!(reloaded["posted_at"].is_string(), "{reloaded}");
    assert_eq!(reloaded["workflow_state"], "graded");

    // -- 5. An unposted grade is hidden from the student, not the teacher -

    // Canvas' muted-assignment / manual-post-policy state: the grade exists
    // but `posted_at` is null.
    sqlx::query(
        "UPDATE submissions SET posted_at = NULL WHERE assignment_id = $1 AND user_id = $2",
    )
    .bind(assignment)
    .bind(student)
    .execute(&pool)
    .await
    .expect("unpost the grade");

    let hidden = server
        .get(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/self"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(hidden.status_code(), 200, "hidden: {}", hidden.text());
    let hidden: Value = hidden.json();
    assert!(
        hidden["score"].is_null(),
        "student must not read it: {hidden}"
    );
    assert!(hidden["grade"].is_null(), "{hidden}");
    assert!(hidden["entered_score"].is_null(), "{hidden}");
    assert!(hidden["entered_grade"].is_null(), "{hidden}");

    // The teacher still reads the grade (`user_can_read_grade?` answers the
    // grading rights first).
    let teacher_view = server
        .get(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(teacher_view.status_code(), 200, "{}", teacher_view.text());
    let teacher_view: Value = teacher_view.json();
    assert_eq!(teacher_view["score"].as_f64(), Some(8.0), "{teacher_view}");
    assert_eq!(teacher_view["grade"], "8");

    // The student's own for_students listing hides it too.
    let listed = server
        .get(&format!("/courses/{course}/students/submissions"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(listed.status_code(), 200, "list: {}", listed.text());
    let listed: Value = listed.json();
    let listed = listed.as_array().expect("flat list");
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert!(listed[0]["score"].is_null(), "unposted: {listed:?}");
    assert!(listed[0]["grade"].is_null(), "{listed:?}");

    // Posting it back makes the student read it again.
    sqlx::query(
        "UPDATE submissions SET posted_at = now() WHERE assignment_id = $1 AND user_id = $2",
    )
    .bind(assignment)
    .bind(student)
    .execute(&pool)
    .await
    .expect("post the grade");
    let posted = server
        .get(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/self"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    let posted: Value = posted.json();
    assert_eq!(posted["score"].as_f64(), Some(8.0), "{posted}");

    // -- 6. Outsider denial: a student of ANOTHER course -------------------

    let denied_read = server
        .get(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(outsider, "student"))
        .await;
    assert_eq!(denied_read.status_code(), 403, "{}", denied_read.text());

    let denied_grade = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(outsider, "student"))
        .json(&json!({ "submission": { "posted_grade": 1 } }))
        .await;
    assert_eq!(denied_grade.status_code(), 403, "{}", denied_grade.text());

    let denied_submit = server
        .post(&format!(
            "/courses/{course}/assignments/{assignment}/submissions"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(outsider, "student"))
        .json(&json!({ "body": "outsider text" }))
        .await;
    assert_eq!(denied_submit.status_code(), 403, "{}", denied_submit.text());

    // The denial changed nothing: the grade is intact and no outsider
    // submission row appeared.
    let intact = grade_state(&pool, assignment, student)
        .await
        .expect("grade intact");
    assert_eq!(intact.score, Some(8.0));
    assert_eq!(intact.grade.as_deref(), Some("8"));
    let rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM submissions WHERE assignment_id = $1 AND user_id = $2",
    )
    .bind(assignment)
    .bind(outsider)
    .fetch_one(&pool)
    .await
    .expect("count outsider submissions");
    assert_eq!(rows, 0, "the outsider never submitted");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// The update answer must not leak an unposted grade to the student
// ---------------------------------------------------------------------------

#[tokio::test]
async fn student_comment_update_does_not_leak_an_unposted_grade() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Leak").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment: i64 = sqlx::query_scalar(
        "INSERT INTO assignments (course_id, title, points_possible) VALUES ($1, 'Quiz', 10) RETURNING id",
    )
    .bind(course)
    .fetch_one(&pool)
    .await
    .expect("seed assignment");
    let submission: i64 = sqlx::query_scalar(
        "INSERT INTO submissions (assignment_id, user_id, body) VALUES ($1, $2, 'answer') RETURNING id",
    )
    .bind(assignment)
    .bind(student)
    .fetch_one(&pool)
    .await
    .expect("seed submission");

    // The teacher grades but the grade is unposted (manual post policy).
    sqlx::query(
        "UPDATE submissions SET score = 8, grade = '8', grader_id = $2, \
         graded_at = now(), workflow_state = 'graded' WHERE id = $1",
    )
    .bind(submission)
    .bind(teacher)
    .execute(&pool)
    .await
    .expect("seed an unposted grade");

    // The student may reach the update action with a comment-only request
    // (the `:comment` right — the submission's own student,
    // `app/models/submission.rb:599`), and the answer renders through the
    // same serializer, so the unposted grade must stay hidden in it.
    // (The port does not yet persist the comment text itself — Canvas'
    // `process_comments` (`:959`) is the submission-comments slice's gap —
    // but the answer contract is decided by the render either way.)
    let commented = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "comment": { "text_comment": "done" } }))
        .await;
    assert_eq!(
        commented.status_code(),
        200,
        "comment: {}",
        commented.text()
    );
    let commented: Value = commented.json();
    assert!(commented["score"].is_null(), "{commented}");
    assert!(commented["grade"].is_null(), "{commented}");
    if let Some(all) = commented["all_submissions"].as_array() {
        assert!(
            all[0]["score"].is_null(),
            "all_submissions too: {commented}"
        );
        assert!(all[0]["grade"].is_null(), "{commented}");
    }

    // The stored grade was not altered by the comment-only update.
    let score: Option<f64> =
        sqlx::query_scalar("SELECT score::float8 FROM submissions WHERE id = $1")
            .bind(submission)
            .fetch_one(&pool)
            .await
            .expect("load score");
    assert_eq!(score, Some(8.0), "the stored grade is untouched");

    cleanup(&pool, &prefix).await;
}
