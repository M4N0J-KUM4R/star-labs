//! Integration tests for the course report job — the job-backed workflow.
//!
//! The slice this file proves: a request queues a **real** job, the worker
//! runs it, and the run produces the report's **file** — the DOCX the pace
//! describes, the attachment that holds it and the terminal state of the
//! report — and the file is downloadable by the report's owner and by nobody
//! else.
//!
//! Pinned behavior (each test names the property it proves):
//! - `a_request_queues_a_job_and_the_worker_delivers_the_report` — the request
//!   queues a job with Canvas' tag, the worker writes the file, the report is
//!   `complete`, and the owner downloads the bytes.
//! - `the_file_is_refused_to_anybody_but_the_report_s_owner` — the download
//!   is the report's owner's alone (Canvas' `CourseReport` policy).
//! - `a_report_with_no_pace_fails_the_report` — a course with no pace fails
//!   the report the way Canvas fails a report it cannot build, and no file is
//!   delivered.
//! - `a_report_with_no_context_fails_the_report` — a report that names no
//!   section and no enrollment has no file to write, so it fails.
//! - `two_sections_are_delivered_as_one_zip` — more than one file is
//!   delivered as the `course_pace.zip` Canvas writes.
//!
//! Skipped cleanly when DATABASE_URL is not set. Run with:
//! DATABASE_URL=postgres://... cargo test -p star-worker

use std::time::Duration;

use axum_test::TestServer;
use sqlx::PgPool;
use star_common::AppState;

/// The tag Canvas gives the course report job.
const COURSE_REPORT_TAG: &str = "CourseReport#run_report";

const JWT_SECRET: &str = "test-jwt-secret";

/// The worker tests share one queue: they are serialized, so a claim in one
/// test cannot take the job of another.
static WORKER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "crpw-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

/// The directory the store writes into. The store is a process-wide
/// singleton, so every test in this binary uses the same one.
fn storage_dir() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("star-worker-course-report-{}", std::process::id()))
}

/// The two servers the workflow needs: the report routes and the file routes.
struct Harness {
    reports: TestServer,
    files: TestServer,
    pool: PgPool,
    prefix: String,
}

async fn setup() -> Option<Harness> {
    let db_url = std::env::var("DATABASE_URL").ok()?;

    // The store reads its root out of the environment when it is first used.
    std::env::set_var("STAR_STORAGE_DIR", storage_dir());

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(10))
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

    let reports = TestServer::new(star_account_reports::router().with_state(state.clone()))
        .expect("build the report server");
    let files =
        TestServer::new(star_files::router().with_state(state)).expect("build the file server");

    Some(Harness {
        reports,
        files,
        pool,
        prefix: run_prefix(),
    })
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

async fn seed_root_account(pool: &PgPool, prefix: &str, name: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO accounts (name, workflow_state, default_time_zone)
         VALUES ($1, 'active', 'UTC') RETURNING id",
    )
    .bind(format!("{prefix}-{name}"))
    .fetch_one(pool)
    .await
    .expect("seed account")
}

/// A course of the account, with the enrollment term the pace counts from.
///
/// Canvas reads the course's enrollment term without a guard
/// (`canvas-src/app/models/course_date_range.rb:32`), so a course without a
/// term has no date range at all — the course here always has one.
async fn seed_course(
    pool: &PgPool,
    prefix: &str,
    account_id: i64,
    name: &str,
    term_start: Option<&str>,
) -> i64 {
    let term_id: i64 = sqlx::query_scalar(
        "INSERT INTO terms (account_id, name, start_at) VALUES ($1, $2, $3::timestamptz) \
         RETURNING id",
    )
    .bind(account_id)
    .bind(format!("{prefix}-term"))
    .bind(term_start)
    .fetch_one(pool)
    .await
    .expect("seed term");

    sqlx::query_scalar(
        "INSERT INTO courses (name, course_code, account_id, root_account_id, workflow_state, \
                              enrollment_term_id)
         VALUES ($1, $2, $3, $3, 'available', $4) RETURNING id",
    )
    .bind(name)
    .bind(format!("{prefix}-{name}"))
    .bind(account_id)
    .bind(term_id)
    .fetch_one(pool)
    .await
    .expect("seed course")
}

async fn seed_section(pool: &PgPool, course_id: i64, name: &str, start_at: Option<&str>) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO course_sections (course_id, name, start_at) VALUES ($1, $2, $3::timestamptz) \
         RETURNING id",
    )
    .bind(course_id)
    .bind(name)
    .bind(start_at)
    .fetch_one(pool)
    .await
    .expect("seed section")
}

async fn seed_enrollment(
    pool: &PgPool,
    course_id: i64,
    user_id: i64,
    section_id: Option<i64>,
    role: &str,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO enrollments (course_id, user_id, course_section_id, role) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(course_id)
    .bind(user_id)
    .bind(section_id)
    .bind(role)
    .fetch_one(pool)
    .await
    .expect("seed enrollment")
}

/// A module with one assignment, the way a course's content is shaped.
async fn seed_module_with_assignment(pool: &PgPool, course_id: i64, title: &str) -> (i64, i64) {
    let module_id: i64 = sqlx::query_scalar(
        "INSERT INTO modules (course_id, name, position) VALUES ($1, $2, 1) RETURNING id",
    )
    .bind(course_id)
    .bind("Module One")
    .fetch_one(pool)
    .await
    .expect("seed module");

    let assignment_id: i64 = sqlx::query_scalar(
        "INSERT INTO assignments (course_id, title, points_possible) VALUES ($1, $2, 5) \
         RETURNING id",
    )
    .bind(course_id)
    .bind(title)
    .fetch_one(pool)
    .await
    .expect("seed assignment");

    let module_item_id: i64 = sqlx::query_scalar(
        "INSERT INTO module_items (module_id, item_type, item_id, position) \
         VALUES ($1, 'assignment', $2, 1) RETURNING id",
    )
    .bind(module_id)
    .bind(assignment_id)
    .fetch_one(pool)
    .await
    .expect("seed module item");

    (module_id, module_item_id)
}

/// The course's pace — the plan the report writes.
async fn seed_pace(
    pool: &PgPool,
    course_id: i64,
    root_account_id: i64,
    module_item_id: i64,
    duration: i32,
) -> i64 {
    let pace_id: i64 = sqlx::query_scalar(
        "INSERT INTO course_paces (course_id, root_account_id, workflow_state, exclude_weekends, \
                                   hard_end_dates, published_at)
         VALUES ($1, $2, 'active', true, false, now()) RETURNING id",
    )
    .bind(course_id)
    .bind(root_account_id)
    .fetch_one(pool)
    .await
    .expect("seed course pace");

    sqlx::query(
        "INSERT INTO course_pace_module_items (course_pace_id, module_item_id, duration, \
                                                root_account_id)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(pace_id)
    .bind(module_item_id)
    .bind(duration)
    .bind(root_account_id)
    .execute(pool)
    .await
    .expect("seed course pace item");

    pace_id
}

fn auth(user_id: i64, role: &str) -> String {
    let token = star_auth::create_token(user_id, role, JWT_SECRET).expect("mint token");
    format!("Bearer {token}")
}

/// Ask for the course's pace report.
async fn request_report(
    harness: &Harness,
    teacher_id: i64,
    course_id: i64,
    section_id: Option<i64>,
) -> (axum::http::StatusCode, serde_json::Value) {
    let mut uri = format!("/courses/{course_id}/reports/course_pace_docx");
    if let Some(section_id) = section_id {
        uri.push_str(&format!("?parameters[section_ids][]={section_id}"));
    }
    let response = harness
        .reports
        .post(&uri)
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(teacher_id, "teacher"),
        )
        .await;
    let status = response.status_code();
    let body = response.json::<serde_json::Value>();
    (status, body)
}

/// Claim the course report job of one report, and only that one.
async fn claim_report_job(
    pool: &PgPool,
    config: &star_worker::WorkerConfig,
    report_id: i64,
) -> Option<star_worker::ClaimedJob> {
    let claimed = star_worker::claim(pool, star_worker::Queue::Jobs, config)
        .await
        .expect("claim jobs");
    let mut mine = None;
    for job in claimed {
        let is_this_report =
            job.tag.as_deref() == Some(COURSE_REPORT_TAG) && job.context_id == Some(report_id);
        if is_this_report && mine.is_none() {
            mine = Some(job);
        } else {
            release(pool, &job).await;
        }
    }
    mine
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

/// Run the course report job of one report once.
///
/// The suites of a shard share one database, so a claim can take the row
/// before this test gets to it. The claim is retried for a while rather than
/// failing the suite over a row another suite held for a moment.
async fn run_report_job(pool: &PgPool, report_id: i64) {
    let config = star_worker::WorkerConfig {
        worker_name: "course-report-test".to_string(),
        lease: Duration::from_secs(1),
        ..star_worker::WorkerConfig::default()
    };
    for _ in 0..40 {
        if let Some(job) = claim_report_job(pool, &config, report_id).await {
            let outcome = star_worker::run_job(pool, &job).await;
            star_worker::finish(pool, &job, outcome, &config)
                .await
                .expect("finish job");
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("the course report job of report {report_id} was not queued");
}

/// The report's row.
async fn report_row(
    pool: &PgPool,
    report_id: i64,
) -> (
    String,
    Option<i32>,
    Option<i64>,
    Option<String>,
    Option<String>,
) {
    sqlx::query_as(
        "SELECT workflow_state, progress, attachment_id, start_at::text, end_at::text \
           FROM course_reports WHERE id = $1",
    )
    .bind(report_id)
    .fetch_one(pool)
    .await
    .expect("read the report row")
}

/// Why the report failed, when it did — the reason is part of the fact.
async fn report_message(pool: &PgPool, report_id: i64) -> Option<String> {
    let row: Option<(Option<String>,)> =
        sqlx::query_as("SELECT message FROM course_reports WHERE id = $1")
            .bind(report_id)
            .fetch_optional(pool)
            .await
            .expect("read the report message");
    row.and_then(|(message,)| message)
}

/// The id of the report the request created.
async fn report_id(pool: &PgPool, course_id: i64, teacher_id: i64) -> i64 {
    sqlx::query_scalar(
        "SELECT id FROM course_reports \
          WHERE course_id = $1 AND user_id = $2 AND report_type = 'course_pace_docx' \
          ORDER BY id DESC LIMIT 1",
    )
    .bind(course_id)
    .bind(teacher_id)
    .fetch_one(pool)
    .await
    .expect("the request created a report")
}

/// The file the report delivered.
async fn report_file(pool: &PgPool, report_id: i64) -> (i64, String, String, Option<String>) {
    sqlx::query_as(
        "SELECT id, filename, content_type, storage_key FROM files \
          WHERE context_type = 'CourseReport' AND context_id = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(report_id)
    .fetch_one(pool)
    .await
    .expect("the report delivered a file")
}

/// The text of the DOCX the report wrote.
fn document_text(bytes: &[u8]) -> String {
    let entries = star_worker::zip::read_archive(bytes).expect("the report's file is a zip");
    let part = star_worker::zip::entry_bytes(&entries, "word/document.xml")
        .expect("the file carries the document");
    String::from_utf8(part.to_vec()).expect("the document is text")
}

#[tokio::test]
async fn a_request_queues_a_job_and_the_worker_delivers_the_report() {
    let Some(harness) = setup().await else {
        return;
    };
    let _guard = WORKER.lock().await;
    let pool = &harness.pool;
    let prefix = harness.prefix.clone();

    let account_id = seed_root_account(pool, &prefix, "root").await;
    let course_id = seed_course(
        pool,
        &prefix,
        account_id,
        "Pace Course",
        Some("2026-01-05 00:00:00"),
    )
    .await;
    let section_id = seed_section(pool, course_id, "Section One", None).await;

    let teacher_id = seed_user(pool, &prefix, "teacher", "teacher").await;
    seed_enrollment(pool, course_id, teacher_id, None, "teacher").await;

    let student_id = seed_user(pool, &prefix, "student", "student").await;
    seed_enrollment(pool, course_id, student_id, Some(section_id), "student").await;

    let (_, module_item_id) =
        seed_module_with_assignment(pool, course_id, "First Assignment").await;
    seed_pace(pool, course_id, account_id, module_item_id, 2).await;

    // The request queues the job.
    let (status, body) = request_report(&harness, teacher_id, course_id, Some(section_id)).await;
    assert_eq!(status, 200, "the request answers 200: {body}");
    assert_eq!(body["status"], "created");
    assert_eq!(body["report_type"], "course_pace_docx");

    let report_id = report_id(pool, course_id, teacher_id).await;
    let job: Option<(String, String)> = sqlx::query_as(
        "SELECT tag, workflow_state FROM jobs \
          WHERE tag = $1 AND context_type = 'CourseReport' AND context_id = $2 LIMIT 1",
    )
    .bind(COURSE_REPORT_TAG)
    .bind(report_id)
    .fetch_optional(pool)
    .await
    .expect("read the job row");
    assert_eq!(
        job,
        Some((COURSE_REPORT_TAG.to_string(), "queued".to_string())),
        "the request queues the job with Canvas' tag"
    );

    // The worker runs it.
    run_report_job(pool, report_id).await;

    // The report reaches the terminal state Canvas reports, and it holds a
    // file.
    let (state, progress, attachment_id, start_at, end_at) = report_row(pool, report_id).await;
    let message = report_message(pool, report_id).await;
    assert_eq!(state, "complete", "the report is complete: {message:?}");
    assert_eq!(progress, Some(100));
    assert!(attachment_id.is_some(), "the report holds its attachment");
    assert!(start_at.is_some(), "the report records when it started");
    assert!(end_at.is_some(), "the report records when it ended");

    // The attachment is the report's, and the file is the downloadable one.
    let attachment: Option<(String, i64, Option<String>)> = sqlx::query_as(
        "SELECT context_type, context_id, storage_key FROM attachments WHERE id = $1",
    )
    .bind(attachment_id.expect("the report holds its attachment"))
    .fetch_optional(pool)
    .await
    .expect("read the attachment");
    let (context_type, context_id, storage_key) = attachment.expect("the attachment exists");
    assert_eq!(context_type, "CourseReport");
    assert_eq!(context_id, report_id);
    assert!(storage_key.is_some(), "the attachment names its bytes");

    let (file_id, filename, content_type, file_key) = report_file(pool, report_id).await;
    assert_eq!(filename, "Section One_Section_Pace.docx");
    assert_eq!(
        content_type,
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    );
    assert_eq!(file_key, storage_key, "both rows name the same bytes");

    // The bytes are a DOCX with the pace's own data in it.
    let response = harness
        .files
        .get(&format!("/files/{file_id}/download"))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(teacher_id, "teacher"),
        )
        .await;
    assert_eq!(response.status_code(), 200, "the owner downloads the file");
    let bytes = response.into_bytes().to_vec();
    let text = document_text(&bytes);
    assert!(text.contains("Course Name: Pace Course"), "{text}");
    assert!(text.contains("Section Name: Section One"), "{text}");
    assert!(text.contains("1 Assignments"), "{text}");
    assert!(text.contains("First Assignment"), "{text}");
    // The plan's item is due two business days after the start date
    // (Monday the 5th of January 2026 → Wednesday the 7th).
    assert!(text.contains("01/05/2026"), "the start date: {text}");
    assert!(text.contains("01/07/2026"), "the end date: {text}");
}

#[tokio::test]
async fn the_file_is_refused_to_anybody_but_the_report_s_owner() {
    let Some(harness) = setup().await else {
        return;
    };
    let _guard = WORKER.lock().await;
    let pool = &harness.pool;
    let prefix = harness.prefix.clone();

    let account_id = seed_root_account(pool, &prefix, "root").await;
    let course_id = seed_course(pool, &prefix, account_id, "Pace Course", None).await;
    let section_id = seed_section(pool, course_id, "Section One", None).await;

    let teacher_id = seed_user(pool, &prefix, "teacher", "teacher").await;
    seed_enrollment(pool, course_id, teacher_id, None, "teacher").await;
    let other_teacher_id = seed_user(pool, &prefix, "other", "teacher").await;
    seed_enrollment(pool, course_id, other_teacher_id, None, "teacher").await;

    let (_, module_item_id) =
        seed_module_with_assignment(pool, course_id, "First Assignment").await;
    seed_pace(pool, course_id, account_id, module_item_id, 1).await;

    let _ = request_report(&harness, teacher_id, course_id, Some(section_id)).await;
    let report_id = report_id(pool, course_id, teacher_id).await;
    run_report_job(pool, report_id).await;

    let (file_id, _, _, _) = report_file(pool, report_id).await;

    // The owner downloads it.
    let owner = harness
        .files
        .get(&format!("/files/{file_id}/download"))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(teacher_id, "teacher"),
        )
        .await;
    assert_eq!(owner.status_code(), 200, "the owner downloads the file");

    // Another teacher of the same course does not: Canvas' `CourseReport`
    // policy grants `:read` to the report's owner alone.
    let other = harness
        .files
        .get(&format!("/files/{file_id}/download"))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(other_teacher_id, "teacher"),
        )
        .await;
    assert_eq!(
        other.status_code(),
        403,
        "the file is the report owner's alone"
    );
}

#[tokio::test]
async fn a_report_with_no_pace_fails_the_report() {
    let Some(harness) = setup().await else {
        return;
    };
    let _guard = WORKER.lock().await;
    let pool = &harness.pool;
    let prefix = harness.prefix.clone();

    let account_id = seed_root_account(pool, &prefix, "root").await;
    let course_id = seed_course(pool, &prefix, account_id, "Pace Course", None).await;
    let section_id = seed_section(pool, course_id, "Section One", None).await;

    let teacher_id = seed_user(pool, &prefix, "teacher", "teacher").await;
    seed_enrollment(pool, course_id, teacher_id, None, "teacher").await;

    // No pace: the report has nothing to write.
    let _ = request_report(&harness, teacher_id, course_id, Some(section_id)).await;
    let report_id = report_id(pool, course_id, teacher_id).await;
    run_report_job(pool, report_id).await;

    let (state, _, attachment_id, _, end_at) = report_row(pool, report_id).await;
    assert_eq!(state, "error", "the report failed");
    assert!(attachment_id.is_none(), "no file is delivered");
    assert!(end_at.is_some(), "the failure records when it ended");

    let message: Option<(Option<String>,)> =
        sqlx::query_as("SELECT message FROM course_reports WHERE id = $1")
            .bind(report_id)
            .fetch_optional(pool)
            .await
            .expect("read the report message");
    let message = message
        .and_then(|(message,)| message)
        .expect("the report says why it failed");
    assert!(
        message.starts_with("Generating the report, course_pace_docx, failed"),
        "{message}"
    );
}

#[tokio::test]
async fn a_report_with_no_context_fails_the_report() {
    let Some(harness) = setup().await else {
        return;
    };
    let _guard = WORKER.lock().await;
    let pool = &harness.pool;
    let prefix = harness.prefix.clone();

    let account_id = seed_root_account(pool, &prefix, "root").await;
    let course_id = seed_course(pool, &prefix, account_id, "Pace Course", None).await;

    let teacher_id = seed_user(pool, &prefix, "teacher", "teacher").await;
    seed_enrollment(pool, course_id, teacher_id, None, "teacher").await;

    let (_, module_item_id) =
        seed_module_with_assignment(pool, course_id, "First Assignment").await;
    seed_pace(pool, course_id, account_id, module_item_id, 1).await;

    // No section and no enrollment: the generator has no file to write.
    let _ = request_report(&harness, teacher_id, course_id, None).await;
    let report_id = report_id(pool, course_id, teacher_id).await;
    run_report_job(pool, report_id).await;

    let (state, _, attachment_id, _, _) = report_row(pool, report_id).await;
    assert_eq!(state, "error", "the report failed");
    assert!(attachment_id.is_none(), "no file is delivered");
}

#[tokio::test]
async fn two_sections_are_delivered_as_one_zip() {
    let Some(harness) = setup().await else {
        return;
    };
    let _guard = WORKER.lock().await;
    let pool = &harness.pool;
    let prefix = harness.prefix.clone();

    let account_id = seed_root_account(pool, &prefix, "root").await;
    let course_id = seed_course(pool, &prefix, account_id, "Pace Course", None).await;
    let first_section = seed_section(pool, course_id, "Section One", None).await;
    let second_section = seed_section(pool, course_id, "Section Two", None).await;

    let teacher_id = seed_user(pool, &prefix, "teacher", "teacher").await;
    seed_enrollment(pool, course_id, teacher_id, None, "teacher").await;

    let (_, module_item_id) =
        seed_module_with_assignment(pool, course_id, "First Assignment").await;
    seed_pace(pool, course_id, account_id, module_item_id, 1).await;

    let uri = format!(
        "/courses/{course_id}/reports/course_pace_docx?parameters[section_ids][]={first_section}\
         &parameters[section_ids][]={second_section}"
    );
    let response = harness
        .reports
        .post(&uri)
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(teacher_id, "teacher"),
        )
        .await;
    assert_eq!(response.status_code(), 200);

    let report_id = report_id(pool, course_id, teacher_id).await;
    run_report_job(pool, report_id).await;

    let (state, _, _, _, _) = report_row(pool, report_id).await;
    let message = report_message(pool, report_id).await;
    assert_eq!(state, "complete", "the report is complete: {message:?}");

    let (file_id, filename, content_type, _) = report_file(pool, report_id).await;
    assert_eq!(filename, "course_pace.zip", "two files are one zip");
    assert_eq!(content_type, "application/zip");

    let response = harness
        .files
        .get(&format!("/files/{file_id}/download"))
        .add_header(
            axum::http::header::AUTHORIZATION,
            auth(teacher_id, "teacher"),
        )
        .await;
    assert_eq!(response.status_code(), 200);
    let bytes = response.into_bytes().to_vec();
    let entries = star_worker::zip::read_archive(&bytes).expect("the file is a zip");
    let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "Section One_Section_Pace.docx",
            "Section Two_Section_Pace.docx"
        ]
    );
    for entry in &entries {
        let part = star_worker::zip::entry_bytes(&entries, &entry.name).expect("the part");
        let text = document_text(part);
        assert!(text.contains("Course Name: Pace Course"), "{text}");
    }
}
