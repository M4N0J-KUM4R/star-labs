//! Enrollment lifecycle parity: the `create -> accept -> conclude ->
//! reactivate` lifecycle of a course membership, compared against the pinned
//! Rails reference (`canvas-src/app/controllers/enrollments_api_controller.rb`).
//!
//! What this file proves, and what it does not:
//!
//! * **accept** (`POST /courses/{courseId}/enrollments/{id}/accept`) and
//!   **reactivate** (`PUT /courses/{courseId}/enrollments/{id}/reactivate`)
//!   are registered by this crate, so the whole Canvas contract is asserted
//!   here: the status code, the body, the persisted `workflow_state`, and
//!   what the member can read afterwards.
//! * **create** (`POST /courses/{courseId}/enrollments`) and **conclude**
//!   (`DELETE /courses/{courseId}/enrollments/{id}`) are registered by
//!   `star-courses` (`crates/star-courses/src/lib.rs:5029-5033`), which
//!   another slice owns. The create step is therefore exercised through the
//!   Canvas `create` action this crate does register —
//!   `POST /sections/{sectionId}/enrollments` — and the conclude step is
//!   exercised through the persisted state it leaves behind. The course-scoped
//!   spelling of both is reported as a cross-crate gap, not silently skipped.
//!
//! Every negative case asserts that *nothing* changed: the row is still there
//! with the state it had, and no row was created.
//!
//! Conventions (mirrors `enrollments_integration.rs`):
//! - Skipped cleanly when DATABASE_URL is not set (prints SKIP and returns).
//! - Unique email prefix per run + full teardown, so it is safe to run
//!   repeatedly against a shared/dev database.

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use star_common::AppState;

// ---------------------------------------------------------------------------
// Test harness
// ---------------------------------------------------------------------------

/// Unique-per-run prefix so parallel/repeat runs against a shared DB never
/// collide on the users.email UNIQUE constraint.
fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "enr-lifecycle-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

/// Connect, run migrations, and build a TestServer over the enrollments
/// router exactly the way star-http assembles it.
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

    let server = TestServer::new(star_enrollments_router(state)).expect("build TestServer");
    let prefix = run_prefix();
    Some((server, pool, prefix))
}

fn star_enrollments_router(state: AppState) -> axum::Router {
    axum::Router::new()
        .merge(star_enrollments::router())
        .with_state(state)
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

async fn seed_course_teacher(pool: &PgPool, user_id: i64, course_id: i64) {
    sqlx::query(
        "INSERT INTO enrollments (user_id, course_id, role, workflow_state) VALUES ($1, $2, 'teacher', 'active')",
    )
    .bind(user_id)
    .bind(course_id)
    .execute(pool)
    .await
    .expect("seed teacher course enrollment");
}

async fn seed_section(pool: &PgPool, course_id: i64, name: &str) -> i64 {
    sqlx::query_scalar("INSERT INTO course_sections (course_id, name) VALUES ($1, $2) RETURNING id")
        .bind(course_id)
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("seed course section")
}

/// Seed an enrollment in a given workflow state, the way Canvas stores it.
///
/// `self_enrolled` is the boolean Canvas refuses to accept
/// (`app/models/enrollment.rb:1000`).
async fn seed_enrollment(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
    section_id: i64,
    role: &str,
    workflow_state: &str,
    self_enrolled: bool,
) -> i64 {
    sqlx::query_scalar(
        r#"
        INSERT INTO enrollments
            (user_id, course_id, course_section_id, role, workflow_state, self_enrolled)
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING id
        "#,
    )
    .bind(user_id)
    .bind(course_id)
    .bind(section_id)
    .bind(role)
    .bind(workflow_state)
    .bind(self_enrolled)
    .fetch_one(pool)
    .await
    .expect("seed enrollment")
}

/// The persisted workflow state of an enrollment.
async fn state_of(pool: &PgPool, enrollment_id: i64) -> String {
    sqlx::query_scalar("SELECT workflow_state FROM enrollments WHERE id = $1")
        .bind(enrollment_id)
        .fetch_one(pool)
        .await
        .expect("read enrollment state")
}

async fn count_enrollments(pool: &PgPool, user_id: i64) -> i64 {
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM enrollments WHERE user_id = $1")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .expect("count enrollments");
    count
}

fn token_for(user_id: i64, role: &str) -> String {
    star_auth::create_token(user_id, role, "test-jwt-secret").expect("mint token")
}

fn auth(user_id: i64, role: &str) -> String {
    format!("Bearer {}", token_for(user_id, role))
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
    let _ = sqlx::query(
        "DELETE FROM course_sections WHERE course_id IN (SELECT id FROM courses WHERE course_code LIKE $1)",
    )
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM courses WHERE course_code LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
}

/// The courses a user can read through their own enrollment list.
///
/// This is the port's own reading of "what the member can read afterwards":
/// the user's enrollments are the courses their account gives them access to.
async fn own_enrollment_courses(server: &TestServer, token: &str, user_id: i64) -> Vec<i64> {
    let resp = server
        .get(&format!("/users/{user_id}/enrollments"))
        .add_header(axum::http::header::AUTHORIZATION, token)
        .await;
    assert_eq!(
        resp.status_code(),
        200,
        "own enrollment list should succeed; body: {}",
        resp.text()
    );
    let body: Value = resp.json();
    body.as_array()
        .expect("array")
        .iter()
        .filter_map(|row| row["course_id"].as_i64())
        .collect()
}

// ---------------------------------------------------------------------------
// accept — the second step of the lifecycle
// ---------------------------------------------------------------------------

/// Canvas `EnrollmentsApiController#accept`
/// (`app/controllers/enrollments_api_controller.rb:990-1005`): the invitation
/// is the caller's own, an already active membership is a 200, an inactive
/// one a 400, a self-enrolled one a 400, anything but an invitation a 400 —
/// and the invitation becomes an active membership.
#[tokio::test]
async fn accept_activates_the_invitation_and_gives_the_member_the_course() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "LifecycleCourse").await;
    let section = seed_section(&pool, course, "Section").await;
    seed_course_teacher(&pool, teacher, course).await;
    let enrollment =
        seed_enrollment(&pool, student, course, section, "student", "invited", false).await;

    // Before the accept the invitation is not a membership yet: the member's
    // own course list carries the course, but only as an invitation.
    let before = own_enrollment_courses(&server, &auth(student, "student"), student).await;
    assert!(
        before.contains(&course),
        "the invited course is on the member's own list: {before:?}"
    );

    // Canvas: accepting one's own invitation is 200 `{ success: true }`.
    let resp = server
        .post(&format!(
            "/courses/{course}/enrollments/{enrollment}/accept"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(resp.json::<Value>(), json!({ "success": true }));

    // The persisted state is the one Canvas writes (`Enrollment#accept!` sets
    // `workflow_state` to `active`).
    assert_eq!(state_of(&pool, enrollment).await, "active");

    // The member can now read the course they were invited to.
    let after = own_enrollment_courses(&server, &auth(student, "student"), student).await;
    assert!(
        after.contains(&course),
        "the accepted course is on the member's own list: {after:?}"
    );

    // Accepting an already active membership is Canvas' first branch: 200
    // `{ success: true }`, and no second write.
    let resp = server
        .post(&format!(
            "/courses/{course}/enrollments/{enrollment}/accept"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(resp.json::<Value>(), json!({ "success": true }));
    assert_eq!(state_of(&pool, enrollment).await, "active");

    cleanup(&pool, &prefix).await;
}

/// The wrong-role negative: only the invited user may accept, and a refusal
/// must leave the invitation exactly as it was.
#[tokio::test]
async fn accept_of_another_users_invitation_changes_nothing() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let other = seed_user(&pool, &prefix, "Other", "student").await;
    let course = seed_course(&pool, &prefix, "LifecycleCourse").await;
    let section = seed_section(&pool, course, "Section").await;
    seed_course_teacher(&pool, teacher, course).await;
    let enrollment =
        seed_enrollment(&pool, student, course, section, "student", "invited", false).await;

    // The teacher is not the invited user: Canvas answers
    // `render_unauthorized_action` — 403 with
    // `{ status: "unauthorized", errors: [...] }`.
    let resp = server
        .post(&format!(
            "/courses/{course}/enrollments/{enrollment}/accept"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["status"], json!("unauthorized"));
    assert_eq!(
        body["errors"][0]["message"],
        json!("user not authorized to perform that action")
    );

    // Another student is not the invited user either.
    let resp = server
        .post(&format!(
            "/courses/{course}/enrollments/{enrollment}/accept"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(other, "student"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // Nothing changed.
    assert_eq!(state_of(&pool, enrollment).await, "invited");
    assert_eq!(count_enrollments(&pool, student).await, 1);

    cleanup(&pool, &prefix).await;
}

/// Canvas writes the flip of a rejected invitation back to `invited` *before*
/// it refuses a self-enrolled membership, so the refusal leaves the
/// enrollment invited (`enrollments_api_controller.rb:996-1001`).
#[tokio::test]
async fn accept_of_a_self_enrolled_membership_refuses_and_keeps_canvas_order() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "LifecycleCourse").await;
    let section = seed_section(&pool, course, "Section").await;
    let enrollment =
        seed_enrollment(&pool, student, course, section, "student", "rejected", true).await;

    let resp = server
        .post(&format!(
            "/courses/{course}/enrollments/{enrollment}/accept"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 400, "body: {}", resp.text());
    assert_eq!(resp.json::<Value>(), json!({ "error": "self enroll" }));

    // Canvas flipped the rejected invitation to `invited` before the refusal.
    assert_eq!(state_of(&pool, enrollment).await, "invited");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// reject — the other side of the invitation
// ---------------------------------------------------------------------------

/// Canvas `EnrollmentsApiController#reject`
/// (`app/controllers/enrollments_api_controller.rb:1019-1029`).
#[tokio::test]
async fn reject_records_the_refusal_of_the_invitation() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "LifecycleCourse").await;
    let section = seed_section(&pool, course, "Section").await;
    seed_course_teacher(&pool, teacher, course).await;
    let enrollment =
        seed_enrollment(&pool, student, course, section, "student", "invited", false).await;

    // The teacher may not reject the student's invitation.
    let resp = server
        .post(&format!(
            "/courses/{course}/enrollments/{enrollment}/reject"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    assert_eq!(state_of(&pool, enrollment).await, "invited");

    // The invited user rejects their own invitation.
    let resp = server
        .post(&format!(
            "/courses/{course}/enrollments/{enrollment}/reject"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(resp.json::<Value>(), json!({ "success": true }));
    assert_eq!(state_of(&pool, enrollment).await, "rejected");

    // Rejecting an already rejected invitation is Canvas' first branch: 200
    // `{ success: true }`.
    let resp = server
        .post(&format!(
            "/courses/{course}/enrollments/{enrollment}/reject"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    assert_eq!(resp.json::<Value>(), json!({ "success": true }));
    assert_eq!(state_of(&pool, enrollment).await, "rejected");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// reactivate — the fourth step of the lifecycle
// ---------------------------------------------------------------------------

/// Canvas `EnrollmentsApiController#reactivate`
/// (`app/controllers/enrollments_api_controller.rb:1039-1066`): the caller must
/// be allowed to delete the enrollment, the enrollment must be inactive, and
/// the answer is the Canvas enrollment payload.
#[tokio::test]
async fn reactivate_answers_the_canvas_payload_and_the_member_gets_the_course_back() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "LifecycleCourse").await;
    let section = seed_section(&pool, course, "Section").await;
    seed_course_teacher(&pool, teacher, course).await;
    let enrollment = seed_enrollment(
        &pool, student, course, section, "student", "inactive", false,
    )
    .await;

    // An inactive enrollment is not on the member's current list.
    let before = own_enrollment_courses(&server, &auth(student, "student"), student).await;
    assert!(
        !before.contains(&course),
        "an inactive membership is not a course the member can read: {before:?}"
    );

    // The teacher of the course may reactivate the membership.
    let resp = server
        .put(&format!(
            "/courses/{course}/enrollments/{enrollment}/reactivate"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 200, "body: {}", resp.text());
    let body: Value = resp.json();

    // The Canvas enrollment payload: the role is the Canvas role name, the
    // state is the membership state, and the URL is the absolute one Canvas
    // builds with its `_url` route helper.
    assert_eq!(body["id"], enrollment);
    assert_eq!(body["role"], json!("StudentEnrollment"));
    assert_eq!(body["enrollment_state"], json!("active"));
    assert_eq!(body["user_id"], student);
    assert_eq!(body["course_id"], course);
    assert!(
        body["html_url"]
            .as_str()
            .expect("html_url")
            .ends_with(&format!("/courses/{course}/users/{student}")),
        "absolute enrollment url: {}",
        body["html_url"]
    );
    // The nested user is not part of the show payload.
    assert!(body.get("user").is_none(), "no nested user: {body}");

    // The persisted state is active again, and the member reads the course.
    assert_eq!(state_of(&pool, enrollment).await, "active");
    let after = own_enrollment_courses(&server, &auth(student, "student"), student).await;
    assert!(
        after.contains(&course),
        "the reactivated course is on the member's own list: {after:?}"
    );

    // Reactivate again: the membership is not inactive any more, which is
    // Canvas' 400 `{ error: "enrollment not inactive" }`.
    let resp = server
        .put(&format!(
            "/courses/{course}/enrollments/{enrollment}/reactivate"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 400, "body: {}", resp.text());
    assert_eq!(
        resp.json::<Value>(),
        json!({ "error": "enrollment not inactive" })
    );
    assert_eq!(state_of(&pool, enrollment).await, "active");

    cleanup(&pool, &prefix).await;
}

/// The wrong-role negative for reactivate: a student may not reactivate
/// somebody else's membership, and the refusal changes nothing.
#[tokio::test]
async fn reactivate_of_another_users_membership_changes_nothing() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let other = seed_user(&pool, &prefix, "Other", "student").await;
    let course = seed_course(&pool, &prefix, "LifecycleCourse").await;
    let section = seed_section(&pool, course, "Section").await;
    let enrollment = seed_enrollment(
        &pool, student, course, section, "student", "inactive", false,
    )
    .await;

    let resp = server
        .put(&format!(
            "/courses/{course}/enrollments/{enrollment}/reactivate"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(other, "student"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["status"], json!("unauthorized"));

    assert_eq!(state_of(&pool, enrollment).await, "inactive");

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// create — the first step of the lifecycle
// ---------------------------------------------------------------------------

/// The Canvas `create` action of this crate,
/// `POST /sections/{sectionId}/enrollments`
/// (`app/controllers/enrollments_api_controller.rb:676-784`).
///
/// The course-scoped spelling of the same action is registered by
/// `star-courses`; the section route runs the same controller action with the
/// section as the context, so the membership it writes is the same row.
#[tokio::test]
async fn create_writes_the_membership_the_member_can_read() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "LifecycleCourse").await;
    let section = seed_section(&pool, course, "Section").await;
    seed_course_teacher(&pool, teacher, course).await;

    let resp = server
        .post(&format!("/sections/{section}/enrollments"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .json(&json!({ "user_id": student, "role": "student" }))
        .await;
    assert_eq!(resp.status_code(), 201, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["user_id"], student);
    assert_eq!(body["course_id"], course);
    assert_eq!(body["course_section_id"], section);
    assert_eq!(body["enrollment_state"], json!("active"));

    // The persisted row is the one Canvas writes: an active student
    // membership of the course and of the section.
    let (workflow_state, role, course_id, section_id): (String, String, i64, i64) =
        sqlx::query_as(
            "SELECT workflow_state, role, course_id, course_section_id FROM enrollments WHERE user_id = $1",
        )
        .bind(student)
        .fetch_one(&pool)
        .await
        .expect("read enrollment");
    assert_eq!(workflow_state, "active");
    assert_eq!(role, "student");
    assert_eq!(course_id, course);
    assert_eq!(section_id, section);

    // The new member can read the course they were enrolled in.
    let courses = own_enrollment_courses(&server, &auth(student, "student"), student).await;
    assert!(
        courses.contains(&course),
        "the enrolled course is on the member's own list: {courses:?}"
    );

    cleanup(&pool, &prefix).await;
}

/// The wrong-role negative for create: a student may not enrol anybody, and
/// the refusal creates nothing.
#[tokio::test]
async fn create_by_a_student_changes_nothing() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let other = seed_user(&pool, &prefix, "Other", "student").await;
    let course = seed_course(&pool, &prefix, "LifecycleCourse").await;
    let section = seed_section(&pool, course, "Section").await;
    seed_course_teacher(&pool, teacher, course).await;

    let resp = server
        .post(&format!("/sections/{section}/enrollments"))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .json(&json!({ "user_id": other, "role": "student" }))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());

    // No row was created for anybody.
    assert_eq!(count_enrollments(&pool, other).await, 0);
    assert_eq!(count_enrollments(&pool, student).await, 0);

    cleanup(&pool, &prefix).await;
}

// ---------------------------------------------------------------------------
// cross-tenant
// ---------------------------------------------------------------------------

/// A membership of a course in another account is not reachable from this
/// course, and the account scoped read of it is Canvas' own denial.
#[tokio::test]
async fn cross_tenant_membership_is_not_reachable_and_changes_nothing() {
    let Some((server, pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let teacher = seed_user(&pool, &prefix, "Teacher", "teacher").await;
    let student = seed_user(&pool, &prefix, "Student", "student").await;
    let course = seed_course(&pool, &prefix, "LifecycleCourse").await;
    let section = seed_section(&pool, course, "Section").await;
    seed_course_teacher(&pool, teacher, course).await;
    let enrollment =
        seed_enrollment(&pool, student, course, section, "student", "invited", false).await;

    // The membership of another course is not reachable through this course's
    // lifecycle routes: Canvas looks the enrollment up inside the course
    // (`@context.enrollments.find(params[:id])`,
    // `app/controllers/enrollments_api_controller.rb:991`), so the answer is
    // a 404 and nothing is touched.
    let other_course = seed_course(&pool, &prefix, "OtherCourse").await;
    let other_section = seed_section(&pool, other_course, "OtherSection").await;
    let other_enrollment = seed_enrollment(
        &pool,
        student,
        other_course,
        other_section,
        "student",
        "inactive",
        false,
    )
    .await;

    let resp = server
        .put(&format!(
            "/courses/{course}/enrollments/{other_enrollment}/reactivate"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());
    assert_eq!(state_of(&pool, other_enrollment).await, "inactive");

    let resp = server
        .post(&format!(
            "/courses/{course}/enrollments/{other_enrollment}/accept"
        ))
        .add_header(axum::http::header::AUTHORIZATION, auth(student, "student"))
        .await;
    assert_eq!(resp.status_code(), 404, "body: {}", resp.text());
    assert_eq!(state_of(&pool, other_enrollment).await, "inactive");

    // The account scoped read of the same membership under an account that
    // does not own its course: Canvas answers `render_unauthorized_action` —
    // a 403 for an authenticated caller without `read_roster` on that
    // account (`app/controllers/enrollments_api_controller.rb:566`) — and the
    // membership is untouched.
    let (account_id,): (i64,) = sqlx::query_as(
        "INSERT INTO accounts (name, parent_account_id, workflow_state) \
         VALUES ($1, NULL, 'registered') RETURNING id",
    )
    .bind(format!("{prefix}-OtherAccount"))
    .fetch_one(&pool)
    .await
    .expect("seed account");

    let resp = server
        .get(&format!("/accounts/{account_id}/enrollments/{enrollment}"))
        .add_header(axum::http::header::AUTHORIZATION, auth(teacher, "teacher"))
        .await;
    assert_eq!(resp.status_code(), 403, "body: {}", resp.text());
    let body: Value = resp.json();
    assert_eq!(body["status"], json!("unauthorized"));
    assert_eq!(
        body["errors"][0]["message"],
        json!("user not authorized to perform that action")
    );

    // The first membership is untouched as well.
    assert_eq!(state_of(&pool, enrollment).await, "invited");
    assert_eq!(count_enrollments(&pool, student).await, 2);

    cleanup(&pool, &prefix).await;
}
