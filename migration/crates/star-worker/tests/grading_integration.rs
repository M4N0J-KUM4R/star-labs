//! Integration tests for the grading jobs — the job-backed workflows.
//!
//! The slice this file proves: a queued grading job runs, and the run
//! produces the **externally visible effect** — the `posted_at` of a grade, the
//! score of a submission, and the audit row that says the grade changed —
//! and it produces it **once**, however many times the work is delivered.
//!
//! Pinned behavior (each test names the property it proves):
//! - `the_posting_job_writes_the_posted_at_and_the_audit_row` — the posting
//!   stamps the assignment's submissions and writes one audit row per newly
//!   posted submission (Canvas' `previously_unposted_submissions`).
//! - `the_posting_job_posts_only_the_submissions_the_job_names` — the job
//!   decides which students are affected, the way the request's visibility
//!   rules do in Canvas.
//! - `the_hiding_job_clears_the_posted_at` — the hiding takes the grade back.
//! - `the_bulk_update_job_writes_the_score` — the bulk update writes the
//!   score and the audit row.
//! - `two_competing_workers_post_once` — the second worker does not get the
//!   row, and a duplicate delivery leaves one effect.
//! - `a_job_claimed_by_a_killed_worker_is_recovered_after_the_lease` — a live
//!   claim is not taken over, a stale one is, and the recovered job does the
//!   work.
//! - `a_failing_job_stops_at_its_limit_and_is_kept_for_inspection` — the job
//!   used up its one attempt and the row is kept with the reason.
//! - `a_repeated_posting_job_writes_no_second_audit_row` — the repeated
//!   request changes nothing.
//!
//! Skipped cleanly when DATABASE_URL is not set. Run with:
//! DATABASE_URL=postgres://... cargo test -p star-worker

use std::time::Duration;

use sqlx::PgPool;

/// The worker tests share one queue: they are serialized, so a claim in one
/// test cannot take the job of another.
static WORKER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "grdw-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

struct Harness {
    pool: PgPool,
    prefix: String,
}

async fn setup() -> Option<Harness> {
    let db_url = std::env::var("DATABASE_URL").ok()?;

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(10))
        .connect(&db_url)
        .await
        .expect("connect to Postgres");

    star_db::run_migrations(&pool)
        .await
        .expect("run migrations");

    Some(Harness {
        pool,
        prefix: run_prefix(),
    })
}

/// A course with an assignment and two graded students.
struct GradingFixture {
    course_id: i64,
    assignment_id: i64,
    teacher_id: i64,
    student_a: i64,
    student_b: i64,
    submission_a: i64,
    submission_b: i64,
}

async fn seed_grading_fixture(pool: &PgPool, prefix: &str) -> GradingFixture {
    let account_id: i64 = sqlx::query_scalar(
        "INSERT INTO accounts (name, workflow_state, default_time_zone)
         VALUES ($1, 'active', 'UTC') RETURNING id",
    )
    .bind(format!("{prefix}-root"))
    .fetch_one(pool)
    .await
    .expect("seed account");

    let course_id: i64 = sqlx::query_scalar(
        "INSERT INTO courses (name, course_code, account_id, root_account_id, workflow_state)
         VALUES ($1, $2, $3, $3, 'available') RETURNING id",
    )
    .bind("Grading Course")
    .bind(format!("{prefix}-grading"))
    .bind(account_id)
    .fetch_one(pool)
    .await
    .expect("seed course");

    let teacher_id = seed_user(pool, prefix, "teacher", "teacher").await;
    let student_a = seed_user(pool, prefix, "student-a", "student").await;
    let student_b = seed_user(pool, prefix, "student-b", "student").await;

    for user_id in [teacher_id, student_a, student_b] {
        sqlx::query("INSERT INTO enrollments (course_id, user_id, role) VALUES ($1, $2, $3)")
            .bind(course_id)
            .bind(user_id)
            .bind(if user_id == teacher_id {
                "teacher"
            } else {
                "student"
            })
            .execute(pool)
            .await
            .expect("seed enrollment");
    }

    let assignment_id: i64 = sqlx::query_scalar(
        "INSERT INTO assignments (course_id, title, points_possible) VALUES ($1, $2, 10) \
         RETURNING id",
    )
    .bind(course_id)
    .bind("Graded Assignment")
    .fetch_one(pool)
    .await
    .expect("seed assignment");

    let submission_a = seed_submission(pool, assignment_id, student_a, Some(8.0)).await;
    let submission_b = seed_submission(pool, assignment_id, student_b, Some(6.0)).await;

    GradingFixture {
        course_id,
        assignment_id,
        teacher_id,
        student_a,
        student_b,
        submission_a,
        submission_b,
    }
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

/// A graded submission. The port never writes `deleted`, so it stays NULL —
/// the handler reads "not deleted" as `deleted IS NOT TRUE`.
async fn seed_submission(
    pool: &PgPool,
    assignment_id: i64,
    user_id: i64,
    score: Option<f64>,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO submissions (assignment_id, user_id, score, workflow_state)
         VALUES ($1, $2, $3, 'graded') RETURNING id",
    )
    .bind(assignment_id)
    .bind(user_id)
    .bind(score)
    .fetch_one(pool)
    .await
    .expect("seed submission")
}

/// A worker configuration with a short lease, so the recovery test does not
/// have to wait minutes.
fn worker_config(name: &str) -> star_worker::WorkerConfig {
    star_worker::WorkerConfig {
        worker_name: name.to_string(),
        lease: Duration::from_secs(1),
        ..star_worker::WorkerConfig::default()
    }
}

/// Give a claimed row back: this test does not run another suite's work.
async fn release(pool: &PgPool, job: &star_worker::ClaimedJob) {
    let _ = sqlx::query(
        "UPDATE jobs
            SET locked_at = NULL, locked_by = NULL, workflow_state = 'queued', updated_at = now()
          WHERE id = $1",
    )
    .bind(job.id)
    .execute(pool)
    .await;
}

/// The `posted_at` of a submission, if it carries one.
async fn posted_at(pool: &PgPool, submission_id: i64) -> Option<chrono::NaiveDateTime> {
    sqlx::query_scalar("SELECT posted_at FROM submissions WHERE id = $1")
        .bind(submission_id)
        .fetch_one(pool)
        .await
        .expect("read the submission")
}

/// The score of a submission.
async fn score(pool: &PgPool, submission_id: i64) -> Option<f64> {
    sqlx::query_scalar("SELECT score::float8 FROM submissions WHERE id = $1")
        .bind(submission_id)
        .fetch_one(pool)
        .await
        .expect("read the submission")
}

/// The audit rows of one assignment — the port's own trail of the change.
async fn audit_rows(pool: &PgPool, assignment_id: i64) -> Vec<(String, i64)> {
    sqlx::query_as(
        "SELECT event_type, student_id FROM grade_change_events
          WHERE assignment_id = $1 ORDER BY id",
    )
    .bind(assignment_id)
    .fetch_all(pool)
    .await
    .expect("read the audit trail")
}

/// Claim the queue once and keep every row the claim took.
async fn claim_all(
    pool: &PgPool,
    config: &star_worker::WorkerConfig,
) -> Vec<star_worker::ClaimedJob> {
    star_worker::claim(pool, star_worker::Queue::Jobs, config)
        .await
        .expect("claim")
}

/// The assignment a claimed job works on, read from its handler payload.
///
/// The bulk update's context is the **course** and the assignment is in the
/// payload (`canvas-src/app/models/submission.rb:3387`), so the handler is
/// what says which assignment a row is about. The bulk update carries no
/// single assignment — its grades each name one — so the first grade names
/// the row.
fn job_assignment_id(job: &star_worker::ClaimedJob) -> Option<i64> {
    let handler = job.handler.as_deref()?;
    let (_tag, payload) = star_worker::parse_handler(handler).ok()?;
    if let Some(id) = payload
        .get("assignment_id")
        .and_then(serde_json::Value::as_i64)
    {
        return Some(id);
    }
    payload
        .get("grades")?
        .as_array()?
        .first()?
        .get("assignment_id")?
        .as_i64()
}

/// Claim the job of one assignment, and only that one.
async fn claim_grading_job(
    pool: &PgPool,
    config: &star_worker::WorkerConfig,
    assignment_id: i64,
) -> Option<star_worker::ClaimedJob> {
    let claimed = claim_all(pool, config).await;
    let mine = claimed
        .iter()
        .find(|claimed| job_assignment_id(claimed) == Some(assignment_id))
        .cloned();
    for other in claimed.iter().filter(|claimed| {
        mine.as_ref()
            .map(|mine| mine.id != claimed.id)
            .unwrap_or(true)
    }) {
        release(pool, other).await;
    }
    mine
}

/// Run the job of one assignment once.
async fn run_grading_job(pool: &PgPool, assignment_id: i64) {
    let config = worker_config("grading-test");
    for _ in 0..40 {
        if let Some(job) = claim_grading_job(pool, &config, assignment_id).await {
            let outcome = star_worker::run_job(pool, &job).await;
            star_worker::finish(pool, &job, outcome, &config)
                .await
                .expect("finish job");
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("the grading job of assignment {assignment_id} was not queued");
}

#[tokio::test]
async fn the_posting_job_writes_the_posted_at_and_the_audit_row() {
    let Some(harness) = setup().await else {
        return;
    };
    let _guard = WORKER.lock().await;
    let pool = &harness.pool;
    let prefix = harness.prefix.clone();

    let fixture = seed_grading_fixture(pool, &prefix).await;

    // The grade is not visible to the student before the job runs.
    assert_eq!(posted_at(pool, fixture.submission_a).await, None);
    assert_eq!(posted_at(pool, fixture.submission_b).await, None);

    star_jobs::enqueue_post_submissions(
        pool,
        Some(fixture.teacher_id),
        fixture.assignment_id,
        None,
    )
    .await
    .expect("enqueue the posting");

    run_grading_job(pool, fixture.assignment_id).await;

    // The effect: the grades are posted.
    assert!(
        posted_at(pool, fixture.submission_a).await.is_some(),
        "the first submission is posted"
    );
    assert!(
        posted_at(pool, fixture.submission_b).await.is_some(),
        "the second submission is posted"
    );

    // The audit trail names both submissions, once each.
    let rows = audit_rows(pool, fixture.assignment_id).await;
    assert_eq!(
        rows.len(),
        2,
        "one audit row per posted submission: {rows:?}"
    );
    assert!(rows.iter().all(|(event, _)| event == "grades_posted"));
    let students: Vec<i64> = rows.iter().map(|(_, student)| *student).collect();
    assert!(students.contains(&fixture.student_a));
    assert!(students.contains(&fixture.student_b));
}

#[tokio::test]
async fn the_posting_job_posts_only_the_submissions_the_job_names() {
    let Some(harness) = setup().await else {
        return;
    };
    let _guard = WORKER.lock().await;
    let pool = &harness.pool;
    let prefix = harness.prefix.clone();

    let fixture = seed_grading_fixture(pool, &prefix).await;

    // The request picked one student (Canvas applies the enrolment
    // visibility rules before it queues the job,
    // `canvas-src/app/graphql/mutations/post_assignment_grades.rb:60-64`).
    star_jobs::enqueue_post_submissions(
        pool,
        Some(fixture.teacher_id),
        fixture.assignment_id,
        Some(&[fixture.submission_a]),
    )
    .await
    .expect("enqueue the posting");

    run_grading_job(pool, fixture.assignment_id).await;

    assert!(
        posted_at(pool, fixture.submission_a).await.is_some(),
        "the named submission is posted"
    );
    assert_eq!(
        posted_at(pool, fixture.submission_b).await,
        None,
        "the submission the job did not name is not posted"
    );

    let rows = audit_rows(pool, fixture.assignment_id).await;
    assert_eq!(
        rows.len(),
        1,
        "only the named submission is audited: {rows:?}"
    );
    assert_eq!(rows[0].1, fixture.student_a);
}

#[tokio::test]
async fn the_hiding_job_clears_the_posted_at() {
    let Some(harness) = setup().await else {
        return;
    };
    let _guard = WORKER.lock().await;
    let pool = &harness.pool;
    let prefix = harness.prefix.clone();

    let fixture = seed_grading_fixture(pool, &prefix).await;

    // Post first, so there is something to take back.
    star_jobs::enqueue_post_submissions(
        pool,
        Some(fixture.teacher_id),
        fixture.assignment_id,
        None,
    )
    .await
    .expect("enqueue the posting");
    run_grading_job(pool, fixture.assignment_id).await;
    assert!(posted_at(pool, fixture.submission_a).await.is_some());

    star_jobs::enqueue_hide_submissions(
        pool,
        Some(fixture.teacher_id),
        fixture.assignment_id,
        None,
    )
    .await
    .expect("enqueue the hiding");
    run_grading_job(pool, fixture.assignment_id).await;

    // The effect: the grades are hidden again.
    assert_eq!(posted_at(pool, fixture.submission_a).await, None);
    assert_eq!(posted_at(pool, fixture.submission_b).await, None);

    let rows = audit_rows(pool, fixture.assignment_id).await;
    assert_eq!(rows.len(), 4, "two postings and two hidings: {rows:?}");
    let hidden: Vec<&(String, i64)> = rows
        .iter()
        .filter(|(event, _)| event == "grades_hidden")
        .collect();
    assert_eq!(hidden.len(), 2, "one audit row per hidden submission");
}

#[tokio::test]
async fn the_bulk_update_job_writes_the_score() {
    let Some(harness) = setup().await else {
        return;
    };
    let _guard = WORKER.lock().await;
    let pool = &harness.pool;
    let prefix = harness.prefix.clone();

    let fixture = seed_grading_fixture(pool, &prefix).await;

    star_jobs::enqueue_process_bulk_update(
        pool,
        Some(fixture.teacher_id),
        fixture.course_id,
        &[star_jobs::BulkGrade {
            assignment_id: fixture.assignment_id,
            user_id: fixture.student_a,
            score: Some(9.5),
            excuse: None,
        }],
    )
    .await
    .expect("enqueue the bulk update");

    run_grading_job(pool, fixture.assignment_id).await;

    // The effect: the score is written.
    assert_eq!(score(pool, fixture.submission_a).await, Some(9.5));
    assert_eq!(
        score(pool, fixture.submission_b).await,
        Some(6.0),
        "the submission the update did not name keeps its score"
    );

    let rows = audit_rows(pool, fixture.assignment_id).await;
    assert_eq!(
        rows.len(),
        1,
        "one audit row for the changed grade: {rows:?}"
    );
    assert_eq!(rows[0].0, "grade_updated");
    assert_eq!(rows[0].1, fixture.student_a);
}

#[tokio::test]
async fn two_competing_workers_post_once() {
    let Some(harness) = setup().await else {
        return;
    };
    let _guard = WORKER.lock().await;
    let pool = &harness.pool;
    let prefix = harness.prefix.clone();

    let fixture = seed_grading_fixture(pool, &prefix).await;

    star_jobs::enqueue_post_submissions(
        pool,
        Some(fixture.teacher_id),
        fixture.assignment_id,
        None,
    )
    .await
    .expect("enqueue the posting");

    let worker_a = worker_config("worker-a");
    let worker_b = worker_config("worker-b");

    // The first worker takes the row; the second one gets nothing, because the
    // claim is `FOR UPDATE SKIP LOCKED`.
    let first = claim_all(pool, &worker_a).await;
    let second = claim_all(pool, &worker_b).await;
    let job_id = first
        .iter()
        .find(|claimed| job_assignment_id(claimed) == Some(fixture.assignment_id))
        .map(|claimed| claimed.id)
        .expect("the first worker takes the row");
    assert!(
        !second.iter().any(|claimed| claimed.id == job_id),
        "the second worker does not get the same row: {second:?}"
    );

    for other in first.iter().filter(|claimed| claimed.id != job_id) {
        release(pool, other).await;
    }
    for other in second.iter() {
        release(pool, other).await;
    }

    let claimed = first
        .into_iter()
        .find(|claimed| claimed.id == job_id)
        .expect("the row");
    let outcome = star_worker::run_job(pool, &claimed).await;
    star_worker::finish(pool, &claimed, outcome, &worker_a)
        .await
        .expect("finish");

    // A duplicate delivery of the same work must not post twice.
    let outcome = star_worker::run_job(pool, &claimed).await;
    star_worker::finish(pool, &claimed, outcome, &worker_a)
        .await
        .expect("finish the duplicate");

    let rows = audit_rows(pool, fixture.assignment_id).await;
    assert_eq!(
        rows.len(),
        2,
        "two workers, two audit rows — one per submission: {rows:?}"
    );
    assert!(posted_at(pool, fixture.submission_a).await.is_some());
}

#[tokio::test]
async fn a_job_claimed_by_a_killed_worker_is_recovered_after_the_lease() {
    let Some(harness) = setup().await else {
        return;
    };
    let _guard = WORKER.lock().await;
    let pool = &harness.pool;
    let prefix = harness.prefix.clone();

    let fixture = seed_grading_fixture(pool, &prefix).await;

    star_jobs::enqueue_post_submissions(
        pool,
        Some(fixture.teacher_id),
        fixture.assignment_id,
        None,
    )
    .await
    .expect("enqueue the posting");

    // The worker claims the row and dies: the row stays locked.
    let dead = worker_config("dead-worker");
    let claimed = claim_all(pool, &dead).await;
    let job_id = claimed
        .iter()
        .find(|claimed| job_assignment_id(claimed) == Some(fixture.assignment_id))
        .map(|claimed| claimed.id)
        .expect("the dead worker took the row");
    for other in claimed.iter().filter(|claimed| claimed.id != job_id) {
        release(pool, other).await;
    }
    let locked_by: Option<String> = sqlx::query_scalar("SELECT locked_by FROM jobs WHERE id = $1")
        .bind(job_id)
        .fetch_one(pool)
        .await
        .expect("read the lock");
    assert_eq!(locked_by.as_deref(), Some("dead-worker"));

    // While the claim is alive, no other worker takes the row.
    let other = worker_config("live-worker");
    let taken = claim_all(pool, &other).await;
    assert!(
        !taken.iter().any(|claimed| claimed.id == job_id),
        "a live claim is not taken over"
    );
    for other_row in taken.iter() {
        release(pool, other_row).await;
    }

    // After the lease the row is recovered.
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    let taken = claim_all(pool, &other).await;
    for other_row in taken.iter().filter(|claimed| claimed.id != job_id) {
        release(pool, other_row).await;
    }
    let row = taken
        .into_iter()
        .find(|claimed| claimed.id == job_id)
        .expect("the expired claim is recovered");

    let outcome = star_worker::run_job(pool, &row).await;
    star_worker::finish(pool, &row, outcome, &other)
        .await
        .expect("finish");

    assert!(
        posted_at(pool, fixture.submission_a).await.is_some(),
        "the recovered job posted the grade"
    );
    let rows = audit_rows(pool, fixture.assignment_id).await;
    assert_eq!(
        rows.len(),
        2,
        "the recovery posts once — one audit row per submission: {rows:?}"
    );
}

#[tokio::test]
async fn a_failing_job_stops_at_its_limit_and_is_kept_for_inspection() {
    let Some(harness) = setup().await else {
        return;
    };
    let _guard = WORKER.lock().await;
    let pool = &harness.pool;

    // A job row that names no assignment: the work can never run.
    let job: i64 = sqlx::query_scalar(
        "INSERT INTO jobs (tag, workflow_state, progress, context_type, context_id)
         VALUES ('AbstractAssignment#post_submissions', 'queued', 0, 'AbstractAssignment', NULL)
         RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("enqueue a job without an assignment");

    let config = worker_config("failing-worker");
    let claimed = claim_all(pool, &config).await;
    for other in claimed.iter().filter(|claimed| claimed.id != job) {
        release(pool, other).await;
    }
    let row = claimed
        .into_iter()
        .find(|claimed| claimed.id == job)
        .expect("the row");

    let outcome = star_worker::run_job(pool, &row).await;
    star_worker::finish(pool, &row, outcome, &config)
        .await
        .expect("finish");

    // The job used up its attempts and the failed row is kept for inspection.
    let state: (
        String,
        i32,
        Option<String>,
        Option<chrono::DateTime<chrono::Utc>>,
    ) = sqlx::query_as(
        "SELECT workflow_state, attempts, last_error, failed_at FROM jobs WHERE id = $1",
    )
    .bind(job)
    .fetch_one(pool)
    .await
    .expect("the job row is kept");
    assert_eq!(state.0, "failed");
    assert_eq!(
        state.1, 1,
        "Canvas' progress job runs once (max_attempts: 1, progress.rb:125)"
    );
    assert!(state.3.is_some(), "the failed row carries failed_at");
    let error = state.2.expect("the failure is recorded");
    assert!(
        error.contains("names no assignment"),
        "the error names the reason: {error}"
    );
}

#[tokio::test]
async fn a_worker_that_died_counts_the_attempt_and_the_row_still_reaches_its_limit() {
    let Some(harness) = setup().await else {
        return;
    };
    let _guard = WORKER.lock().await;
    let pool = &harness.pool;

    // A job row that names no assignment: the work can never run.
    let job: i64 = sqlx::query_scalar(
        "INSERT INTO jobs (tag, workflow_state, progress, context_type, context_id)
         VALUES ('AbstractAssignment#post_submissions', 'queued', 0, 'AbstractAssignment', NULL)
         RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("enqueue a job without an assignment");

    let dead = worker_config("dead-worker");
    let claimed = claim_all(pool, &dead).await;
    for other in claimed.iter().filter(|claimed| claimed.id != job) {
        release(pool, other).await;
    }
    assert!(
        claimed.iter().any(|claimed| claimed.id == job),
        "the dead worker took the row"
    );

    // The worker died: the row is still `running` and no attempt was counted.
    let attempts: i32 = sqlx::query_scalar("SELECT attempts FROM jobs WHERE id = $1")
        .bind(job)
        .fetch_one(pool)
        .await
        .expect("read the row");
    assert_eq!(
        attempts, 0,
        "a row that has not finished has no attempt yet"
    );

    // After the lease the row is recovered — and the dead attempt counts.
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    let other = worker_config("live-worker");
    let taken = claim_all(pool, &other).await;
    for other_row in taken.iter().filter(|claimed| claimed.id != job) {
        release(pool, other_row).await;
    }
    let row = taken
        .into_iter()
        .find(|claimed| claimed.id == job)
        .expect("the expired claim is recovered");
    assert_eq!(
        row.attempts, 1,
        "the worker that died had already taken the attempt"
    );

    // The work fails; the row has used up its one attempt and is kept.
    let outcome = star_worker::run_job(pool, &row).await;
    star_worker::finish(pool, &row, outcome, &other)
        .await
        .expect("finish");

    let state: (String, i32, Option<chrono::DateTime<chrono::Utc>>) =
        sqlx::query_as("SELECT workflow_state, attempts, failed_at FROM jobs WHERE id = $1")
            .bind(job)
            .fetch_one(pool)
            .await
            .expect("the job row is kept");
    assert_eq!(state.0, "failed");
    assert_eq!(state.1, 2, "the death and the failure are two attempts");
    assert!(state.2.is_some(), "the failed row carries failed_at");
}

#[tokio::test]
async fn a_repeated_posting_job_writes_no_second_audit_row() {
    let Some(harness) = setup().await else {
        return;
    };
    let _guard = WORKER.lock().await;
    let pool = &harness.pool;
    let prefix = harness.prefix.clone();

    let fixture = seed_grading_fixture(pool, &prefix).await;

    star_jobs::enqueue_post_submissions(
        pool,
        Some(fixture.teacher_id),
        fixture.assignment_id,
        None,
    )
    .await
    .expect("enqueue the posting");
    run_grading_job(pool, fixture.assignment_id).await;

    let rows = audit_rows(pool, fixture.assignment_id).await;
    assert_eq!(rows.len(), 2, "the first run posted both: {rows:?}");

    // The same work delivered again: the grades are already posted, so the
    // second run finds nothing to post and writes no second audit row.
    star_jobs::enqueue_post_submissions(
        pool,
        Some(fixture.teacher_id),
        fixture.assignment_id,
        None,
    )
    .await
    .expect("enqueue the posting again");
    run_grading_job(pool, fixture.assignment_id).await;

    let rows = audit_rows(pool, fixture.assignment_id).await;
    assert_eq!(
        rows.len(),
        2,
        "the repeated request writes no second audit row: {rows:?}"
    );
}
