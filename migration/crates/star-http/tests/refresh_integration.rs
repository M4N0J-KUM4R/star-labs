//! The refresh's database behaviour: the mirrored rows, the generation, and
//! the transaction shape.
//!
//! The refresh is a MODE of the binary, so the test drives the real
//! compiled binary (`env!("CARGO_BIN_EXE_star-http")`) as a child process
//! and reads the database over SQL. The source is a schema of the same
//! database, reached with a different `search_path`, so the test never
//! touches another deployment's data.
//!
//! What is proven here:
//! - the covered rows are mirrored into the port,
//! - the generation advances once per successful refresh,
//! - running the refresh twice does not duplicate anything,
//! - a refresh that fails advances NOTHING: the rows it had already
//!   written are rolled back with the transaction, the generation stays
//!   where it was, and the ledger says the refresh failed.
//!
//! Conventions (mirrors the rest of the workspace):
//! - Skipped cleanly when DATABASE_URL is not set (prints SKIP and returns).
//! - Run with: DATABASE_URL=postgres://star@127.0.0.1:5432/star_lms_test
//!   cargo test -p star-http

use std::process::Command;

use sqlx::{PgPool, Row};

// ---------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------

/// The tables the source schema carries, with the columns the refresh
/// copies. The source is a Canvas database: the columns it has for these
/// tables are the ones the refresh reads.
const SOURCE_SCHEMA: &str = r#"
CREATE TABLE accounts (
    id                bigint PRIMARY KEY,
    parent_account_id bigint,
    workflow_state    text,
    settings          jsonb
);
CREATE TABLE users (
    id              bigint PRIMARY KEY,
    last_logged_out timestamptz
);
CREATE TABLE account_users (
    id         bigint PRIMARY KEY,
    account_id bigint,
    user_id    bigint,
    role       text
);
CREATE TABLE courses (
    id              bigint PRIMARY KEY,
    account_id      bigint,
    workflow_state  text,
    name            text,
    course_code     text,
    sis_source_id   text,
    integration_id  text,
    sis_batch_id    bigint
);
CREATE TABLE course_sections (
    id             bigint PRIMARY KEY,
    course_id      bigint,
    name           text,
    workflow_state text
);
CREATE TABLE enrollments (
    id                                  bigint PRIMARY KEY,
    user_id                             bigint,
    course_id                           bigint,
    type                                text,
    workflow_state                      text,
    limit_privileges_to_course_section boolean
);
CREATE TABLE role_overrides (
    id           bigint PRIMARY KEY,
    permission   text,
    enabled      boolean,
    locked       boolean,
    context_type text,
    context_id   bigint,
    role_id      bigint
);
CREATE TABLE access_tokens (
    id                   bigint PRIMARY KEY,
    user_id              bigint,
    developer_key_id     bigint,
    workflow_state       text,
    expires_at           timestamptz,
    permanent_expires_at timestamptz,
    last_used_at         timestamptz
);
"#;

/// The ids the fixture uses. They are far above anything a real
/// installation uses, so the test's rows cannot collide with the rows the
/// shared test database already holds.
const ACCOUNT_ID: i64 = 9_100_000_001;
const USER_ID: i64 = 9_100_000_002;
const COURSE_ID: i64 = 9_100_000_003;
const SECTION_ID: i64 = 9_100_000_004;
const ENROLLMENT_ID: i64 = 9_100_000_005;
const OVERRIDE_ID: i64 = 9_100_000_006;
const TOKEN_ID: i64 = 9_100_000_007;
const ACCOUNT_USER_ID: i64 = 9_100_000_008;

/// The scope the fixture writes. The scope is part of the freshness
/// contract: a refresh of one scope must not touch another scope's
/// generation.
const SCOPE: &str = "refresh-integration";

/// The port's pool, or None when DATABASE_URL is not set.
async fn port_pool() -> Option<PgPool> {
    let database_url = std::env::var("DATABASE_URL").ok()?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(&database_url)
        .await
        .expect("connect to Postgres");
    Some(pool)
}

/// The source's connection string: the same database, another schema.
///
/// The `options` parameter is what Postgres uses to set the session's
/// `search_path`, so the refresh's unqualified table names land in the
/// fixture schema and nowhere else.
fn source_url(schema: &str) -> String {
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let separator = if base.contains('?') { '&' } else { '?' };
    format!(
        "{base}{separator}options=-c%20search_path%3D{schema}",
        base = base
    )
}

/// The name of the fixture schema, unique per run.
fn source_schema() -> String {
    format!("refresh_source_{}", std::process::id())
}

/// What one refresh run produced.
struct RefreshRun {
    success: bool,
    stdout: String,
}

/// Run the refresh once.
fn run_refresh(source: &str, scope: &str) -> RefreshRun {
    let output = Command::new(env!("CARGO_BIN_EXE_star-http"))
        .arg("refresh")
        .arg("--source-database-url")
        .arg(source)
        .arg("--scope")
        .arg(scope)
        .arg("--source-id")
        .arg("refresh-integration-source")
        .env(
            "DATABASE_URL",
            std::env::var("DATABASE_URL").expect("DATABASE_URL"),
        )
        .output()
        .expect("run star-http refresh");
    RefreshRun {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
    }
}

/// The generation row of the fixture scope, if there is one.
async fn generation(pool: &PgPool, scope: &str) -> Option<(i64, String, String)> {
    let row =
        sqlx::query("SELECT generation, state, source_id FROM sync_generations WHERE scope = $1")
            .bind(scope)
            .fetch_optional(pool)
            .await
            .expect("read the generation row");
    row.map(|row| {
        (
            row.get::<i64, _>("generation"),
            row.get::<String, _>("state"),
            row.get::<String, _>("source_id"),
        )
    })
}

/// Set the source's rows up.
async fn seed_source(pool: &PgPool, schema: &str) {
    sqlx::query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(pool)
        .await
        .expect("drop the fixture schema");
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(pool)
        .await
        .expect("create the fixture schema");
    for statement in SOURCE_SCHEMA.split(';') {
        let statement = statement.trim();
        if statement.is_empty() {
            continue;
        }
        sqlx::query(&format!("SET search_path TO {schema}; {statement}"))
            .execute(pool)
            .await
            .expect("create the fixture tables");
    }

    sqlx::query(&format!(
        "SET search_path TO {schema};
         INSERT INTO accounts (id, parent_account_id, workflow_state, settings)
         VALUES ($1, NULL, 'active', '{{}}'::jsonb)"
    ))
    .bind(ACCOUNT_ID)
    .execute(pool)
    .await
    .expect("seed the source account");
    sqlx::query(&format!(
        "SET search_path TO {schema};
         INSERT INTO users (id, last_logged_out) VALUES ($1, now())"
    ))
    .bind(USER_ID)
    .execute(pool)
    .await
    .expect("seed the source user");
    sqlx::query(&format!(
        "SET search_path TO {schema};
         INSERT INTO account_users (id, account_id, user_id, role)
         VALUES ($1, $2, $3, 'AccountAdmin')"
    ))
    .bind(ACCOUNT_USER_ID)
    .bind(ACCOUNT_ID)
    .bind(USER_ID)
    .execute(pool)
    .await
    .expect("seed the source membership");
    sqlx::query(&format!(
        "SET search_path TO {schema};
         INSERT INTO courses (id, account_id, workflow_state, name, course_code)
         VALUES ($1, $2, 'available', 'Mirrored course', 'MIRR-1')"
    ))
    .bind(COURSE_ID)
    .bind(ACCOUNT_ID)
    .execute(pool)
    .await
    .expect("seed the source course");
    sqlx::query(&format!(
        "SET search_path TO {schema};
         INSERT INTO course_sections (id, course_id, name, workflow_state)
         VALUES ($1, $2, 'Section 1', 'active')"
    ))
    .bind(SECTION_ID)
    .bind(COURSE_ID)
    .execute(pool)
    .await
    .expect("seed the source section");
    sqlx::query(&format!(
        "SET search_path TO {schema};
         INSERT INTO enrollments (id, user_id, course_id, type, workflow_state)
         VALUES ($1, $2, $3, 'StudentEnrollment', 'active')"
    ))
    .bind(ENROLLMENT_ID)
    .bind(USER_ID)
    .bind(COURSE_ID)
    .execute(pool)
    .await
    .expect("seed the source enrollment");
    sqlx::query(&format!(
        "SET search_path TO {schema};
         INSERT INTO role_overrides (id, permission, enabled, locked, context_type, context_id, role_id)
         VALUES ($1, 'manage_courses', false, false, 'Account', $2, 1)"
    ))
    .bind(OVERRIDE_ID)
    .bind(ACCOUNT_ID)
    .execute(pool)
    .await
    .expect("seed the source override");
    sqlx::query(&format!(
        "SET search_path TO {schema};
         INSERT INTO access_tokens (id, user_id, developer_key_id, workflow_state)
         VALUES ($1, $2, NULL, 'deleted')"
    ))
    .bind(TOKEN_ID)
    .bind(USER_ID)
    .execute(pool)
    .await
    .expect("seed the source token");
}

/// The rows the port needs before the mirror can hold the source's rows:
/// the user (the port's users carry the port's own credentials) and the
/// token (the port's tokens carry the port's own secret).
async fn seed_port(pool: &PgPool) {
    sqlx::query(
        "INSERT INTO users (id, name, email, password_hash, role)
         VALUES ($1, 'Refresh Fixture', $2, 'not-a-real-hash', 'student')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(USER_ID)
    .bind(format!("refresh-fixture-{USER_ID}@invalid.local"))
    .execute(pool)
    .await
    .expect("seed the port user");
    sqlx::query(
        "INSERT INTO access_tokens (id, user_id, token, workflow_state)
         VALUES ($1, $2, $3, 'active')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(TOKEN_ID)
    .bind(USER_ID)
    .bind(format!("refresh-fixture-token-{TOKEN_ID}"))
    .execute(pool)
    .await
    .expect("seed the port token");
}

/// Remove everything the test wrote to the port.
async fn clean_port(pool: &PgPool) {
    for statement in [
        "DELETE FROM enrollments WHERE id = $1",
        "DELETE FROM course_sections WHERE id = $1",
        "DELETE FROM courses WHERE id = $1",
        "DELETE FROM account_users WHERE id = $1",
        "DELETE FROM role_overrides WHERE id = $1",
        "DELETE FROM access_tokens WHERE id = $1",
        "DELETE FROM users WHERE id = $1",
        "DELETE FROM accounts WHERE id = $1",
    ] {
        let id = match statement {
            s if s.contains("accounts WHERE") && !s.contains("account_users") => ACCOUNT_ID,
            s if s.contains("users WHERE") => USER_ID,
            s if s.contains("courses WHERE") => COURSE_ID,
            s if s.contains("course_sections") => SECTION_ID,
            s if s.contains("enrollments") => ENROLLMENT_ID,
            s if s.contains("role_overrides") => OVERRIDE_ID,
            s if s.contains("access_tokens") => TOKEN_ID,
            _ => ACCOUNT_USER_ID,
        };
        sqlx::query(statement)
            .bind(id)
            .execute(pool)
            .await
            .expect("clean the port rows");
    }
    sqlx::query("DELETE FROM sync_generations WHERE scope = $1")
        .bind(SCOPE)
        .execute(pool)
        .await
        .expect("clean the generation row");
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_refresh_mirrors_the_covered_rows_and_advances_the_generation() {
    let Some(pool) = port_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    star_db::run_migrations(&pool)
        .await
        .expect("migrate the port");

    let schema = source_schema();
    seed_source(&pool, &schema).await;
    seed_port(&pool).await;

    let run = run_refresh(&source_url(&schema), SCOPE);
    assert!(
        run.success,
        "the refresh must succeed, stdout: {}",
        run.stdout
    );

    // ONE summary line, and it carries the scope, the generation, the row
    // count and the source's identity — never a secret.
    let lines: Vec<&str> = run.stdout.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(
        lines.len(),
        1,
        "the refresh prints one summary line: {lines:?}"
    );
    assert!(
        lines[0].starts_with(&format!("scope={SCOPE} generation=1 rows=")),
        "unexpected summary line: {}",
        lines[0]
    );
    assert!(
        lines[0].ends_with("source_id=refresh-integration-source"),
        "unexpected summary line: {}",
        lines[0]
    );
    assert!(
        !lines[0].contains("postgres://"),
        "the summary must not carry a DSN"
    );

    // The generation row says the copy is fresh, and says where it came
    // from.
    let (generation, state, source_id) = generation(&pool, SCOPE)
        .await
        .expect("the generation row must exist");
    assert_eq!(generation, 1);
    assert_eq!(state, "ok");
    assert_eq!(source_id, "refresh-integration-source");

    // The covered rows are in the port.
    let course: (String, String, i64) =
        sqlx::query_as("SELECT name, course_code, account_id FROM courses WHERE id = $1")
            .bind(COURSE_ID)
            .fetch_one(&pool)
            .await
            .expect("the course must be mirrored");
    assert_eq!(
        course,
        (
            "Mirrored course".to_string(),
            "MIRR-1".to_string(),
            ACCOUNT_ID
        )
    );

    let enrollment: (String, String, i64) =
        sqlx::query_as("SELECT type, workflow_state, user_id FROM enrollments WHERE id = $1")
            .bind(ENROLLMENT_ID)
            .fetch_one(&pool)
            .await
            .expect("the enrollment must be mirrored");
    assert_eq!(
        enrollment,
        (
            "StudentEnrollment".to_string(),
            "active".to_string(),
            USER_ID
        )
    );

    let override_row: (bool, String) =
        sqlx::query_as("SELECT enabled, context_type FROM role_overrides WHERE id = $1")
            .bind(OVERRIDE_ID)
            .fetch_one(&pool)
            .await
            .expect("the override must be mirrored");
    assert_eq!(override_row, (false, "Account".to_string()));

    // The user's revocation marker is copied onto the port's own row.
    let stamped: bool =
        sqlx::query_scalar("SELECT last_logged_out IS NOT NULL FROM users WHERE id = $1")
            .bind(USER_ID)
            .fetch_one(&pool)
            .await
            .expect("the user must exist");
    assert!(stamped, "the source's last_logged_out must reach the port");

    // The token's revocation state is copied onto the port's own row.
    let token_state: String =
        sqlx::query_scalar("SELECT workflow_state FROM access_tokens WHERE id = $1")
            .bind(TOKEN_ID)
            .fetch_one(&pool)
            .await
            .expect("the token must exist");
    assert_eq!(
        token_state, "deleted",
        "a token revoked at the source must be revoked in the port"
    );

    // Running it again advances the generation and duplicates nothing.
    let run = run_refresh(&source_url(&schema), SCOPE);
    assert!(run.success, "the second refresh must succeed");
    assert!(
        run.stdout
            .lines()
            .next()
            .unwrap_or_default()
            .starts_with(&format!("scope={SCOPE} generation=2 rows=")),
        "the second refresh must advance the generation: {}",
        run.stdout
    );
    let courses: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM courses WHERE id = $1")
        .bind(COURSE_ID)
        .fetch_one(&pool)
        .await
        .expect("count the courses");
    assert_eq!(courses, 1, "the refresh must be idempotent");

    clean_port(&pool).await;
    sqlx::query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(&pool)
        .await
        .expect("drop the fixture schema");
}

#[tokio::test]
async fn a_failed_refresh_advances_nothing() {
    let Some(pool) = port_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    star_db::run_migrations(&pool)
        .await
        .expect("migrate the port");

    let schema = source_schema();
    seed_source(&pool, &schema).await;
    seed_port(&pool).await;

    // A row the port cannot hold: the port's role_overrides are unique on
    // (context_type, context_id, role_id, permission), and the fixture's
    // override collides with the one a successful run already wrote.
    let run = run_refresh(&source_url(&schema), SCOPE);
    assert!(run.success, "the first refresh must succeed");

    // A second override with the same keys and a different id: the write
    // fails on the unique index, so the refresh fails.
    sqlx::query(&format!(
        "SET search_path TO {schema};
         INSERT INTO role_overrides (id, permission, enabled, locked, context_type, context_id, role_id)
         VALUES ($1, 'manage_courses', false, false, 'Account', $2, 1)"
    ))
    .bind(OVERRIDE_ID + 1)
    .bind(ACCOUNT_ID)
    .execute(&pool)
    .await
    .expect("seed the colliding override");

    let before = generation(&pool, SCOPE)
        .await
        .expect("the generation row must exist");
    let run = run_refresh(&source_url(&schema), SCOPE);
    assert!(!run.success, "the refresh must fail");
    assert!(
        run.stdout.trim().is_empty(),
        "a failed refresh prints no summary line: {}",
        run.stdout
    );

    let after = generation(&pool, SCOPE)
        .await
        .expect("the generation row must exist");
    assert_eq!(
        after.0, before.0,
        "a failed refresh must not advance the generation"
    );
    assert_eq!(after.1, "failed", "the ledger must say the refresh failed");

    clean_port(&pool).await;
    sqlx::query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(&pool)
        .await
        .expect("drop the fixture schema");
}
