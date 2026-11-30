//! Database migrations for star-lms.
//! Embed the schema so the binary can run migrations at startup.
//!
//! `sqlx::migrate!()` snapshots the migrations/ directory at compile time.
//! build.rs emits `cargo:rerun-if-changed=migrations` so adding or editing a
//! migration recompiles this crate and the macro re-embeds the new list; the
//! 0214 moderator column initially missed CI because a warm cargo cache kept
//! the pre-0214 MIGRATOR.
//!
//! [`run_migrations`] wraps [`MIGRATOR::run`] in a session advisory lock:
//! every integration-test harness runs the migrator against the shared
//! DATABASE_URL, and the nightly Supabase shards (four parallel legs over
//! one database) raced each other — two legs ran migration 0001
//! concurrently, and the second `CREATE INDEX idx_enrollments_user` died
//! with `42P07 relation already exists` (sqlx does take an advisory lock,
//! but per-`run` on separate pool connections only after 0.8; older
//! releases, and any interleaving with the checksum query, do not).
//! The lock key is a fixed magic number so every caller in the process
//! graph (test legs, boot) serializes on the same gate. Failures to take
//! the lock surface as the same `sqlx::migrate::MigrateError` the callers
//! already expect.

use sqlx::migrate::Migrator;
use sqlx::PgPool;

pub static MIGRATOR: Migrator = sqlx::migrate!();

/// Advisory-lock key for migration runs (arbitrary, fixed).
const MIGRATION_LOCK_KEY: i64 = 0x5354_4152;

/// Run the embedded migrations under a session advisory lock so
/// concurrent harnesses (nightly shards) serialize instead of racing
/// `CREATE INDEX`/`CREATE TABLE` statements on one database.
pub async fn run_migrations(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    // Take the session-level lock on a dedicated connection held for the
    // whole run: pool connections are per-test and released under us.
    let mut conn = pool
        .acquire()
        .await
        .map_err(|e| sqlx::migrate::MigrateError::Execute(e))?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(MIGRATION_LOCK_KEY)
        .execute(&mut *conn)
        .await
        .map_err(sqlx::migrate::MigrateError::Execute)?;
    let result = MIGRATOR.run(pool).await;
    // Release even on failure — the guard is `unlocked` on session end,
    // but an explicit release keeps pooled connections clean.
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(MIGRATION_LOCK_KEY)
        .execute(&mut *conn)
        .await;
    drop(conn);
    result
}
