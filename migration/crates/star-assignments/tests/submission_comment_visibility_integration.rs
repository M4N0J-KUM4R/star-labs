//! Who may read a submission's comments.
//!
//! Canvas decides that with ONE rule and TWO facts about the caller:
//! `Submission#comments_excluding_drafts_for`
//! (`canvas-src/app/models/submission.rb:3007-3014`).
//!
//! ```text
//! comments = if user_can_read_grade?(user) && course.present? && !course.user_is_student?(user)
//!              submission_comments          # every comment of the submission
//!            else
//!              visible_submission_comments  # published AND visible AND for the final grade
//!            end
//! comments.published                        # a draft is never one of them
//! ```
//!
//! * `submission_comments` is the association
//!   (`canvas-src/app/models/submission.rb:161`): `where(provisional_grade_id: nil)`;
//! * `visible_submission_comments` (`canvas-src/app/models/submission.rb:150-152`)
//!   is `published.visible.for_final_grade`, and `published` is `draft: false`
//!   (`canvas-src/app/models/submission_comment.rb:87-91`).
//!
//! So a GRADER who is not a student of the course reads the HIDDEN comments —
//! the ones a bulk grade update writes while the assignment posts by hand
//! (`canvas-src/app/models/submission.rb:3465-3469`) — and everybody else,
//! the student included, reads the visible ones only. A DRAFT is nobody's.
//!
//! Skipped cleanly when DATABASE_URL is not set, like the other integration
//! tests in this crate.

use axum_test::TestServer;
use serde_json::Value;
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
        "comment-visibility-{}-{}",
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

async fn seed_assignment(pool: &PgPool, course_id: i64, title: &str, points: f64) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO assignments (course_id, title, points_possible)
        VALUES ($1, $2, $3)
        RETURNING id
        "#,
    )
    .bind(course_id)
    .bind(title)
    .bind(points)
    .fetch_one(pool)
    .await
    .expect("seed assignment")
}

async fn seed_submission(pool: &PgPool, assignment_id: i64, user_id: i64) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO submissions (assignment_id, user_id, body, submission_type, workflow_state)
        VALUES ($1, $2, 'Parity submission body.', 'online_text_entry', 'submitted')
        RETURNING id
        "#,
    )
    .bind(assignment_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .expect("seed submission")
}

/// A comment with the two flags Canvas' `SubmissionComment` carries
/// (`canvas-src/db/migrate/20101210192618_init_canvas_db.rb:4958-4959`):
/// `hidden` (default false) and `draft` (default false, NOT NULL).
async fn seed_comment(
    pool: &PgPool,
    submission_id: i64,
    author_id: i64,
    text: &str,
    hidden: bool,
    draft: bool,
) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO submission_comments
            (submission_id, author_id, comment, workflow_state, hidden, draft)
        VALUES ($1, $2, $3, 'active', $4, $5)
        RETURNING id
        "#,
    )
    .bind(submission_id)
    .bind(author_id)
    .bind(text)
    .bind(hidden)
    .bind(draft)
    .fetch_one(pool)
    .await
    .expect("seed comment")
}

fn auth(user_id: i64, role: &str) -> String {
    format!(
        "Bearer {}",
        star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token")
    )
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let user_ids = "SELECT id FROM users WHERE email LIKE $1";
    let course_ids = "SELECT id FROM courses WHERE course_code LIKE $1";
    let _ = sqlx::query(&format!(
        "DELETE FROM submission_comments WHERE submission_id IN (\
           SELECT id FROM submissions WHERE user_id IN ({user_ids}) \
              OR assignment_id IN (SELECT id FROM assignments WHERE course_id IN ({course_ids})))",
    ))
    .bind(format!("{prefix}%@test.local"))
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM submissions WHERE user_id IN ({user_ids}) \
         OR assignment_id IN (SELECT id FROM assignments WHERE course_id IN ({course_ids}))",
    ))
    .bind(format!("{prefix}%@test.local"))
    .bind(format!("{prefix}%"))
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
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
}

/// The comment texts of a `submission_comments` include.
fn comment_texts(body: &Value) -> Vec<String> {
    body.get("submission_comments")
        .and_then(|c| c.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|c| c.get("comment").and_then(|t| t.as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// How many comment rows the submission carries, straight from the table.
async fn stored_comment_count(pool: &PgPool, submission_id: i64) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM submission_comments WHERE submission_id = $1")
        .bind(submission_id)
        .fetch_one(pool)
        .await
        .expect("count comments")
}

// ---------------------------------------------------------------------------
// The rule
// ---------------------------------------------------------------------------

/// The grader branch reads the hidden comments; the student branch does not.
///
/// Canvas: `comments_excluding_drafts_for` takes the grader branch only when
/// the caller may read the grade AND is not a student of the course.
#[tokio::test]
async fn a_grader_reads_the_hidden_comments_and_a_student_reads_the_visible_ones() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    let submission = seed_submission(&pool, assignment, student).await;

    seed_comment(&pool, submission, teacher, "visible feedback", false, false).await;
    seed_comment(&pool, submission, teacher, "hidden feedback", true, false).await;
    seed_comment(&pool, submission, teacher, "a draft", false, true).await;

    let url = format!(
        "/courses/{course}/assignments/{assignment}/submissions/{student}?include[]=submission_comments"
    );

    // The grader is not a student of the course and may read the grade, so
    // it reads the submission's comments — the hidden one included — and
    // never the draft.
    let resp = server
        .get(&url)
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let teacher_texts = comment_texts(&resp.json::<Value>());
    assert!(
        teacher_texts.contains(&"visible feedback".to_string()),
        "the grader must read the visible comment: {teacher_texts:?}"
    );
    assert!(
        teacher_texts.contains(&"hidden feedback".to_string()),
        "the grader must read the hidden comment: {teacher_texts:?}"
    );
    assert!(
        !teacher_texts.contains(&"a draft".to_string()),
        "a draft is never one of the comments: {teacher_texts:?}"
    );

    // The student is a student of the course, so the student reads the
    // visible comments only: the hidden one stays unseen.
    let resp = server
        .get(&url)
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let student_texts = comment_texts(&resp.json::<Value>());
    assert_eq!(
        student_texts,
        vec!["visible feedback".to_string()],
        "the student must read the visible comments only"
    );

    cleanup(&pool, &prefix).await;
}

/// The update answer carries the same comment set, and the denied path
/// leaves every row alone.
#[tokio::test]
async fn the_update_answer_follows_the_same_rule_and_the_denied_path_writes_nothing() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };
    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let outsider = seed_user(&pool, &prefix, "Outsider", "user").await;
    let course = seed_course(&pool, &prefix, "Course").await;
    seed_enrollment(&pool, teacher, course, "teacher").await;
    seed_enrollment(&pool, student, course, "student").await;
    let assignment = seed_assignment(&pool, course, "Homework", 100.0).await;
    let submission = seed_submission(&pool, assignment, student).await;

    seed_comment(&pool, submission, teacher, "visible feedback", false, false).await;
    seed_comment(&pool, submission, teacher, "hidden feedback", true, false).await;

    let before = stored_comment_count(&pool, submission).await;

    // The grader's update answer carries the hidden comment.
    let resp = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let teacher_texts = comment_texts(&resp.json::<Value>());
    assert!(
        teacher_texts.contains(&"hidden feedback".to_string()),
        "the grader must read the hidden comment: {teacher_texts:?}"
    );

    // The student's update answer does not.
    let resp = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let student_texts = comment_texts(&resp.json::<Value>());
    assert_eq!(
        student_texts,
        vec!["visible feedback".to_string()],
        "the student must read the visible comments only"
    );

    // The outsider is refused, and the refusal changes nothing.
    let resp = server
        .put(&format!(
            "/courses/{course}/assignments/{assignment}/submissions/{student}"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(outsider, "user"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert_eq!(
        stored_comment_count(&pool, submission).await,
        before,
        "the refused request must not change a row"
    );

    cleanup(&pool, &prefix).await;
}
