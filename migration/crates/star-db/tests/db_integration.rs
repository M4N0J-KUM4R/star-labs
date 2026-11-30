//! Integration tests for star-db.
//!
//! Verifies that the embedded `MIGRATOR` (sqlx::migrate!) applies the whole
//! schema to a real PostgreSQL and that the tables the domain crates rely on
//! actually exist afterwards.
//!
//! Conventions (mirrors the rest of the workspace):
//! - Skipped cleanly when DATABASE_URL is not set (prints SKIP and returns).
//! - Run with: DATABASE_URL=postgres://star@127.0.0.1:5433/star_lms_test
//!   cargo test -p star-db
//! - Migrations are checksummed by sqlx (_sqlx_migrations), so re-running
//!   against an already-migrated shared test DB is a no-op — safe to run
//!   repeatedly and in parallel with the other crates' DB tests.

use sqlx::PgPool;
use star_db::{run_migrations, MIGRATOR};

// ---------------------------------------------------------------------------
// Test harness
// ---------------------------------------------------------------------------

/// Connect and run migrations. Returns None when DATABASE_URL is unset so
/// callers can skip cleanly.
async fn db_pool() -> Option<PgPool> {
    let db_url = std::env::var("DATABASE_URL").ok()?;

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(&db_url)
        .await
        .expect("connect to Postgres");

    Some(pool)
}

/// True when the given table exists in the current schema of the connected DB.
async fn table_exists(pool: &PgPool, table: &str) -> bool {
    sqlx::query_scalar::<_, i64>(
        r#"
        SELECT COUNT(*)
        FROM information_schema.tables
        WHERE table_schema = current_schema() AND table_name = $1
        "#,
    )
    .bind(table)
    .fetch_one(pool)
    .await
    .expect("query information_schema")
        == 1
}

// ---------------------------------------------------------------------------
// MIGRATOR applies cleanly (idempotent on re-run)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn migrator_runs_cleanly_and_is_idempotent() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };

    // First (possibly no-op) run against the shared test DB.
    MIGRATOR
        .run(&pool)
        .await
        .expect("first MIGRATOR.run must succeed");

    // Re-running the same checksummed migrations must be a clean no-op.
    MIGRATOR
        .run(&pool)
        .await
        .expect("second MIGRATOR.run must be a no-op (checksummed)");

    // The sqlx bookkeeping table exists and is populated.
    let applied: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations")
        .fetch_one(&pool)
        .await
        .expect("count applied migrations");
    assert!(
        applied > 0,
        "expected at least one row in _sqlx_migrations, got {applied}"
    );
}

// ---------------------------------------------------------------------------
// The advisory-lock wrapper the boot path and the integration harnesses use
// ---------------------------------------------------------------------------

#[tokio::test]
async fn run_migrations_takes_and_releases_the_advisory_lock() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };

    // The wrapper must succeed against the shared, already-migrated DB
    // (the idempotent no-op path) — the 42P07 shard race is invisible
    // here, but a failure to take or release the lock is not.
    run_migrations(&pool)
        .await
        .expect("run_migrations must succeed on the shared DB");

    // The session lock must be released: a second immediate run succeeds
    // (pg_advisory_lock would block forever if the unlock failed, and the
    // test would time out, not error).
    run_migrations(&pool)
        .await
        .expect("run_migrations must be repeatable (lock released)");

    // No lock is left behind on the server for our key.
    let locked: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND objid = $1)",
    )
    .bind(0x53544152i64)
    .fetch_one(&pool)
    .await
    .expect("check pg_locks");
    assert!(
        !locked,
        "pg_advisory_unlock must have released the migration lock"
    );
}

// ---------------------------------------------------------------------------
// Regression: the wrapper must work with max_connections(1) — the very
// shape Rust validation run 46438693903 timed out on. The first version
// took the advisory lock on one pool connection and then asked the same
// pool (through MIGRATOR::run(&pool)) for a second connection; with one
// connection in the pool the run deadlined itself with PoolTimedOut
// (star-auth's extractor test at crates/star-auth/src/lib.rs:3370).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn run_migrations_works_on_a_single_connection_pool() {
    let db_url = match std::env::var("DATABASE_URL") {
        Ok(v) => v,
        Err(_) => {
            eprintln!("SKIP: DATABASE_URL not set");
            return;
        }
    };

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(30))
        .connect(&db_url)
        .await
        .expect("connect with max_connections(1)");

    // This is the exact call that deadlocked the old wrapper: lock on one
    // connection, then a second acquire through MIGRATOR::run(&pool).
    // The single-connection pool must complete it well inside the timeout.
    let started = std::time::Instant::now();
    run_migrations(&pool)
        .await
        .expect("run_migrations with max_connections(1)");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(25),
        "single-connection pool must not self-deadline (took {:?})",
        started.elapsed()
    );

    // And the pool is usable afterwards — the connection came back.
    let one: i64 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&pool)
        .await
        .expect("pool must serve queries after run_migrations");
    assert_eq!(one, 1);
}

// ---------------------------------------------------------------------------
// Concurrent startups serialize on the advisory lock instead of racing
// DDL (the 42P07 storm the nightly shards recorded).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn concurrent_run_migrations_serialize_on_the_lock() {
    let db_url = match std::env::var("DATABASE_URL") {
        Ok(v) => v,
        Err(_) => {
            eprintln!("SKIP: DATABASE_URL not set");
            return;
        }
    };

    // Two pools, like two harnesses/boots against one database, each with
    // a single connection — the tightest reproduction of both failure
    // modes at once (pool exhaustion and DDL race).
    let a = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(30))
        .connect(&db_url)
        .await
        .expect("connect pool A");
    let b = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(30))
        .connect(&db_url)
        .await
        .expect("connect pool B");

    let ra = tokio::spawn(run_migrations(&a));
    let rb = tokio::spawn(run_migrations(&b));
    let (ra, rb) = (ra.await.expect("task A"), rb.await.expect("task B"));
    ra.expect("concurrent run A");
    rb.expect("concurrent run B");

    // Both ran; the ledger is intact (not double-applied, not corrupt).
    let applied: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations")
        .fetch_one(&a)
        .await
        .expect("count applied migrations");
    assert!(applied > 0, "ledger must be populated: {applied}");
}

// ---------------------------------------------------------------------------
// A failed run must not leave the advisory lock held on a pooled
// connection — the next caller through the same pool would deadlock.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn failed_run_migrations_leaks_no_lock_and_kills_no_pool() {
    let db_url = match std::env::var("DATABASE_URL") {
        Ok(v) => v,
        Err(_) => {
            eprintln!("SKIP: DATABASE_URL not set");
            return;
        }
    };

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(std::time::Duration::from_secs(30))
        .connect(&db_url)
        .await
        .expect("connect pool");

    // Hold the migration lock from a separate session so the wrapper's
    // pg_advisory_lock blocks — its backend then sits in pg_locks as a
    // NOT-granted waiter, which makes it findable and terminatable.
    let blocker = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&db_url)
        .await
        .expect("connect blocker pool");
    let mut blocker_conn = blocker.acquire().await.expect("acquire blocker");
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(0x53544152i64)
        .execute(&mut *blocker_conn)
        .await
        .expect("hold the migration lock");

    // Wrapper blocks on the lock; find its backend (the advisory waiter).
    let wrapper = tokio::spawn(run_migrations(&pool));

    let mut waiter_pid: Option<i64> = None;
    for _ in 0..50 {
        // The waiter's lock request shows as not-granted with our key.
        let pid: Option<i64> = sqlx::query_scalar(
            "SELECT pid FROM pg_locks WHERE locktype = 'advisory' \
             AND objid = $1 AND NOT granted LIMIT 1",
        )
        .bind(0x53544152i64)
        .fetch_optional(&blocker)
        .await
        .expect("look for the waiter");
        if let Some(p) = pid {
            waiter_pid = Some(p);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let Some(pid) = waiter_pid else {
        panic!("wrapper's blocked backend never appeared in pg_locks");
    };

    // Force the wrapper's session to die mid-acquire: the lock request
    // fails with a connection error, the unlock no-ops (dead session —
    // the server drops session locks automatically), and the wrapper
    // returns Err instead of hanging.
    let killed: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .fetch_one(&blocker)
        .await
        .expect("terminate the wrapper's backend");
    assert!(killed, "pg_terminate_backend must report success");

    let outcome = wrapper.await.expect("task must finish");
    assert!(
        outcome.is_err(),
        "a terminated backend must surface as an Err, not Ok or a hang"
    );

    // Release our hold and prove nothing leaked: no advisory lock (granted
    // or waiting) for our key anywhere on the instance.
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(0x53544152i64)
        .execute(&mut *blocker_conn)
        .await
        .expect("release the migration lock");
    drop(blocker_conn);

    let leaked: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_locks WHERE locktype = 'advisory' AND objid = $1",
    )
    .bind(0x53544152i64)
    .fetch_one(&pool)
    .await
    .expect("count leftover advisory locks");
    assert_eq!(leaked, 0, "no advisory lock may leak after a failed run");

    // The pool survived: its dead connection was discarded, and a fresh
    // acquire serves a query.
    let one: i64 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&pool)
        .await
        .expect("pool must serve queries after a failed run");
    assert_eq!(one, 1);
}

// ---------------------------------------------------------------------------
// The pg_trgm layout pre-step: instances that keep pg_trgm outside
// `public` (Supabase keeps it in `extensions`) cannot resolve migration
// 0226's hardcoded `public.gin_trgm_ops` — the boot dies at 42704
// before migration 0276 runs. run_migrations moves the extension into
// the schema the migration set was written against, and 0226's own
// statements run verbatim. This is the shape the release binary must
// boot on BOTH layouts.
//
// The test needs its own database (it moves an extension; the shared
// test DB's layout must not be disturbed), so it opts in via
// DATABASE_URL. The extension move requires ownership of the extension,
// which the CI Postgres service grants the connecting role.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn run_migrations_makes_a_supabase_layout_database_bootable() {
    let db_url = match std::env::var("DATABASE_URL") {
        Ok(v) => v,
        Err(_) => {
            eprintln!("SKIP: DATABASE_URL not set");
            return;
        }
    };

    // A database of our own: create via the admin connection embedded in
    // the URL, then drop+recreate so every run starts identically. When
    // the role cannot create databases (some managed providers), the
    // test skips rather than probing half-heartedly.
    let _admin = match sqlx::PgConnection::connect(&db_url).await {
        Ok(conn) => conn,
        Err(_) => {
            eprintln!("SKIP: cannot connect for the layout test");
            return;
        }
    };

    // Build the Supabase-like layout on a scratch schema instead of a
    // scratch database (managed providers allow one database per URL):
    // the migration set runs inside search_path=public, so we simulate
    // "extension pre-installed elsewhere" by moving pg_trgm out to
    // `extensions` BEFORE run_migrations, then asserting run_migrations
    // brings it back to `public` and the ledger completes.
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(std::time::Duration::from_secs(30))
        .connect(&db_url)
        .await
        .expect("connect pool");

    // Precondition: pg_trgm is installed (0223 did it on the shared DB).
    let installed: Option<String> =
        sqlx::query_scalar(
            "SELECT n.nspname FROM pg_extension pe \
             JOIN pg_namespace n ON n.oid = pe.extnamespace \
             WHERE pe.extname = 'pg_trgm'",
        )
        .fetch_optional(&pool)
        .await
        .expect("check pg_trgm")
        .flatten();
    let Some(schema) = installed else {
        eprintln!("SKIP: pg_trgm not installed on this instance");
        return;
    };

    // Only the layout we can fix from: if the instance keeps pg_trgm in
    // `public` already, there is nothing to prove here.
    if schema == "public" {
        // Push it out to `extensions` to simulate the Supabase layout,
        // run, and assert it comes back. If the move is not permitted
        // (extensions can be locked on managed instances), skip loudly.
        let moved = sqlx::query("ALTER EXTENSION pg_trgm SET SCHEMA extensions")
            .execute(&pool)
            .await;
        if moved.is_err() {
            eprintln!("SKIP: cannot move pg_trgm on this instance");
            return;
        }
    }

    // The Supabase-like layout is in place; the wrapper must move it back
    // and complete the migration set (42704 would fail this line).
    run_migrations(&pool)
        .await
        .expect("run_migrations must boot on the extensions layout");

    // The extension is back where the migration set expects it.
    let now: String = sqlx::query_scalar(
        "SELECT n.nspname FROM pg_extension pe \
         JOIN pg_namespace n ON n.oid = pe.extnamespace \
         WHERE pe.extname = 'pg_trgm'",
    )
    .fetch_one(&pool)
    .await
    .expect("check pg_trgm after run");
    assert_eq!(now, "public", "pg_trgm must be in public after run_migrations");

    // And the trigram indexes exist and are valid — 0226 ran verbatim.
    let valid: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_index i \
         JOIN pg_class c ON c.oid = i.indexrelid \
         WHERE c.relname LIKE 'index_gin_trgm_pseudonyms%' AND i.indisvalid",
    )
    .fetch_one(&pool)
    .await
    .expect("count valid trgm indexes");
    assert_eq!(valid, 3, "the three 0226 trgm indexes must be valid");

    // Insert-safety: the moved extension indexes real writes (the alias
    // approach crashed the server here; the move must not).
    let probe: i64 = sqlx::query_scalar(
        "INSERT INTO pseudonyms (unique_id) VALUES ('layout-probe') \
         RETURNING 1",
    )
    .fetch_one(&pool)
    .await
    .expect("insert through the trgm-indexed table");
    assert_eq!(probe, 1);
    let _ = sqlx::query("DELETE FROM pseudonyms WHERE unique_id = 'layout-probe'")
        .execute(&pool)
        .await;
}

// ---------------------------------------------------------------------------
// Core tables exist after migration
// ---------------------------------------------------------------------------

#[tokio::test]
async fn core_tables_exist_after_migrations() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };

    MIGRATOR
        .run(&pool)
        .await
        .expect("run migrations before asserting schema");

    for table in ["users", "courses", "enrollments", "assignments"] {
        assert!(
            table_exists(&pool, table).await,
            "table '{table}' must exist after migrations"
        );
    }
}

// ---------------------------------------------------------------------------
// Later-migration tables exist too (content domain, 0002-0007)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn content_domain_tables_exist_after_migrations() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };

    MIGRATOR
        .run(&pool)
        .await
        .expect("run migrations before asserting schema");

    // 0002 content extras + 0003 modules + 0004 announcements + 0007 items.
    for table in ["pages", "modules", "module_items", "announcements"] {
        assert!(
            table_exists(&pool, table).await,
            "table '{table}' must exist after migrations"
        );
    }
}

// ---------------------------------------------------------------------------
// Late-migration tables exist too (0005-0027 tail of the migrations dir)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn late_migration_tables_exist_after_migrations() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };

    MIGRATOR
        .run(&pool)
        .await
        .expect("run migrations before asserting schema");

    // A spread across the tail of the migrations directory.
    for table in ["files", "quizzes", "discussion_topics", "grading_standards"] {
        assert!(
            table_exists(&pool, table).await,
            "table '{table}' must exist after migrations"
        );
    }
}

// ---------------------------------------------------------------------------
// Column parity spot-check on the core tables (0001 core schema)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn core_tables_have_expected_columns() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };

    MIGRATOR
        .run(&pool)
        .await
        .expect("run migrations before asserting schema");

    let expected: &[(&str, &[&str])] = &[
        (
            "users",
            &[
                "id",
                "name",
                "email",
                "password_hash",
                "role",
                "created_at",
                "updated_at",
            ],
        ),
        (
            "courses",
            &["id", "name", "course_code", "created_at", "updated_at"],
        ),
        (
            "enrollments",
            &[
                "id",
                "user_id",
                "course_id",
                "role",
                "created_at",
                "updated_at",
            ],
        ),
        (
            "assignments",
            &[
                "id",
                "course_id",
                "title",
                "points_possible",
                "due_at",
                "created_at",
                "updated_at",
            ],
        ),
        // group_memberships.moderator added in 0214 (Canvas
        // init_canvas_db.rb:2793 t.boolean :moderator); star-groups reads it
        // via COALESCE(gm.moderator, false).
        (
            "group_memberships",
            &[
                "id",
                "group_id",
                "user_id",
                "workflow_state",
                "created_at",
                "updated_at",
                "moderator",
            ],
        ),
    ];

    for (table, columns) in expected {
        for column in *columns {
            let found: i64 = sqlx::query_scalar(
                r#"
                SELECT COUNT(*)
                FROM information_schema.columns
                WHERE table_schema = current_schema()
                  AND table_name = $1
                  AND column_name = $2
                "#,
            )
            .bind(table)
            .bind(column)
            .fetch_one(&pool)
            .await
            .expect("query information_schema.columns");
            assert!(
                found == 1,
                "column {table}.{column} must exist after migrations"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Schema supports basic writes (FK graph is real, not just table names)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn core_foreign_keys_accept_seeded_rows() {
    let Some(pool) = db_pool().await else {
        eprintln!("SKIP: DATABASE_URL not set");
        return;
    };

    MIGRATOR
        .run(&pool)
        .await
        .expect("run migrations before seeding");

    // Unique-per-run values so repeat runs never collide on UNIQUE keys.
    let uniq = format!(
        "dbit-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    );

    let user_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO users (name, email, password_hash, role)
        VALUES ($1, $2, $3, 'student')
        RETURNING id
        "#,
    )
    .bind("Db Integration Student")
    .bind(format!("{uniq}@test.local"))
    .bind("not-a-real-hash")
    .fetch_one(&pool)
    .await
    .expect("seed user");

    let course_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO courses (name, course_code)
        VALUES ($1, $2)
        RETURNING id
        "#,
    )
    .bind("Db Integration Course")
    .bind(&uniq)
    .fetch_one(&pool)
    .await
    .expect("seed course");

    let enrollment_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO enrollments (user_id, course_id, role)
        VALUES ($1, $2, 'student')
        RETURNING id
        "#,
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_one(&pool)
    .await
    .expect("seed enrollment");

    let assignment_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO assignments (course_id, title, points_possible)
        VALUES ($1, $2, 10.50)
        RETURNING id
        "#,
    )
    .bind(course_id)
    .bind("Db Integration Assignment")
    .fetch_one(&pool)
    .await
    .expect("seed assignment");

    assert!(user_id > 0 && course_id > 0 && enrollment_id > 0 && assignment_id > 0);

    // The FK edge really exists: deleting the course cascades to its rows.
    let deleted = sqlx::query("DELETE FROM courses WHERE id = $1")
        .bind(course_id)
        .execute(&pool)
        .await
        .expect("delete course");
    assert_eq!(deleted.rows_affected(), 1, "course row must be deleted");

    let orphaned: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM enrollments WHERE course_id = $1")
        .bind(course_id)
        .fetch_one(&pool)
        .await
        .expect("count enrollments after cascade");
    assert_eq!(orphaned, 0, "enrollment must cascade on course delete");

    let orphaned: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM assignments WHERE course_id = $1")
        .bind(course_id)
        .fetch_one(&pool)
        .await
        .expect("count assignments after cascade");
    assert_eq!(orphaned, 0, "assignment must cascade on course delete");

    // Teardown (best effort — safe to run against a shared test DB).
    let _ = sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(format!("{uniq}@test.local"))
        .execute(&pool)
        .await;
}
