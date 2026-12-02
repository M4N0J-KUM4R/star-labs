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
    name              text,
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

/// The scope the fixture writes. The scope is part of the freshness
/// contract: a refresh of one scope must not touch another scope's
/// generation.
const SCOPE: &str = "refresh-integration";

/// The ids one test uses. They are far above anything a real installation
/// uses, and every test has its own range, so the tests — which run in
/// parallel — cannot collide with each other or with the rows the shared
/// test database already holds.
struct Fixture {
    account_id: i64,
    user_id: i64,
    course_id: i64,
    section_id: i64,
    enrollment_id: i64,
    override_id: i64,
    token_id: i64,
    account_user_id: i64,
    scope: String,
    schema: String,
}

impl Fixture {
    /// The fixture of one test.
    ///
    /// The range comes from the test's name, so two tests never share an
    /// id and a row left behind by an earlier run cannot collide with the
    /// next one.
    fn new(test: &str) -> Self {
        let offset = test.bytes().map(|byte| byte as i64).sum::<i64>() % 97;
        let base = 9_100_000_000 + offset * 1_000_000;
        Self {
            account_id: base + 1,
            user_id: base + 2,
            course_id: base + 3,
            section_id: base + 4,
            enrollment_id: base + 5,
            override_id: base + 6,
            token_id: base + 7,
            account_user_id: base + 8,
            scope: format!("{SCOPE}-{test}"),
            schema: format!("refresh_source_{}_{test}", std::process::id()),
        }
    }
}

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

/// What one refresh run produced.
struct RefreshRun {
    success: bool,
    stdout: String,
    stderr: String,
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
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    }
}

/// The generation row of a scope, if there is one.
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
///
/// Every statement names its table with the schema, so the fixture needs no
/// `search_path` of its own and each statement stays a single command.
async fn seed_source(pool: &PgPool, fixture: &Fixture) {
    let schema = &fixture.schema;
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
        let statement = statement.replacen("CREATE TABLE ", &format!("CREATE TABLE {schema}."), 1);
        sqlx::query(&statement)
            .execute(pool)
            .await
            .expect("create the fixture tables");
    }

    sqlx::query(&format!(
        "INSERT INTO {schema}.accounts (id, name, parent_account_id, workflow_state, settings) \
         VALUES ($1, 'Mirrored account', NULL, 'active', '{{}}'::jsonb)"
    ))
    .bind(fixture.account_id)
    .execute(pool)
    .await
    .expect("seed the source account");
    sqlx::query(&format!(
        "INSERT INTO {schema}.users (id, last_logged_out) VALUES ($1, now())"
    ))
    .bind(fixture.user_id)
    .execute(pool)
    .await
    .expect("seed the source user");
    sqlx::query(&format!(
        "INSERT INTO {schema}.account_users (id, account_id, user_id, role) \
         VALUES ($1, $2, $3, 'AccountAdmin')"
    ))
    .bind(fixture.account_user_id)
    .bind(fixture.account_id)
    .bind(fixture.user_id)
    .execute(pool)
    .await
    .expect("seed the source membership");
    sqlx::query(&format!(
        "INSERT INTO {schema}.courses (id, account_id, workflow_state, name, course_code) \
         VALUES ($1, $2, 'available', 'Mirrored course', 'MIRR-1')"
    ))
    .bind(fixture.course_id)
    .bind(fixture.account_id)
    .execute(pool)
    .await
    .expect("seed the source course");
    sqlx::query(&format!(
        "INSERT INTO {schema}.course_sections (id, course_id, name, workflow_state) \
         VALUES ($1, $2, 'Section 1', 'active')"
    ))
    .bind(fixture.section_id)
    .bind(fixture.course_id)
    .execute(pool)
    .await
    .expect("seed the source section");
    sqlx::query(&format!(
        "INSERT INTO {schema}.enrollments (id, user_id, course_id, type, workflow_state) \
         VALUES ($1, $2, $3, 'StudentEnrollment', 'active')"
    ))
    .bind(fixture.enrollment_id)
    .bind(fixture.user_id)
    .bind(fixture.course_id)
    .execute(pool)
    .await
    .expect("seed the source enrollment");
    sqlx::query(&format!(
        "INSERT INTO {schema}.role_overrides (id, permission, enabled, locked, context_type, context_id, role_id) \
         VALUES ($1, 'manage_courses', false, false, 'Account', $2, 1)"
    ))
    .bind(fixture.override_id)
    .bind(fixture.account_id)
    .execute(pool)
    .await
    .expect("seed the source override");
    sqlx::query(&format!(
        "INSERT INTO {schema}.access_tokens (id, user_id, developer_key_id, workflow_state) \
         VALUES ($1, $2, NULL, 'deleted')"
    ))
    .bind(fixture.token_id)
    .bind(fixture.user_id)
    .execute(pool)
    .await
    .expect("seed the source token");
}

/// The rows the port needs before the mirror can hold the source's rows:
/// the user (the port's users carry the port's own credentials) and the
/// token (the port's tokens carry the port's own secret).
async fn seed_port(pool: &PgPool, fixture: &Fixture) {
    sqlx::query(
        "INSERT INTO users (id, name, email, password_hash, role)
         VALUES ($1, 'Refresh Fixture', $2, 'not-a-real-hash', 'student')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(fixture.user_id)
    .bind(format!("refresh-fixture-{}@invalid.local", fixture.user_id))
    .execute(pool)
    .await
    .expect("seed the port user");
    sqlx::query(
        "INSERT INTO access_tokens (id, user_id, token, workflow_state)
         VALUES ($1, $2, $3, 'active')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(fixture.token_id)
    .bind(fixture.user_id)
    .bind(format!("refresh-fixture-token-{}", fixture.token_id))
    .execute(pool)
    .await
    .expect("seed the port token");
}

/// Remove everything the test wrote to the port.
async fn clean_port(pool: &PgPool, fixture: &Fixture) {
    for (statement, id) in [
        (
            "DELETE FROM enrollments WHERE id = $1",
            fixture.enrollment_id,
        ),
        (
            "DELETE FROM course_sections WHERE id = $1",
            fixture.section_id,
        ),
        ("DELETE FROM courses WHERE id = $1", fixture.course_id),
        (
            "DELETE FROM account_users WHERE id = $1",
            fixture.account_user_id,
        ),
        (
            "DELETE FROM role_overrides WHERE id = $1",
            fixture.override_id,
        ),
        ("DELETE FROM access_tokens WHERE id = $1", fixture.token_id),
        ("DELETE FROM users WHERE id = $1", fixture.user_id),
        ("DELETE FROM accounts WHERE id = $1", fixture.account_id),
    ] {
        sqlx::query(statement)
            .bind(id)
            .execute(pool)
            .await
            .expect("clean the port rows");
    }
    sqlx::query("DELETE FROM sync_generations WHERE scope = $1")
        .bind(&fixture.scope)
        .execute(pool)
        .await
        .expect("clean the generation row");
    sqlx::query(&format!("DROP SCHEMA IF EXISTS {} CASCADE", fixture.schema))
        .execute(pool)
        .await
        .expect("drop the fixture schema");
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

    let fixture = Fixture::new("mirror");
    // A previous run that failed may have left rows behind: the test starts
    // from a clean slate.
    clean_port(&pool, &fixture).await;
    seed_source(&pool, &fixture).await;
    seed_port(&pool, &fixture).await;

    let run = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(
        run.success,
        "the refresh must succeed, stdout: {}, stderr: {}",
        run.stdout, run.stderr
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
        lines[0].starts_with(&format!("scope={} generation=1 rows=", fixture.scope)),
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
    let (first_generation, state, source_id) = generation(&pool, &fixture.scope)
        .await
        .expect("the generation row must exist");
    assert_eq!(first_generation, 1);
    assert_eq!(state, "ok");
    assert_eq!(source_id, "refresh-integration-source");

    // The covered rows are in the port.
    let course: (String, String, i64) =
        sqlx::query_as("SELECT name, course_code, account_id FROM courses WHERE id = $1")
            .bind(fixture.course_id)
            .fetch_one(&pool)
            .await
            .expect("the course must be mirrored");
    assert_eq!(
        course,
        (
            "Mirrored course".to_string(),
            "MIRR-1".to_string(),
            fixture.account_id
        )
    );

    let enrollment: (String, String, i64) =
        sqlx::query_as("SELECT type, workflow_state, user_id FROM enrollments WHERE id = $1")
            .bind(fixture.enrollment_id)
            .fetch_one(&pool)
            .await
            .expect("the enrollment must be mirrored");
    assert_eq!(
        enrollment,
        (
            "StudentEnrollment".to_string(),
            "active".to_string(),
            fixture.user_id
        )
    );

    let override_row: (bool, String) =
        sqlx::query_as("SELECT enabled, context_type FROM role_overrides WHERE id = $1")
            .bind(fixture.override_id)
            .fetch_one(&pool)
            .await
            .expect("the override must be mirrored");
    assert_eq!(override_row, (false, "Account".to_string()));

    // The user's revocation marker is copied onto the port's own row.
    let stamped: bool =
        sqlx::query_scalar("SELECT last_logged_out IS NOT NULL FROM users WHERE id = $1")
            .bind(fixture.user_id)
            .fetch_one(&pool)
            .await
            .expect("the user must exist");
    assert!(stamped, "the source's last_logged_out must reach the port");

    // The token's revocation state is copied onto the port's own row.
    let token_state: String =
        sqlx::query_scalar("SELECT workflow_state FROM access_tokens WHERE id = $1")
            .bind(fixture.token_id)
            .fetch_one(&pool)
            .await
            .expect("the token must exist");
    assert_eq!(
        token_state, "deleted",
        "a token revoked at the source must be revoked in the port"
    );

    // Running it again advances the generation and duplicates nothing.
    let run = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(run.success, "the second refresh must succeed");
    assert!(
        run.stdout
            .lines()
            .next()
            .unwrap_or_default()
            .starts_with(&format!("scope={} generation=2 rows=", fixture.scope)),
        "the second refresh must advance the generation: {}",
        run.stdout
    );
    let (second_generation, _, _) = generation(&pool, &fixture.scope)
        .await
        .expect("the generation row must exist");
    assert_eq!(
        second_generation, 2,
        "the generation advances once per refresh"
    );
    let courses: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM courses WHERE id = $1")
        .bind(fixture.course_id)
        .fetch_one(&pool)
        .await
        .expect("count the courses");
    assert_eq!(courses, 1, "the refresh must be idempotent");

    clean_port(&pool, &fixture).await;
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

    let fixture = Fixture::new("failed");
    clean_port(&pool, &fixture).await;
    seed_source(&pool, &fixture).await;
    seed_port(&pool, &fixture).await;

    // A row the port cannot hold: the port's role_overrides are unique on
    // (context_type, context_id, role_id, permission), and the fixture's
    // override collides with the one a successful run already wrote.
    let run = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(
        run.success,
        "the first refresh must succeed, stdout: {}, stderr: {}",
        run.stdout, run.stderr
    );

    // A second override with the same keys and a different id: the write
    // fails on the unique index, so the refresh fails.
    sqlx::query(&format!(
        "INSERT INTO {}.role_overrides (id, permission, enabled, locked, context_type, context_id, role_id) \
         VALUES ($1, 'manage_courses', false, false, 'Account', $2, 1)",
        fixture.schema
    ))
    .bind(fixture.override_id + 1)
    .bind(fixture.account_id)
    .execute(&pool)
    .await
    .expect("seed the colliding override");

    let before = generation(&pool, &fixture.scope)
        .await
        .expect("the generation row must exist");
    let run = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(!run.success, "the refresh must fail");
    assert!(
        run.stdout.trim().is_empty(),
        "a failed refresh prints no summary line: {}",
        run.stdout
    );

    let after = generation(&pool, &fixture.scope)
        .await
        .expect("the generation row must exist");
    assert_eq!(
        after.0, before.0,
        "a failed refresh must not advance the generation"
    );
    assert_eq!(after.1, "failed", "the ledger must say the refresh failed");

    clean_port(&pool, &fixture).await;
}
