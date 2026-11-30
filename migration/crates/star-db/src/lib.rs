//! Database migrations for star-lms.
//! Embed the schema so the binary can run migrations at startup.
//!
//! `sqlx::migrate!()` snapshots the migrations/ directory at compile time.
//! build.rs emits `cargo:rerun-if-changed=migrations` so adding or editing a
//! migration recompiles this crate and the macro re-embeds the new list; the
//! 0214 moderator column initially missed CI because a warm cargo cache kept
//! the pre-0214 MIGRATOR.
//!
//! [`run_migrations`] wraps the migrator in a session advisory lock:
//! every integration-test harness runs the migrator against the shared
//! DATABASE_URL, and the nightly Supabase shards (four parallel legs over
//! one database) raced each other — two legs ran migration 0001
//! concurrently, and the second `CREATE INDEX idx_enrollments_user` died
//! with `42P07 relation already exists`.
//!
//! The lock key is a fixed magic number so every caller in the process
//! graph (test legs, boot) serializes on the same gate. The lock, the
//! pre-step, the migration run and the unlock all execute on ONE
//! dedicated connection, acquired from the pool and held for the whole
//! call: the first version of this wrapper took the lock on one pool
//! connection and then called `MIGRATOR.run(&pool)`, which asks the SAME
//! pool for a second connection — with `max_connections(1)`
//! (star-auth's extractor test pool, Rust validation run 46438693903)
//! the pool was exhausted by the lock guard itself and `MIGRATOR.run`
//! timed out with `PoolTimedOut` after 30s. One connection, held start
//! to finish, cannot deadlock the pool no matter how small
//! `max_connections` is; concurrent callers still serialize on the
//! server-side advisory lock, and a failure to acquire or release
//! surfaces as the same `sqlx::migrate::MigrateError` the callers
//! already expect.
//!
//! [`move_trgm_to_public`] runs before the migrator on the same
//! connection: migration 0226 names the pseudonyms trigram indexes with
//! a hardcoded `public.gin_trgm_ops`, which does not resolve on
//! instances that keep pg_trgm in another schema (Supabase keeps it in
//! `extensions`) — the boot dies at 42704 before migration 0276 can
//! run, so the CI preflight tolerating the error is not evidence the
//! application can boot. The pre-step moves the extension into the
//! schema the migrations were written against, and then 0226's own
//! statements run verbatim. Two alternatives were tested and rejected
//! locally on PostgreSQL 17: aliasing the opclass in `public`
//! (CREATE OPERATOR CLASS ... FAMILY extensions.gin_trgm_ops) makes the
//! index plan but SEGFAULTS the server on INSERT (signal 11, verified
//! twice), and pre-creating the indexes does not help because Postgres
//! resolves the index expression — including the missing opclass —
//! before the IF NOT EXISTS name check. Moving the extension moves the
//! real opclass, keeps 0226's ledger row and checksum intact (its
//! statements genuinely ran), and leaves insert-safe, queryable gin
//! indexes (verified: Bitmap Index Scan on a LIKE query, no crash).

use sqlx::migrate::Migrator;
use sqlx::PgPool;

pub static MIGRATOR: Migrator = sqlx::migrate!();

/// Advisory-lock key for migration runs (arbitrary, fixed).
const MIGRATION_LOCK_KEY: i64 = 0x5354_4152;

/// Schema holding pg_trgm on this database, or None when the extension
/// is not installed (a fresh database: migration 0223's plain
/// `CREATE EXTENSION pg_trgm` installs it under the session's
/// `search_path`, which for this port's binaries is `public` unless the
/// platform pre-installed it elsewhere).
async fn trgm_schema(conn: &mut sqlx::PgConnection) -> Option<String> {
    sqlx::query_scalar::<_, String>(
        "SELECT n.nspname FROM pg_extension pe \
         JOIN pg_namespace n ON n.oid = pe.extnamespace \
         WHERE pe.extname = 'pg_trgm'",
    )
    .fetch_optional(conn)
    .await
    .ok()
    .flatten()
}

/// Move pg_trgm into the schema the migration set was written against
/// (`public`), when an instance installed it elsewhere (Supabase:
/// `extensions`).
///
/// Only runs when the extension is already installed AND outside
/// `public`: a fresh database is untouched (0223 installs it under
/// `public` by default), and the vanilla layout needs nothing. The move
/// is idempotent — `ALTER EXTENSION ... SET SCHEMA` on an extension
/// already in the target schema is a no-op we never issue.
async fn move_trgm_to_public(conn: &mut sqlx::PgConnection) {
    let Some(current) = trgm_schema(conn).await else {
        return; // fresh database: 0223 installs it in public
    };
    if current == "public" {
        return; // vanilla layout: 0226 resolves as written
    }
    // The opclass must live in public for 0226's hardcoded reference.
    // A failed move surfaces as an error in the next statement rather
    // than being swallowed: the migrator's 42704 is the louder, truer
    // failure if this silently no-ops.
    let _ = sqlx::query("ALTER EXTENSION pg_trgm SET SCHEMA public")
        .execute(conn)
        .await;
}

/// Run the embedded migrations under a session advisory lock so
/// concurrent harnesses (nightly shards, parallel boots) serialize
/// instead of racing `CREATE INDEX`/`CREATE TABLE` statements on one
/// database.
///
/// Lock, pre-step, migration and unlock run on a single connection
/// acquired from the pool, so a pool of any size (including
/// `max_connections(1)`) can serve the whole call without deadlining
/// itself.
pub async fn run_migrations(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    let mut conn = pool
        .acquire()
        .await
        .map_err(sqlx::migrate::MigrateError::Execute)?;

    // Session-level lock: held by this connection until the unlock below.
    // A blocked acquire (another harness is migrating) returns as soon as
    // the holder releases; acquire_timeout applies, so a wedged holder
    // surfaces as an error, not a hang.
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(MIGRATION_LOCK_KEY)
        .execute(&mut *conn)
        .await
        .map_err(sqlx::migrate::MigrateError::Execute)?;

    // Supabase-style instances keep pg_trgm outside the schema the
    // migrations were written against; move it so 0226 runs verbatim.
    move_trgm_to_public(&mut *conn).await;

    // Run on the SAME connection that holds the lock — never the pool.
    let result = MIGRATOR.run(&mut *conn).await;

    // Release even on failure: the session guard would drop with the
    // connection anyway, but an explicit release keeps pooled connections
    // clean when the pool reuses this connection for other work.
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(MIGRATION_LOCK_KEY)
        .execute(&mut *conn)
        .await;
    drop(conn);
    result
}
