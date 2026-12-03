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

use std::io::Read;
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
    last_logged_out timestamptz,
    workflow_state  text
);
CREATE TABLE account_users (
    id            bigint PRIMARY KEY,
    account_id    bigint,
    user_id       bigint,
    role          text,
    workflow_state text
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
CREATE TABLE developer_keys (
    id                 bigint PRIMARY KEY,
    workflow_state     text,
    visible            boolean,
    auto_expire_tokens boolean NOT NULL DEFAULT FALSE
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
    key_id: i64,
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
            key_id: base + 8,
            account_user_id: base + 8,
            scope: format!("{SCOPE}-{test}"),
            // A schema name is an identifier: a test name with a dash in
            // it would not be one.
            schema: format!(
                "refresh_source_{}_{}",
                std::process::id(),
                test.replace('-', "_")
            ),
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

/// Start a refresh WITHOUT waiting for it.
///
/// The late-refresh test needs a refresh that is still running while the
/// test looks at the ledger, so the child is started and polled rather
/// than waited for. Its output is piped, so the test can report it when
/// the child fails.
fn spawn_refresh(source: &str, scope: &str) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_star-http"))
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
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("start star-http refresh")
}

/// Wait for a child that was started with `spawn_refresh`.
///
/// The wait is not on the runtime's thread: the child is a process, and
/// the test's runtime has other work to do while it runs.
async fn wait_for_refresh(mut child: std::process::Child) -> RefreshRun {
    let (status, stdout, stderr) = tokio::task::spawn_blocking(move || {
        let status = child.wait().expect("wait for the refresh");
        let mut stdout = String::new();
        let mut stderr = String::new();
        if let Some(mut out) = child.stdout.take() {
            let mut buffer = Vec::new();
            let _ = out.read_to_end(&mut buffer);
            stdout = String::from_utf8_lossy(&buffer).to_string();
        }
        if let Some(mut err) = child.stderr.take() {
            let mut buffer = Vec::new();
            let _ = err.read_to_end(&mut buffer);
            stderr = String::from_utf8_lossy(&buffer).to_string();
        }
        (status, stdout, stderr)
    })
    .await
    .expect("the waiter must not panic");
    RefreshRun {
        success: status.success(),
        stdout,
        stderr,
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
        "INSERT INTO {schema}.users (id, last_logged_out, workflow_state) \
         VALUES ($1, now(), 'registered')"
    ))
    .bind(fixture.user_id)
    .execute(pool)
    .await
    .expect("seed the source user");
    sqlx::query(&format!(
        "INSERT INTO {schema}.account_users (id, account_id, user_id, role, workflow_state) \
         VALUES ($1, $2, $3, 'AccountAdmin', 'active')"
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
        "INSERT INTO {schema}.developer_keys (id, workflow_state, visible, auto_expire_tokens) \
         VALUES ($1, 'active', true, true)",
        schema = fixture.schema
    ))
    .bind(fixture.key_id)
    .execute(pool)
    .await
    .expect("seed the source developer key");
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
        "INSERT INTO developer_keys (id, name, api_key, workflow_state, visible)
         VALUES ($1, 'Refresh Fixture Key', $2, 'active', true)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(fixture.key_id)
    .bind(format!("refresh-fixture-key-{}", fixture.key_id))
    .execute(pool)
    .await
    .expect("seed the port developer key");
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
        ("DELETE FROM developer_keys WHERE id = $1", fixture.key_id),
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
        lines[0].contains("removed=0"),
        "a first refresh removes nothing: {}",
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
async fn a_revoked_grant_is_removed_by_a_successful_refresh() {
    // The owner's gap: the refresh upserted the rows it saw, so a row
    // DELETED at the source stayed in the port's copy -- and the refresh
    // still published the generation as fresh. A revoked enrollment is
    // still an enrollment in the port, and the port keeps honouring it.
    let Some(pool) = port_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    star_db::run_migrations(&pool)
        .await
        .expect("migrate the port");

    let fixture = Fixture::new("revoked");
    clean_port(&pool, &fixture).await;
    seed_source(&pool, &fixture).await;
    seed_port(&pool, &fixture).await;

    // The first refresh brings the copy up to date.
    let first = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(
        first.success,
        "the first refresh must succeed, stdout: {}, stderr: {}",
        first.stdout, first.stderr
    );
    let mirrored: (String, String, i64) =
        sqlx::query_as("SELECT type, workflow_state, user_id FROM enrollments WHERE id = $1")
            .bind(fixture.enrollment_id)
            .fetch_one(&pool)
            .await
            .expect("the enrollment must be mirrored");
    assert_eq!(mirrored.0, "StudentEnrollment");

    // The grant is revoked AT THE SOURCE.
    sqlx::query(&format!(
        "DELETE FROM {schema}.enrollments WHERE id = $1",
        schema = fixture.schema
    ))
    .bind(fixture.enrollment_id)
    .execute(&pool)
    .await
    .expect("revoke the grant at the source");

    // A refresh that SUCCEEDS must reconcile the copy.
    let second = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(
        second.success,
        "the second refresh must succeed, stdout: {}, stderr: {}",
        second.stdout, second.stderr
    );
    assert!(
        second.stdout.contains("removed=1"),
        "the refresh must report the removal: {}",
        second.stdout
    );

    // The port no longer honours the revoked grant.
    let still_there: Option<(String,)> =
        sqlx::query_as("SELECT type FROM enrollments WHERE id = $1")
            .bind(fixture.enrollment_id)
            .fetch_optional(&pool)
            .await
            .expect("read the port's enrollment");
    assert!(
        still_there.is_none(),
        "the revoked enrollment must be gone from the port: {:?}",
        still_there
    );

    // And the copy is still fresh: the refresh completed, so the
    // generation advanced. A refresh that could not reconcile would not
    // have advanced it.
    let (generation, state, _) = generation(&pool, &fixture.scope)
        .await
        .expect("the generation row must exist");
    assert_eq!(generation, 2, "the generation advanced once more");
    assert_eq!(state, "ok");

    clean_port(&pool, &fixture).await;
}

#[tokio::test]
async fn a_soft_revoked_membership_is_removed_from_the_port() {
    // Canvas revokes an account membership SOFTLY: the row stays and its
    // state says it is not live (`AccountUser#destroy`,
    // app/models/account_user.rb:72-76). The port's own permission layer
    // reads `account_users` without a state column
    // (star-permissions/src/check.rs:133-141), so a membership the port
    // still holds is a membership the port still honours. The refresh
    // therefore mirrors the source's LIVE memberships and removes the
    // revoked one from the port's copy.
    let Some(pool) = port_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    star_db::run_migrations(&pool)
        .await
        .expect("migrate the port");

    let fixture = Fixture::new("membership");
    clean_port(&pool, &fixture).await;
    seed_source(&pool, &fixture).await;
    seed_port(&pool, &fixture).await;

    let first = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(
        first.success,
        "the first refresh must succeed, stdout: {}, stderr: {}",
        first.stdout, first.stderr
    );
    let mirrored: Option<(String,)> =
        sqlx::query_as("SELECT role FROM account_users WHERE id = $1")
            .bind(fixture.account_user_id)
            .fetch_optional(&pool)
            .await
            .expect("read the port's membership");
    assert!(
        mirrored.is_some(),
        "the live membership must be mirrored into the port"
    );

    // The membership is revoked AT THE SOURCE, the way Canvas revokes one.
    sqlx::query(&format!(
        "UPDATE {schema}.account_users SET workflow_state = 'deleted' WHERE id = $1",
        schema = fixture.schema
    ))
    .bind(fixture.account_user_id)
    .execute(&pool)
    .await
    .expect("revoke the membership at the source");

    let second = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(
        second.success,
        "the second refresh must succeed, stdout: {}, stderr: {}",
        second.stdout, second.stderr
    );
    assert!(
        second.stdout.contains("removed=1"),
        "the refresh must report the removal: {}",
        second.stdout
    );

    // The port no longer holds the revoked membership, so it can no longer
    // grant what the source took away.
    let still_there: Option<(String,)> =
        sqlx::query_as("SELECT role FROM account_users WHERE id = $1")
            .bind(fixture.account_user_id)
            .fetch_optional(&pool)
            .await
            .expect("read the port's membership");
    assert!(
        still_there.is_none(),
        "the revoked membership must be gone from the port: {:?}",
        still_there
    );

    // The copy is still fresh: the refresh completed, so the generation
    // advanced and the ledger says the scope is covered.
    let (generation, state, _) = generation(&pool, &fixture.scope)
        .await
        .expect("the generation row must exist");
    assert_eq!(generation, 2, "the generation advanced once more");
    assert_eq!(state, "ok");

    clean_port(&pool, &fixture).await;
}

#[tokio::test]
async fn a_soft_revoked_enrollment_is_marked_in_the_port() {
    // Canvas revokes an enrollment SOFTLY too (`Enrollment#destroy`,
    // app/models/enrollment.rb:957-959), and here the port CAN see the
    // marker: its permission layer reads `enrollments.workflow_state`
    // (star-permissions/src/check.rs:189) and a marked enrollment is
    // inactive, which grants nothing (star-permissions/src/rules.rs:311).
    // So the row stays and is marked -- and the grant is gone.
    let Some(pool) = port_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    star_db::run_migrations(&pool)
        .await
        .expect("migrate the port");

    let fixture = Fixture::new("enrollment");
    clean_port(&pool, &fixture).await;
    seed_source(&pool, &fixture).await;
    seed_port(&pool, &fixture).await;

    let first = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(
        first.success,
        "the first refresh must succeed, stdout: {}, stderr: {}",
        first.stdout, first.stderr
    );

    // The enrollment is revoked AT THE SOURCE.
    sqlx::query(&format!(
        "UPDATE {schema}.enrollments SET workflow_state = 'deleted' WHERE id = $1",
        schema = fixture.schema
    ))
    .bind(fixture.enrollment_id)
    .execute(&pool)
    .await
    .expect("revoke the enrollment at the source");

    let second = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(
        second.success,
        "the second refresh must succeed, stdout: {}, stderr: {}",
        second.stdout, second.stderr
    );

    // The port's row is marked revoked: the port's own permission layer
    // reads the marker and grants nothing.
    let marked: Option<(String,)> =
        sqlx::query_as("SELECT workflow_state FROM enrollments WHERE id = $1")
            .bind(fixture.enrollment_id)
            .fetch_optional(&pool)
            .await
            .expect("read the port's enrollment");
    assert_eq!(
        marked,
        Some(("deleted".to_string(),)),
        "the revoked enrollment must be marked in the port: {:?}",
        marked
    );

    let (generation, state, _) = generation(&pool, &fixture.scope)
        .await
        .expect("the generation row must exist");
    assert_eq!(generation, 2, "the generation advanced once more");
    assert_eq!(state, "ok");

    clean_port(&pool, &fixture).await;
}

#[tokio::test]
async fn a_user_deleted_at_the_source_revokes_the_ports_tokens() {
    // The user's revocation marker is `last_logged_out`: Canvas stamps it
    // when it revokes the user's sessions (`User#stamp_logout_time!`,
    // app/models/user.rb:3856-3858) and refuses every session issued
    // before it. The port enforces the same column
    // (star-auth/src/lib.rs:272-284).
    //
    // A user the source DELETED has no sessions left either: Canvas
    // soft-deletes the row (`User#destroy`, app/models/user.rb:1248-1254).
    // The port's users are the port's own, so the row stays -- but the
    // marker moves, and every token the port issued before that instant
    // stops working.
    let Some(pool) = port_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    star_db::run_migrations(&pool)
        .await
        .expect("migrate the port");

    let fixture = Fixture::new("deleted-user");
    clean_port(&pool, &fixture).await;
    seed_source(&pool, &fixture).await;
    seed_port(&pool, &fixture).await;

    let first = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(
        first.success,
        "the first refresh must succeed, stdout: {}, stderr: {}",
        first.stdout, first.stderr
    );
    let stamped: (Option<String>,) =
        sqlx::query_as("SELECT last_logged_out::text FROM users WHERE id = $1")
            .bind(fixture.user_id)
            .fetch_one(&pool)
            .await
            .expect("the user must exist");
    let before = stamped.0.expect("the marker must be set");

    // The user is deleted AT THE SOURCE.
    sqlx::query(&format!(
        "UPDATE {schema}.users SET workflow_state = 'deleted' WHERE id = $1",
        schema = fixture.schema
    ))
    .bind(fixture.user_id)
    .execute(&pool)
    .await
    .expect("delete the user at the source");

    let second = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(
        second.success,
        "the second refresh must succeed, stdout: {}, stderr: {}",
        second.stdout, second.stderr
    );

    let after: (Option<String>,) =
        sqlx::query_as("SELECT last_logged_out::text FROM users WHERE id = $1")
            .bind(fixture.user_id)
            .fetch_one(&pool)
            .await
            .expect("the user must exist");
    let after = after.0.expect("the marker must be set");
    // The marker is a timestamp rendered in the session's timezone, so the
    // two renderings compare the way the timestamps do.
    let moved: (bool,) =
        sqlx::query_as("SELECT last_logged_out::text > $2 FROM users WHERE id = $1")
            .bind(fixture.user_id)
            .bind(&before)
            .fetch_one(&pool)
            .await
            .expect("the user must exist");
    assert!(
        moved.0,
        "the revocation marker must move forward: {before} -> {after}"
    );

    clean_port(&pool, &fixture).await;
}

#[tokio::test]
async fn the_refresh_keeps_the_ports_own_credentials() {
    // The port's access token and developer key are the PORT's own: the
    // port mints its token and owns its keys, and the source's rows are
    // Canvas' own. A refresh that removed a credential the source does
    // not have would take the port's own credential with it, so the
    // refresh copies the STATE and never removes the row.
    let Some(pool) = port_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    star_db::run_migrations(&pool)
        .await
        .expect("migrate the port");

    let fixture = Fixture::new("credentials");
    clean_port(&pool, &fixture).await;
    seed_source(&pool, &fixture).await;
    seed_port(&pool, &fixture).await;

    // A token the source has never heard of: the port's own.
    let own_token = fixture.token_id + 1;
    sqlx::query(
        "INSERT INTO access_tokens (id, user_id, token, workflow_state) \
         VALUES ($1, $2, $3, 'active') ON CONFLICT (id) DO NOTHING",
    )
    .bind(own_token)
    .bind(fixture.user_id)
    .bind(format!("refresh-fixture-own-token-{own_token}"))
    .execute(&pool)
    .await
    .expect("seed the port's own token");

    let run = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(
        run.success,
        "the refresh must succeed, stdout: {}, stderr: {}",
        run.stdout, run.stderr
    );

    let token: Option<(String,)> =
        sqlx::query_as("SELECT workflow_state FROM access_tokens WHERE id = $1")
            .bind(own_token)
            .fetch_optional(&pool)
            .await
            .expect("read the port's own token");
    assert_eq!(
        token,
        Some(("active".to_string(),)),
        "the port's own token must survive the refresh: {:?}",
        token
    );

    sqlx::query("DELETE FROM access_tokens WHERE id = $1")
        .bind(own_token)
        .execute(&pool)
        .await
        .expect("clean the port's own token");

    clean_port(&pool, &fixture).await;
}

#[tokio::test]
async fn a_row_outside_the_source_cluster_survives_the_reconciliation() {
    // The reconciliation removes the rows the SOURCE no longer has. It
    // must not remove a row that belongs to another cluster, another
    // tenant or another scope: a row that cannot be attributed to the
    // source is somebody else's row.
    let Some(pool) = port_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    star_db::run_migrations(&pool)
        .await
        .expect("migrate the port");

    let fixture = Fixture::new("cluster");
    clean_port(&pool, &fixture).await;
    seed_source(&pool, &fixture).await;
    seed_port(&pool, &fixture).await;

    // A row in the port that belongs to NOBODY the source knows: another
    // user, another course, another account.
    let outsider_user = fixture.user_id + 100_000;
    let outsider_course = fixture.course_id + 100_000;
    let outsider_account = fixture.account_id + 100_000;
    sqlx::query("INSERT INTO users (id, name, email, password_hash, role)                  VALUES ($1, 'Outsider', 'outsider@invalid.local', 'not-a-real-hash', 'student')                  ON CONFLICT (id) DO NOTHING")
        .bind(outsider_user)
        .execute(&pool)
        .await
        .expect("seed the outsider user");
    sqlx::query(
        "INSERT INTO accounts (id, name, parent_account_id, workflow_state) \
                 VALUES ($1, 'Outsider account', NULL, 'active') \
                 ON CONFLICT (id) DO NOTHING",
    )
    .bind(outsider_account)
    .execute(&pool)
    .await
    .expect("seed the outsider account");
    sqlx::query("INSERT INTO courses (id, account_id, workflow_state, name, course_code)                  VALUES ($1, $2, 'available', 'Outsider course', 'OUT-1')                  ON CONFLICT (id) DO NOTHING")
        .bind(outsider_course)
        .bind(outsider_account)
        .execute(&pool)
        .await
        .expect("seed the outsider course");
    sqlx::query("INSERT INTO enrollments (id, user_id, course_id, type, workflow_state)                  VALUES ($1, $2, $3, 'StudentEnrollment', 'active')                  ON CONFLICT (id) DO NOTHING")
        .bind(fixture.enrollment_id + 100_000)
        .bind(outsider_user)
        .bind(outsider_course)
        .execute(&pool)
        .await
        .expect("seed the outsider enrollment");

    let run = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(
        run.success,
        "the refresh must succeed, stdout: {}, stderr: {}",
        run.stdout, run.stderr
    );

    let outsider: Option<(String,)> = sqlx::query_as("SELECT type FROM enrollments WHERE id = $1")
        .bind(fixture.enrollment_id + 100_000)
        .fetch_optional(&pool)
        .await
        .expect("read the outsider's enrollment");
    assert!(
        outsider.is_some(),
        "a row outside the source's cluster must survive the reconciliation"
    );

    // clean up the outsider rows
    sqlx::query("DELETE FROM enrollments WHERE id = $1")
        .bind(fixture.enrollment_id + 100_000)
        .execute(&pool)
        .await
        .expect("clean the outsider enrollment");
    sqlx::query("DELETE FROM courses WHERE id = $1")
        .bind(outsider_course)
        .execute(&pool)
        .await
        .expect("clean the outsider course");
    sqlx::query("DELETE FROM accounts WHERE id = $1")
        .bind(outsider_account)
        .execute(&pool)
        .await
        .expect("clean the outsider account");
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(outsider_user)
        .execute(&pool)
        .await
        .expect("clean the outsider user");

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

#[tokio::test]
async fn a_revoked_token_and_key_stop_working_in_the_port() {
    // The port's own authentication reads the STATE of a credential, not
    // the credential itself: the token has to be `active`
    // (star-auth/src/access_token.rs:148) and the developer key it belongs
    // to has to be `active` too (star-auth/src/access_token.rs:156-159).
    // Canvas writes that state when it revokes a credential
    // (`AccessToken#destroy`, app/models/access_token.rb:144-149;
    // `DeveloperKey#destroy`, app/models/developer_key.rb:141-147), so
    // the refresh has to carry it over.
    //
    // The key carries a second piece of state the auth reads as well:
    // `auto_expire_tokens` (star-auth/src/access_token.rs:161-166). A key
    // that auto-expires in the source and does not in the port is a token
    // the source refuses and the port still honours.
    let Some(pool) = port_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    star_db::run_migrations(&pool)
        .await
        .expect("migrate the port");

    let fixture = Fixture::new("revoked-credential");
    clean_port(&pool, &fixture).await;
    seed_source(&pool, &fixture).await;
    seed_port(&pool, &fixture).await;

    // The port's own credential: the token the port mints, hashed the way
    // the port hashes it (`hashed_token`, star-auth/src/access_token.rs:40).
    let secret = "refresh-integration-secret";
    let token = format!("refresh-fixture-live-token-{}", fixture.token_id);
    let crypted = star_auth::hashed_token(&token, secret);
    sqlx::query("UPDATE access_tokens SET developer_key_id = $2, crypted_token = $3 WHERE id = $1")
        .bind(fixture.token_id)
        .bind(fixture.key_id)
        .bind(&crypted)
        .execute(&pool)
        .await
        .expect("bind the port's token to its key");
    sqlx::query(
        "UPDATE developer_keys SET workflow_state = 'active', auto_expire_tokens = false \
         WHERE id = $1",
    )
    .bind(fixture.key_id)
    .execute(&pool)
    .await
    .expect("activate the port's own key");

    // Before the revocation the port's own token works.
    let before = star_auth::access_token::authenticate(&pool, secret, &token)
        .await
        .expect("authenticate before the revocation");
    assert!(
        before.is_some(),
        "the port's own token must work before the source revokes it"
    );

    // The source revokes the token and the key, the way Canvas does, and
    // its key auto-expires its tokens.
    sqlx::query(&format!(
        "UPDATE {schema}.access_tokens SET workflow_state = 'deleted' WHERE id = $1",
        schema = fixture.schema
    ))
    .bind(fixture.token_id)
    .execute(&pool)
    .await
    .expect("revoke the token at the source");
    sqlx::query(&format!(
        "UPDATE {schema}.developer_keys SET workflow_state = 'deleted', auto_expire_tokens = true \
         WHERE id = $1",
        schema = fixture.schema
    ))
    .bind(fixture.key_id)
    .execute(&pool)
    .await
    .expect("revoke the key at the source");

    let run = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(
        run.success,
        "the refresh must succeed, stdout: {}, stderr: {}",
        run.stdout, run.stderr
    );

    // The port's copy carries the revocation.
    let token_state: (String,) =
        sqlx::query_as("SELECT workflow_state FROM access_tokens WHERE id = $1")
            .bind(fixture.token_id)
            .fetch_one(&pool)
            .await
            .expect("read the port's token");
    assert_eq!(
        token_state.0, "deleted",
        "the revoked token must be marked in the port"
    );

    let key_state: (String, bool) = sqlx::query_as(
        "SELECT workflow_state, auto_expire_tokens FROM developer_keys WHERE id = $1",
    )
    .bind(fixture.key_id)
    .fetch_one(&pool)
    .await
    .expect("read the port's key");
    assert_eq!(
        key_state.0, "deleted",
        "the revoked key must be marked in the port"
    );
    assert!(
        key_state.1,
        "the key's auto_expire_tokens must be carried over: the port's \
         authentication reads it (star-auth/src/access_token.rs:161-166)"
    );

    // And the token does not work in the port any more.
    let after = star_auth::access_token::authenticate(&pool, secret, &token)
        .await
        .expect("authenticate after the revocation");
    assert!(
        after.is_none(),
        "a token the source revoked must not authenticate in the port"
    );

    clean_port(&pool, &fixture).await;
}

#[tokio::test]
async fn a_late_refresh_publishes_nothing_until_it_commits() {
    // A refresh that takes longer than the bound must not publish a
    // generation before it commits. The generation advances in the SAME
    // transaction as the mirrored rows, so a refresh that is still in
    // flight has published nothing at all: the ledger still shows the
    // previous generation, and the edge keeps deciding against a copy it
    // cannot vouch for.
    //
    // The refresh takes the scope's advisory lock before it reads
    // anything (refresh.rs), so holding that lock makes a refresh late
    // on purpose.
    let Some(pool) = port_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };
    star_db::run_migrations(&pool)
        .await
        .expect("migrate the port");

    let fixture = Fixture::new("late");
    clean_port(&pool, &fixture).await;
    seed_source(&pool, &fixture).await;
    seed_port(&pool, &fixture).await;

    // The first refresh establishes the ledger.
    let first = run_refresh(&source_url(&fixture.schema), &fixture.scope);
    assert!(
        first.success,
        "the first refresh must succeed, stdout: {}, stderr: {}",
        first.stdout, first.stderr
    );
    let before = generation(&pool, &fixture.scope)
        .await
        .expect("the generation row must exist");
    assert_eq!(
        before.0, 1,
        "the first refresh advanced the generation once"
    );

    // Hold the scope's lock: a refresh started now cannot commit.
    let mut holder = pool.begin().await.expect("begin the holder");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1)::bigint)")
        .bind(&fixture.scope)
        .execute(&mut *holder)
        .await
        .expect("take the scope's lock");

    // The refresh starts and waits for the lock.
    let mut child = spawn_refresh(&source_url(&fixture.schema), &fixture.scope);
    let mut waiting = false;
    for _ in 0..200 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let blocked: (bool,) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM pg_locks \
             WHERE locktype = 'advisory' AND NOT granted)",
        )
        .fetch_one(&pool)
        .await
        .expect("read the lock table");
        if blocked.0 {
            waiting = true;
            break;
        }
        if let Some(status) = child.try_wait().expect("poll the refresh") {
            panic!("the refresh finished before it could wait for the lock: {status}");
        }
    }
    assert!(waiting, "the refresh must be waiting for the scope's lock");

    // The ledger still shows the PREVIOUS generation: the refresh in
    // flight has published nothing.
    let during = generation(&pool, &fixture.scope)
        .await
        .expect("the generation row must exist");
    assert_eq!(
        during.0, before.0,
        "a refresh that is still in flight must not advance the generation"
    );
    assert_eq!(
        during.1, "ok",
        "the ledger must still carry the last successful refresh"
    );

    // Release the lock: the refresh commits.
    holder.rollback().await.expect("release the scope's lock");
    let run = wait_for_refresh(child).await;
    assert!(
        run.success,
        "the late refresh must succeed, stdout: {}, stderr: {}",
        run.stdout, run.stderr
    );

    let after = generation(&pool, &fixture.scope)
        .await
        .expect("the generation row must exist");
    assert_eq!(
        after.0,
        before.0 + 1,
        "the late refresh advances the generation exactly once, when it commits"
    );
    assert_eq!(after.1, "ok");

    clean_port(&pool, &fixture).await;
}
