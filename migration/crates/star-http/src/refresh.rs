//! The refresh: the producer of the port's freshness ledger.
//!
//! The port's database is a separate copy of the Canvas database, so the
//! copy drifts. This module is the only thing that moves it forward: it
//! reads the covered rows from the source and writes them into the port,
//! and it advances the generation row that the pilot edge reads — in the
//! SAME transaction as the final commit of those rows. A crash therefore
//! cannot leave a fresh generation over stale rows: either the rows and the
//! generation are committed together, or neither is.
//!
//! # The form
//!
//! The refresh is a mode of the existing binary, not a second binary: the
//! release upload stages `star-http` and `star-worker` from one SHA, and a
//! third artifact is a bigger change than the pilot needs. The form is the
//! SUBCOMMAND
//!
//! ```text
//! star-http refresh --source-database-url <url> [--scope <name>] [--source-id <id>]
//! ```
//!
//! There is no `--refresh` flag: the server mode refuses an argument it
//! does not recognise, so the two can never be confused. The refresh
//! short-circuits before the server binds a port.
//!
//! `--source-database-url` is required. `--scope` defaults to `default`.
//! `--source-id` defaults to a derived identity of the source — the host,
//! the port and the database name, never the credentials.
//!
//! # What is mirrored
//!
//! The mirrored set covers exactly what the pilot listing's authorization
//! depends on. The columns copied per table are:
//!
//! | table | columns |
//! |---|---|
//! | `accounts` | `id`, `name`, `parent_account_id`, `workflow_state`, `settings` |
//! | `users` | `id`, `last_logged_out` |
//! | `account_users` | `id`, `account_id`, `user_id`, `role` |
//! | `courses` | `id`, `account_id`, `workflow_state`, `name`, `course_code`, `sis_source_id`, `integration_id`, `sis_batch_id` |
//! | `course_sections` | `id`, `course_id`, `name`, `workflow_state` |
//! | `enrollments` | `id`, `user_id`, `course_id`, `type`, `workflow_state`, `limit_privileges_to_course_section` |
//! | `role_overrides` | `id`, `permission`, `enabled`, `locked`, `context_type`, `context_id`, `role_id` |
//! | `access_tokens` | `id`, `user_id`, `workflow_state`, `expires_at`, `permanent_expires_at`, `last_used_at` |
//!
//! Every column above exists in Canvas' own schema (`db/migrate/
//! 20101210192618_init_canvas_db.rb`), so the source can be read for it.
//! The port's own extra columns — `users.email`, `users.password_hash`,
//! `users.role`, `enrollments.role_id` — have no Canvas counterpart and are
//! never written: the port keeps what it has.
//!
//! Two tables are mirrored onto the rows the port already has, and are
//! never inserted:
//!
//! * `users` — the port's user rows carry the port's own credentials
//!   (`email`, `password_hash`), which the source has no column for. Only
//!   the revocation marker `last_logged_out` is copied, and a revocation
//!   the port already applied is kept: the marker never moves backwards.
//!   The source's `workflow_state` is read as well, but only to decide
//!   the marker: a user the source DELETED has no sessions left, so the
//!   marker moves to now and every token the port issued before that
//!   instant stops working.
//! * `access_tokens` — Canvas stores `crypted_token`, while the port's
//!   `token` column holds the port's own credential and is `NOT NULL`.
//!   Only the revocation state (and the expiry) is copied, and a token the
//!   port revoked stays revoked. The developer key is not copied either:
//!   the port's token belongs to the port's own key.
//!
//! # Remove, or mark revoked
//!
//! Canvas deletes most of these rows SOFTLY: a row that is gone from the
//! source's live scope is still there with a state that says it is not
//! live. The port's copy has to end up in the same state, and the way it
//! does that depends on what the port's own authorization reads:
//!
//! | table | Canvas deletes it | the port's copy |
//! |---|---|---|
//! | `enrollments` | softly (`Enrollment#destroy`, app/models/enrollment.rb:957-959) | the row stays and is marked: the port's permission layer reads `enrollments.workflow_state` (star-permissions/src/check.rs:189) and a marked enrollment grants nothing (star-permissions/src/rules.rs:311) |
//! | `account_users` | softly (`AccountUser#destroy`, app/models/account_user.rb:72-76) | the row is REMOVED: the port's permission layer reads `account_users` without a state column (star-permissions/src/check.rs:133-141), so a row the port keeps is a row the port still honours |
//! | `role_overrides` | HARDLY (no `destroy` override in app/models/role_override.rb, and the table has no `workflow_state` column at all: db/migrate/20101210192618_init_canvas_db.rb:4537-4549) | the row is REMOVED: there is no state to mark |
//! | `users` | softly (`User#destroy`, app/models/user.rb:1248-1254) | the row stays — the port's users are the port's own — and the revocation marker `last_logged_out` moves (Canvas stamps it in `User#stamp_logout_time!`, app/models/user.rb:3856-3858) |
//! | `access_tokens` | softly (`AccessToken#destroy`, app/models/access_token.rb:144-149) | the row stays and is marked: the row is the PORT's own credential, and the port's auth reads the token's state (star-auth/src/access_token.rs:148) |
//! | `developer_keys` | softly (`DeveloperKey#destroy`, app/models/developer_key.rb:141-147) | the row stays and is marked: the key is the port's own, and the port's auth reads its state (star-auth/src/access_token.rs:158) |
//!
//! The developer key carries a second piece of state the port's auth reads:
//! `auto_expire_tokens`. A token whose key auto-expires is refused once its
//! `expires_at` has passed (star-auth/src/access_token.rs:161-166), and
//! Canvas refuses it the same way (`AccessToken#expired?`,
//! app/models/access_token.rb:304-310). The flag is copied as it stands,
//! because Canvas wants it respected the moment it is switched off
//! (app/models/access_token.rb:306-308).
//!
//! The rule behind the table: a row the port's authorization can see a
//! marker on is MARKED, and a row it cannot is REMOVED. Removing is never
//! the wrong choice for a grant — a row the port does not hold grants
//! nothing — and marking is never the wrong choice for a row the port's
//! authorization reads the marker of.
//!
//! A row the port cannot hold is skipped rather than half-written: the
//! foreign keys the port declares (`enrollments.user_id`, `courses.
//! account_id`, …) are checked before the row is written, and a row the
//! port does not have is a row the port cannot honour — so skipping it
//! cannot over-grant. The refresh counts the rows it skipped and prints
//! the count, so an operator can see how much of the source the port
//! holds.
//!
//! Where the port's column is NOT NULL and the source's is nullable, the
//! port's own default stands for the missing value (`workflow_state`,
//! `enabled`, `locked`, `settings`,
//! `limit_privileges_to_course_section`), so a row the source left empty
//! does not fail the refresh over a column the authorization does not
//! depend on.
//!
//! The refresh is idempotent: the rows are written by their primary key,
//! so running it twice does not duplicate anything.

use std::fmt;
use std::time::Duration;

use sqlx::postgres::{PgPoolOptions, PgRow};
use sqlx::{PgPool, Postgres, Row, Transaction};

/// How many rows are read from the source and written to the port per round
/// trip. The rows are read in keyset pages so a large table does not have
/// to fit in memory at once.
const BATCH: i64 = 1_000;

/// How long the source pool waits for a connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The scope a refresh writes when the caller names none.
const DEFAULT_SCOPE: &str = "default";

/// One mirrored table.
struct Mirror {
    /// The table's name, the same on both sides.
    table: &'static str,
    /// The columns copied, in order.
    columns: &'static [&'static str],
    /// The expression a column's value is read with, when the plain column
    /// is not enough.
    ///
    /// `{source}` is the row being copied and `{target}` the row being
    /// written. Two things need an expression:
    ///
    /// * the port's column is NOT NULL and the source's is nullable, so
    ///   the port's own default stands for the missing value;
    /// * a revocation is sticky in the port, so the port never hands back
    ///   a permission it took away.
    expressions: &'static [(&'static str, &'static str)],
    /// The condition a row must meet in the port to be written at all.
    ///
    /// The port's rows carry columns the source has no counterpart for, so
    /// a row the port cannot hold is a row the port does not have.
    requires: Option<&'static str>,
    /// Whether a row the port does not have is created.
    insert: bool,
    /// Whether a row the SOURCE no longer has is removed from the port.
    ///
    /// This is the difference between a copy and a mirror. A copy only
    /// writes what it sees, so a row deleted at the source stays in the
    /// port forever -- and the port would keep honouring a permission the
    /// source of truth took away.
    ///
    /// It is on for the tables that carry ACCESS: an enrollment, an
    /// account membership, a role override. It is off for the tables
    /// whose rows are the spine -- accounts, users, courses, sections --
    /// because removing one of those cascades, and a revocation is
    /// expressed by the access rows, not by the spine.
    ///
    /// It is also off for the tables that carry the STATE OF A CREDENTIAL
    /// -- access tokens and developer keys -- because those rows are the
    /// PORT's own credential, not the source's: the port mints its own
    /// tokens and owns its own keys, and a refresh that removed them
    /// would take the port's own credential with it. Their revocation is
    /// expressed by the state the mirror copies, which is the same thing
    /// Canvas does (Canvas soft-deletes a token and a key: see
    /// `app/models/access_token.rb` and `app/models/developer_key.rb`).
    reconcile: bool,
}

/// The mirrored set: the tables the pilot listing's authorization depends
/// on, and the columns copied from each. See the module doc for why.
const MIRRORED: &[Mirror] = &[
    Mirror {
        table: "accounts",
        columns: &[
            "id",
            "name",
            "parent_account_id",
            "workflow_state",
            "settings",
        ],
        expressions: &[
            (
                "workflow_state",
                "COALESCE({source}.workflow_state, 'active')",
            ),
            ("settings", "COALESCE({source}.settings, '{}'::jsonb)"),
        ],
        requires: None,
        insert: true,
        reconcile: false,
    },
    Mirror {
        table: "users",
        columns: &["id", "last_logged_out"],
        expressions: &[(
            "last_logged_out",
            // The user's revocation marker. Canvas stamps it when it
            // revokes the user's sessions (`User#stamp_logout_time!`,
            // app/models/user.rb:3856-3858) and refuses every session
            // issued before it (`lib/authentication_methods.rb:209`); the
            // port does the same with the same column
            // (star-auth/src/lib.rs:272-284).
            //
            // A user Canvas DELETED is a second way to revoke: Canvas
            // soft-deletes the row (`User#destroy`, app/models/user.rb:
            // 1248-1254, `workflow_state = 'deleted'`), and the sessions
            // of a deleted user are gone with it. The port's users are
            // the port's own (they carry the port's credentials), so the
            // row stays -- but the marker moves to now, and every token
            // the port issued before that instant stops working.
            //
            // The marker never moves backwards: a revocation the port
            // already applied is kept.
            "CASE WHEN {source}.workflow_state = 'deleted' \
             THEN GREATEST({target}.last_logged_out, now()) \
             ELSE GREATEST({target}.last_logged_out, {source}.last_logged_out) END",
        )],
        requires: None,
        insert: false,
        reconcile: false,
    },
    // The account membership. Canvas soft-deletes a membership
    // (`AccountUser#destroy`, app/models/account_user.rb:72-76) and its
    // live scope is the memberships that are not deleted
    // (`AccountUser.active`, app/models/account_user.rb:51) -- so the
    // source's live memberships are what the port mirrors, and a
    // membership the source revoked is removed from the port's copy by
    // the reconciliation. See `source_filter` for why the membership is
    // removed rather than marked.
    Mirror {
        table: "account_users",
        columns: &["id", "account_id", "user_id", "role"],
        expressions: &[("role", "COALESCE({source}.role, 'admin')")],
        requires: Some("EXISTS (SELECT 1 FROM users u WHERE u.id = s.user_id)"),
        insert: true,
        reconcile: true,
    },
    Mirror {
        table: "courses",
        columns: &[
            "id",
            "account_id",
            "workflow_state",
            "name",
            "course_code",
            "sis_source_id",
            "integration_id",
            "sis_batch_id",
        ],
        expressions: &[(
            "workflow_state",
            "COALESCE({source}.workflow_state, 'available')",
        )],
        requires: Some("EXISTS (SELECT 1 FROM accounts a WHERE a.id = s.account_id)"),
        insert: true,
        reconcile: false,
    },
    Mirror {
        table: "course_sections",
        columns: &["id", "course_id", "name", "workflow_state"],
        expressions: &[(
            "workflow_state",
            "COALESCE({source}.workflow_state, 'active')",
        )],
        requires: Some("EXISTS (SELECT 1 FROM courses c WHERE c.id = s.course_id)"),
        insert: true,
        reconcile: false,
    },
    Mirror {
        table: "enrollments",
        columns: &[
            "id",
            "user_id",
            "course_id",
            "type",
            "workflow_state",
            "limit_privileges_to_course_section",
        ],
        expressions: &[
            (
                "workflow_state",
                "COALESCE({source}.workflow_state, 'active')",
            ),
            (
                "limit_privileges_to_course_section",
                "COALESCE({source}.limit_privileges_to_course_section, false)",
            ),
        ],
        requires: Some(
            "EXISTS (SELECT 1 FROM users u WHERE u.id = s.user_id) \
             AND EXISTS (SELECT 1 FROM courses c WHERE c.id = s.course_id)",
        ),
        insert: true,
        reconcile: true,
    },
    Mirror {
        table: "role_overrides",
        columns: &[
            "id",
            "permission",
            "enabled",
            "locked",
            "context_type",
            "context_id",
            "role_id",
        ],
        expressions: &[
            ("context_type", "COALESCE({source}.context_type, 'Account')"),
            ("enabled", "COALESCE({source}.enabled, true)"),
            ("locked", "COALESCE({source}.locked, false)"),
        ],
        requires: None,
        insert: true,
        reconcile: true,
    },
    Mirror {
        table: "access_tokens",
        columns: &[
            "id",
            "user_id",
            "workflow_state",
            "expires_at",
            "permanent_expires_at",
            "last_used_at",
        ],
        expressions: &[(
            "workflow_state",
            "CASE WHEN {target}.workflow_state = 'deleted' THEN 'deleted' \
             ELSE COALESCE({source}.workflow_state, 'active') END",
        )],
        requires: None,
        insert: false,
        // The port's own token is never removed by a refresh: it is the
        // port's credential, not the source's row. Its revocation is the
        // state the mirror copies.
        reconcile: false,
    },
    // The developer key's STATE, and not its credential: the port mints its
    // own api_key, and a key the source revoked has to stop working here
    // too. The key is not created -- the port owns its keys -- so the row
    // is only updated, and only where the port already has it.
    //
    // `auto_expire_tokens` travels with it, because the port's own
    // authentication READS it: a token whose key auto-expires is refused
    // once its `expires_at` has passed (star-auth/src/access_token.rs:
    // 161-166), and Canvas refuses it the same way
    // (`AccessToken#expired?`, app/models/access_token.rb:304-310). A key
    // that auto-expires in the source and does not in the port is a token
    // the source refuses and the port still honours.
    //
    // The flag is copied as it stands, the way Canvas reads it: Canvas
    // wants the flag being switched OFF to be respected at once
    // (app/models/access_token.rb:306-308), so a sticky copy would be a
    // behaviour the source does not have.
    Mirror {
        table: "developer_keys",
        columns: &["id", "workflow_state", "visible", "auto_expire_tokens"],
        expressions: &[(
            "workflow_state",
            "CASE WHEN {target}.workflow_state = 'deleted' THEN 'deleted' \
             ELSE COALESCE({source}.workflow_state, 'active') END",
        )],
        requires: Some("EXISTS (SELECT 1 FROM developer_keys k WHERE k.id = s.id)"),
        insert: false,
        // The port's own key is never removed by a refresh, for the same
        // reason its token is not: the port owns its keys.
        reconcile: false,
    },
];

/// Why a refresh could not run.
#[derive(Debug)]
pub enum RefreshError {
    /// The arguments are wrong.
    Usage(String),
    /// The source could not be read, or the port could not be written.
    Failed(String),
}

impl fmt::Display for RefreshError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(message) => write!(formatter, "refresh: {message}"),
            Self::Failed(message) => write!(formatter, "refresh: {message}"),
        }
    }
}

impl std::error::Error for RefreshError {}

/// The refresh's arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefreshArgs {
    /// The source database. Required.
    pub source_database_url: String,
    /// The freshness scope the generation row belongs to.
    pub scope: String,
    /// The provenance of the source.
    pub source_id: String,
}

impl RefreshArgs {
    /// Parse the arguments that follow the `refresh` subcommand.
    ///
    /// Both `--flag value` and `--flag=value` are accepted.
    pub fn parse(args: &[String]) -> Result<Self, RefreshError> {
        let mut source_database_url: Option<String> = None;
        let mut scope: Option<String> = None;
        let mut source_id: Option<String> = None;

        let mut index = 0;
        while index < args.len() {
            let argument = args[index].as_str();
            let (name, inline) = match argument.split_once('=') {
                Some((name, value)) => (name, Some(value.to_string())),
                None => (argument, None),
            };
            let mut take_value = |name: &str| -> Result<String, RefreshError> {
                match inline.clone() {
                    Some(value) => Ok(value),
                    None => {
                        index += 1;
                        args.get(index)
                            .cloned()
                            .ok_or_else(|| RefreshError::Usage(format!("{name} needs a value")))
                    }
                }
            };
            match name {
                "--source-database-url" => {
                    source_database_url = Some(take_value("--source-database-url")?);
                }
                "--scope" => {
                    scope = Some(take_value("--scope")?);
                }
                "--source-id" => {
                    source_id = Some(take_value("--source-id")?);
                }
                other => {
                    return Err(RefreshError::Usage(format!(
                        "unknown argument `{other}`; the refresh takes \
                         --source-database-url, --scope and --source-id"
                    )));
                }
            }
            index += 1;
        }

        let source_database_url = source_database_url
            .filter(|url| !url.trim().is_empty())
            .ok_or_else(|| {
                RefreshError::Usage(
                    "--source-database-url is required and must not be empty".to_string(),
                )
            })?;
        let scope = scope
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_SCOPE.to_string());
        let source_id = source_id
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| derive_source_id(&source_database_url));

        Ok(Self {
            source_database_url,
            scope,
            source_id,
        })
    }
}

/// The identity of the source, derived from its connection string.
///
/// The host, the port and the database name: enough to say which source a
/// generation came from, and nothing that could be a credential.
fn derive_source_id(url: &str) -> String {
    let without_scheme = url.rsplit("://").next().unwrap_or(url);
    let without_credentials = without_scheme
        .rsplit('@')
        .next()
        .unwrap_or(without_scheme)
        .split('?')
        .next()
        .unwrap_or(without_scheme);
    if without_credentials.is_empty() {
        "unknown-source".to_string()
    } else {
        without_credentials.to_string()
    }
}

/// What a refresh committed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefreshOutcome {
    /// The scope the generation row belongs to.
    pub scope: String,
    /// The generation the refresh committed.
    pub generation: i64,
    /// How many rows were mirrored.
    pub rows: i64,
    /// How many rows were REMOVED because the source no longer has them.
    ///
    /// This is the reconciliation, and it is the number an operator reads
    /// to see that a revocation reached the port: a refresh that removed
    /// nothing removed nothing because nothing was revoked.
    pub removed: i64,
    /// How many rows the source has that the PORT could not hold.
    ///
    /// A row the port has no entity for is a row the port does not have,
    /// so it carries no grant and skipping it cannot over-grant. The count
    /// is published so an operator can see how much of the source the port
    /// holds, and a refresh that skipped rows has still covered its scope:
    /// every row the port CAN hold was written.
    pub skipped: i64,
    /// The provenance of the source.
    pub source_id: String,
}

impl RefreshOutcome {
    /// The one line the refresh prints.
    ///
    /// It carries the scope, the generation, the row count, how many rows
    /// the reconciliation removed, how many rows the port could not hold,
    /// and the source's identity — never a password, a token or a
    /// connection string.
    pub fn summary(&self) -> String {
        format!(
            "scope={} generation={} rows={} removed={} skipped={} source_id={}",
            self.scope, self.generation, self.rows, self.removed, self.skipped, self.source_id
        )
    }
}

/// Run the refresh: mirror the covered rows and advance the generation.
pub async fn run(args: &RefreshArgs, port_pool: &PgPool) -> Result<RefreshOutcome, RefreshError> {
    let source_pool = connect_source(&args.source_database_url).await?;
    match mirror(&source_pool, port_pool, args).await {
        Ok(outcome) => Ok(outcome),
        Err(error) => {
            // The generation was not advanced, so the port stays as stale as
            // it was. Say so in the ledger too: the edge then reports the
            // failure instead of waiting for the bound to expire.
            mark_failed(port_pool, &args.scope, &args.source_id).await;
            Err(error)
        }
    }
}

/// Open the source pool.
async fn connect_source(url: &str) -> Result<PgPool, RefreshError> {
    PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(CONNECT_TIMEOUT)
        .connect(url)
        .await
        .map_err(|error| {
            RefreshError::Failed(format!(
                "the source could not be reached: {}",
                redact(&error.to_string(), url)
            ))
        })
}

/// Mirror the covered rows and advance the generation, in one transaction.
///
/// The generation is advanced in the same transaction as the final commit
/// of the mirrored rows, so a crash can never leave a fresh generation over
/// stale rows.
pub async fn mirror(
    source_pool: &PgPool,
    port_pool: &PgPool,
    args: &RefreshArgs,
) -> Result<RefreshOutcome, RefreshError> {
    let mut transaction = port_pool.begin().await.map_err(|error| {
        RefreshError::Failed(format!(
            "the port could not be written: {}",
            redact(&error.to_string(), &args.source_database_url)
        ))
    })?;

    // Serialize the refreshes of one scope: two of them running at once
    // must not both claim the same generation.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1)::bigint)")
        .bind(&args.scope)
        .execute(&mut *transaction)
        .await
        .map_err(|error| RefreshError::Failed(format!("the scope could not be locked: {error}")))?;

    // The source is read inside ONE transaction, at REPEATABLE READ, so
    // the whole refresh sees a single snapshot of it. Without that, a row
    // deleted between two pages could be copied on one page and deleted
    // by the reconciliation on the next -- the mirror would flap instead
    // of converging.
    let mut source = source_pool.begin().await.map_err(|error| {
        RefreshError::Failed(format!(
            "the source could not be read: {}",
            redact(&error.to_string(), &args.source_database_url)
        ))
    })?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *source)
        .await
        .map_err(|error| {
            RefreshError::Failed(format!(
                "the source could not be read consistently: {}",
                redact(&error.to_string(), &args.source_database_url)
            ))
        })?;

    let mut rows = 0;
    let mut removed_rows = 0i64;
    let mut skipped_rows = 0i64;
    let mut cluster = SeenIds::default();
    for mirror in MIRRORED {
        let (mirrored, seen, skipped) = mirror_table(
            &mut source,
            &mut transaction,
            mirror,
            &args.source_database_url,
        )
        .await?;
        rows += mirrored;
        skipped_rows += skipped;
        cluster.record(mirror.table, &seen);

        if mirror.reconcile {
            // The rows the source no longer has are REMOVED from the port.
            // Without this a revoked enrollment stays in the port's copy
            // and the port keeps honouring it, and the refresh still
            // publishes the generation as fresh.
            let removed = reconcile_table(&mut transaction, mirror, &seen, &cluster).await?;
            if removed > 0 {
                removed_rows += removed;
            }
        }
    }

    // The source transaction only ever read. Rolling it back ends the
    // snapshot the reconciliation was decided against.
    source.rollback().await.ok();

    let generation = advance_generation(&mut transaction, &args.scope, &args.source_id).await?;

    transaction.commit().await.map_err(|error| {
        RefreshError::Failed(format!(
            "the mirrored rows could not be committed: {}",
            redact(&error.to_string(), &args.source_database_url)
        ))
    })?;

    Ok(RefreshOutcome {
        scope: args.scope.clone(),
        generation,
        rows,
        removed: removed_rows,
        skipped: skipped_rows,
        source_id: args.source_id.clone(),
    })
}

/// Mirror one table: read the source's rows in keyset pages and write them
/// into the port.
async fn mirror_table(
    source: &mut Transaction<'_, Postgres>,
    transaction: &mut Transaction<'_, Postgres>,
    mirror: &Mirror,
    source_database_url: &str,
) -> Result<(i64, Vec<i64>, i64), RefreshError> {
    let mut selected: Vec<&str> = mirror.columns.to_vec();
    selected.extend_from_slice(source_columns(mirror.table));
    let read_sql = format!(
        "SELECT t.id, to_jsonb(t) FROM (SELECT {columns} FROM {table} WHERE id > $1{filter} ORDER BY id LIMIT $2) t",
        columns = selected.join(", "),
        table = mirror.table,
        filter = source_filter(mirror.table)
            .map(|filter| format!(" AND {filter}"))
            .unwrap_or_default(),
    );
    let write_sql = write_sql(mirror);

    let mut last_id: i64 = 0;
    let mut mirrored: i64 = 0;
    let mut skipped: i64 = 0;
    let mut seen: Vec<i64> = Vec::new();
    loop {
        let rows: Vec<PgRow> = sqlx::query(&read_sql)
            .bind(last_id)
            .bind(BATCH)
            .fetch_all(&mut **source)
            .await
            .map_err(|error| {
                RefreshError::Failed(format!(
                    "{} could not be read from the source: {}",
                    mirror.table,
                    redact(&error.to_string(), source_database_url)
                ))
            })?;
        if rows.is_empty() {
            break;
        }
        let mut payload = Vec::with_capacity(rows.len());
        for row in &rows {
            let id: i64 = row.try_get("id").map_err(|error| {
                RefreshError::Failed(format!("{} was read with no id: {error}", mirror.table))
            })?;
            last_id = id;
            seen.push(id);
            let json: serde_json::Value = row.try_get("to_jsonb").map_err(|error| {
                RefreshError::Failed(format!("{} was read with no row: {error}", mirror.table))
            })?;
            payload.push(json);
        }
        let written = sqlx::query(&write_sql)
            .bind(serde_json::Value::Array(payload))
            .execute(&mut **transaction)
            .await
            .map_err(|error| {
                RefreshError::Failed(format!(
                    "{} could not be written to the port: {}",
                    mirror.table,
                    redact(&error.to_string(), source_database_url)
                ))
            })?;
        // The rows the port could not hold. A row the port has no entity
        // for is a row the port does not have, so it carries no grant:
        // skipping it cannot over-grant. The count is published, so an
        // operator can see how much of the source the port holds.
        skipped += rows.len() as i64 - written.rows_affected() as i64;
        mirrored += rows.len() as i64;
    }
    Ok((mirrored, seen, skipped))
}

/// The ids the source holds, per table.
#[derive(Debug, Default)]
struct SeenIds {
    accounts: Vec<i64>,
    users: Vec<i64>,
    courses: Vec<i64>,
}

impl SeenIds {
    /// Record the ids a table's rows have.
    fn record(&mut self, table: &str, ids: &[i64]) {
        match table {
            "accounts" => self.accounts.extend_from_slice(ids),
            "users" => self.users.extend_from_slice(ids),
            "courses" => self.courses.extend_from_slice(ids),
            _ => {}
        }
    }
}

/// The condition a source row must meet to be part of the port's LIVE set.
///
/// A row the source still holds but has revoked is not a row the port may
/// keep honouring, and the two ways of saying so are not the same for every
/// table:
///
/// * where the port's own authorization reads a revocation marker, the row
///   stays in the port's copy and the marker is copied with it -- an
///   enrollment the source soft-deleted keeps its row with
///   `workflow_state = 'deleted'`, and the port's permission layer reads
///   that column (star-permissions/src/check.rs:189 and
///   star-permissions/src/rules.rs:154-160), so the revoked grant grants
///   nothing;
/// * where the port's authorization does NOT read a marker, the row has to
///   GO, because a row the port still holds is a row the port still
///   honours. An account membership is that case: the port's permission
///   layer reads `account_users` without a state column
///   (star-permissions/src/check.rs:133-141), so a membership the source
///   revoked is removed from the port's copy instead of marked.
///
/// Canvas' own live scope is the rule this follows: a membership the
/// source revoked is not one of its active memberships
/// (`AccountUser.active`, app/models/account_user.rb:51), and the port's
/// copy holds the source's live memberships.
fn source_filter(table: &str) -> Option<&'static str> {
    match table {
        // Canvas' own live scope for a membership:
        // `scope :active, -> { where.not(workflow_state: "deleted") }`
        // (app/models/account_user.rb:51).
        "account_users" => Some("workflow_state <> 'deleted'"),
        _ => None,
    }
}

/// The columns read from the source that are NOT written to the port.
///
/// A column can be needed to decide what is written without being a
/// column the port has: the source's `users.workflow_state` says the
/// source deleted the user, and the port writes that fact into the
/// revocation marker it enforces.
fn source_columns(table: &str) -> &'static [&'static str] {
    match table {
        "users" => &["workflow_state"],
        _ => &[],
    }
}

/// The condition a port row must meet for the reconciliation to consider
/// it at all.
///
/// The reconciliation removes the rows the SOURCE no longer has. Without a
/// condition it would remove every row in the port's table that the
/// source does not have -- including the rows that belong to another
/// cluster, another tenant or another scope. The condition ties a row to
/// the source's OWN cluster: the accounts, users and courses the source
/// holds. A row outside that cluster is never touched.
fn reconcile_scope(table: &str) -> Option<&'static str> {
    // $2 is the source's accounts, $3 its users, $4 its courses.
    match table {
        "enrollments" => Some("(course_id = ANY($4) OR user_id = ANY($3))"),
        "account_users" => Some("(user_id = ANY($3) OR account_id = ANY($2))"),
        // A role override hangs on a CONTEXT, not on a user: the port's
        // table has (context_type, context_id, role_id, permission) and no
        // user_id or course_id at all.
        "role_overrides" => Some(
            "((context_type = 'Account' AND context_id = ANY($2)) \
             OR (context_type = 'Course' AND context_id = ANY($4)) \
             OR (context_type = 'User' AND context_id = ANY($3)))",
        ),
        // The access tokens and the developer keys are not reconciled: the
        // rows are the PORT's own credential, and a refresh that removed
        // them would take the port's own credential with it. Their
        // revocation is the state the mirror copies.
        _ => None,
    }
}

/// Remove the port's rows of this table that the source no longer has.
///
/// The ids are the ones the consistent source snapshot held. A row in the
/// port that is not among them was deleted at the source, and it is
/// removed -- because a row the source of truth took away is a row the
/// port must stop honouring.
async fn reconcile_table(
    transaction: &mut Transaction<'_, Postgres>,
    mirror: &Mirror,
    seen: &[i64],
    cluster: &SeenIds,
) -> Result<i64, RefreshError> {
    let scope = match reconcile_scope(mirror.table) {
        Some(scope) => scope,
        // A table with no scope of its own is not reconciled: removing a
        // row that cannot be attributed to the source's cluster would
        // remove somebody else's row.
        None => return Ok(0),
    };
    let result = sqlx::query(&format!(
        "DELETE FROM {table} WHERE NOT (id = ANY($1)) AND {scope}",
        table = mirror.table
    ))
    .bind(seen)
    .bind(&cluster.accounts)
    .bind(&cluster.users)
    .bind(&cluster.courses)
    .execute(&mut **transaction)
    .await
    .map_err(|error| {
        RefreshError::Failed(format!(
            "{} could not be reconciled in the port: {error}",
            mirror.table
        ))
    })?;
    Ok(result.rows_affected() as i64)
}

/// The statement that writes one table's rows into the port.
fn write_sql(mirror: &Mirror) -> String {
    let columns = mirror.columns.join(", ");
    // The values that are read: a plain column, or the expression the table
    // needs for it.
    let copied = mirror
        .columns
        .iter()
        .map(|column| match expression_for(mirror, column) {
            Some(expression) => expression
                .replace("{source}", "s")
                .replace("{target}", if mirror.insert { "EXCLUDED" } else { "t" }),
            None => format!("s.{column}"),
        })
        .collect::<Vec<_>>()
        .join(", ");

    if mirror.insert {
        // The inserted row carries the values the SELECT produced, so the
        // update on conflict takes them from EXCLUDED.
        let set_list = mirror
            .columns
            .iter()
            .filter(|column| **column != "id")
            .map(|column| format!("{column} = EXCLUDED.{column}"))
            .collect::<Vec<_>>()
            .join(", ");
        let requires = mirror.requires.unwrap_or("TRUE");
        format!(
            "INSERT INTO {table} ({columns}) SELECT {copied} \
             FROM jsonb_populate_recordset(NULL::{table}, $1) s \
             WHERE {requires} \
             ON CONFLICT (id) DO UPDATE SET {set_list}",
            table = mirror.table
        )
    } else {
        let set_list = mirror
            .columns
            .iter()
            .filter(|column| **column != "id")
            .map(|column| match expression_for(mirror, column) {
                Some(expression) => format!(
                    "{column} = {}",
                    expression.replace("{source}", "s").replace("{target}", "t")
                ),
                None => format!("{column} = s.{column}"),
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "UPDATE {table} t SET {set_list} \
             FROM jsonb_populate_recordset(NULL::{table}, $1) s WHERE t.id = s.id",
            table = mirror.table
        )
    }
}

/// The expression a column's value is read with, when it has one.
fn expression_for(mirror: &Mirror, column: &str) -> Option<&'static str> {
    mirror
        .expressions
        .iter()
        .find(|(name, _)| *name == column)
        .map(|(_, expression)| *expression)
}

/// Advance the generation row, in the transaction that carries the mirrored
/// rows.
async fn advance_generation(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &str,
    source_id: &str,
) -> Result<i64, RefreshError> {
    let generation: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(generation), 0) + 1 FROM sync_generations WHERE scope = $1",
    )
    .bind(scope)
    .fetch_one(&mut **transaction)
    .await
    .map_err(|error| RefreshError::Failed(format!("the generation could not be read: {error}")))?;

    sqlx::query(
        "INSERT INTO sync_generations (scope, generation, applied_at, state, source_id) \
         VALUES ($1, $2, now(), 'ok', $3) \
         ON CONFLICT (scope) DO UPDATE SET generation = EXCLUDED.generation, \
         applied_at = EXCLUDED.applied_at, state = EXCLUDED.state, \
         source_id = EXCLUDED.source_id",
    )
    .bind(scope)
    .bind(generation)
    .bind(source_id)
    .execute(&mut **transaction)
    .await
    .map_err(|error| {
        RefreshError::Failed(format!("the generation could not be advanced: {error}"))
    })?;

    Ok(generation)
}

/// Record that the last refresh of this scope failed.
///
/// The generation is not advanced, so the port stays as stale as it was;
/// the state says why.
async fn mark_failed(port_pool: &PgPool, scope: &str, source_id: &str) {
    let result = sqlx::query(
        "INSERT INTO sync_generations (scope, generation, applied_at, state, source_id) \
         VALUES ($1, 0, now(), 'failed', $2) \
         ON CONFLICT (scope) DO UPDATE SET state = 'failed'",
    )
    .bind(scope)
    .bind(source_id)
    .execute(port_pool)
    .await;
    if let Err(error) = result {
        tracing::warn!(error = %error, scope = %scope, "the failed refresh could not be recorded");
    }
}

/// The text with the source's connection string removed.
///
/// A driver error may quote the connection string, and the connection
/// string carries the source's password: the error text must never carry
/// it.
fn redact(text: &str, url: &str) -> String {
    let mut out = text.replace(url, "<redacted>");
    if let Some((_, rest)) = url.split_once("://") {
        if let Some((credentials, _)) = rest.split_once('@') {
            out = out.replace(credentials, "<redacted>");
            if let Some((_, password)) = credentials.split_once(':') {
                if !password.is_empty() {
                    out = out.replace(password, "<redacted>");
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(arguments: &[&str]) -> Vec<String> {
        arguments.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn the_source_url_is_required() {
        assert!(matches!(
            RefreshArgs::parse(&args(&[])),
            Err(RefreshError::Usage(_))
        ));
        assert!(matches!(
            RefreshArgs::parse(&args(&["--source-database-url", "   "])),
            Err(RefreshError::Usage(_))
        ));
        assert!(matches!(
            RefreshArgs::parse(&args(&["--scope", "pilot"])),
            Err(RefreshError::Usage(_))
        ));
    }

    #[test]
    fn an_unknown_argument_is_a_usage_error() {
        assert!(matches!(
            RefreshArgs::parse(&args(&[
                "--source-database-url",
                "postgres://source/db",
                "--refresh",
            ])),
            Err(RefreshError::Usage(_))
        ));
    }

    #[test]
    fn the_scope_defaults_to_default_and_the_source_id_to_the_source() {
        let parsed = RefreshArgs::parse(&args(&[
            "--source-database-url",
            "postgres://user:secret@canvas.example.edu:5432/canvas",
        ]))
        .unwrap();
        assert_eq!(parsed.scope, "default");
        // The derived identity names the source and never its credentials.
        assert_eq!(parsed.source_id, "canvas.example.edu:5432/canvas");
        assert!(!parsed.source_id.contains("secret"));
        assert!(!parsed.source_id.contains("user"));
    }

    #[test]
    fn the_scope_and_the_source_id_can_be_named() {
        let parsed = RefreshArgs::parse(&args(&[
            "--source-database-url=postgres://canvas/canvas",
            "--scope=pilot",
            "--source-id=canvas-1",
        ]))
        .unwrap();
        assert_eq!(parsed.scope, "pilot");
        assert_eq!(parsed.source_id, "canvas-1");
    }

    #[test]
    fn the_summary_line_carries_no_secret() {
        let outcome = RefreshOutcome {
            scope: "default".to_string(),
            generation: 7,
            rows: 42,
            removed: 3,
            skipped: 0,
            source_id: "canvas.example.edu:5432/canvas".to_string(),
        };
        assert_eq!(
            outcome.summary(),
            "scope=default generation=7 rows=42 removed=3 skipped=0 \
             source_id=canvas.example.edu:5432/canvas"
        );
    }

    #[test]
    fn the_error_text_is_redacted() {
        let url = "postgres://user:secret@canvas.example.edu:5432/canvas";
        let redacted = redact(
            "could not connect to postgres://user:secret@canvas.example.edu:5432/canvas",
            url,
        );
        assert!(!redacted.contains("secret"));
        assert!(redacted.contains("<redacted>"));
    }

    #[test]
    fn the_mirrored_set_covers_the_authorization_of_the_pilot_listing() {
        let columns = |table: &str| -> Vec<&'static str> {
            MIRRORED
                .iter()
                .find(|mirror| mirror.table == table)
                .map(|mirror| mirror.columns.to_vec())
                .unwrap_or_default()
        };

        // A revoked enrollment is still an enrollment: its state is copied.
        assert!(columns("enrollments").contains(&"workflow_state"));
        // The course's own state decides whether it is listed at all.
        assert!(columns("courses").contains(&"workflow_state"));
        assert!(columns("courses").contains(&"account_id"));
        // The account chain and the memberships behind it.
        assert!(columns("accounts").contains(&"parent_account_id"));
        assert!(columns("accounts").contains(&"workflow_state"));
        assert!(columns("account_users").contains(&"role"));
        // The permission overrides.
        assert!(columns("role_overrides").contains(&"enabled"));
        assert!(columns("role_overrides").contains(&"locked"));
        // The revocation state: the session marker and the tokens.
        assert!(columns("users").contains(&"last_logged_out"));
        assert!(columns("access_tokens").contains(&"workflow_state"));
        // The developer key's state, and the flag that makes a token
        // expire: the port's auth reads both
        // (star-auth/src/access_token.rs:156-166).
        assert!(columns("developer_keys").contains(&"workflow_state"));
        assert!(columns("developer_keys").contains(&"auto_expire_tokens"));
        // The section a course is taught in.
        assert!(columns("course_sections").contains(&"workflow_state"));
    }

    #[test]
    fn the_port_only_columns_are_never_written() {
        let columns = |table: &str| -> Vec<&'static str> {
            MIRRORED
                .iter()
                .find(|mirror| mirror.table == table)
                .map(|mirror| mirror.columns.to_vec())
                .unwrap_or_default()
        };

        // The port's user rows carry the port's own credentials and the
        // port's own site-admin marker; Canvas has no column for any of
        // them.
        for column in columns("users") {
            assert!(
                !["email", "password_hash", "role"].contains(&column),
                "users.{column} is the port's own: the source has no such column"
            );
        }
        // The port's enrollment rows point at the port's own roles table;
        // Canvas carries the role in `type` and `role` instead.
        assert!(
            !columns("enrollments").contains(&"role_id"),
            "enrollments.role_id is the port's own: the source has no such column"
        );
        // Canvas' access tokens are crypted; the port's token column holds
        // the port's own secret and is never overwritten.
        assert!(
            !columns("access_tokens").contains(&"token"),
            "the token itself must never be copied"
        );
    }

    #[test]
    fn the_users_and_the_tokens_are_never_inserted() {
        for mirror in MIRRORED {
            if matches!(mirror.table, "users" | "access_tokens") {
                assert!(
                    !mirror.insert,
                    "{} carries the port's own credentials and must only be updated",
                    mirror.table
                );
            }
        }
    }

    #[test]
    fn the_write_statement_names_the_table_and_the_copied_columns() {
        let enrollments = MIRRORED
            .iter()
            .find(|mirror| mirror.table == "enrollments")
            .unwrap();
        let sql = write_sql(enrollments);
        assert!(sql.starts_with("INSERT INTO enrollments (id, user_id, course_id"));
        assert!(sql.contains("ON CONFLICT (id) DO UPDATE SET"));
        assert!(sql.contains("workflow_state = EXCLUDED.workflow_state"));
        // A row the port cannot hold is skipped, not half-written.
        assert!(sql.contains("EXISTS (SELECT 1 FROM users u WHERE u.id = s.user_id)"));
    }

    #[test]
    fn a_revocation_is_sticky_in_the_port() {
        let users = MIRRORED
            .iter()
            .find(|mirror| mirror.table == "users")
            .unwrap();
        let sql = write_sql(users);
        assert!(sql.starts_with("UPDATE users t SET"));
        assert!(sql.contains("GREATEST(t.last_logged_out, s.last_logged_out)"));
        assert!(sql.contains("WHERE t.id = s.id"));

        let tokens = MIRRORED
            .iter()
            .find(|mirror| mirror.table == "access_tokens")
            .unwrap();
        let sql = write_sql(tokens);
        assert!(sql.contains("CASE WHEN t.workflow_state = 'deleted' THEN 'deleted'"));
        assert!(sql.contains("COALESCE(s.workflow_state, 'active')"));
    }
}
