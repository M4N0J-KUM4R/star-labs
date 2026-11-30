//! The account gate: Canvas' `account_allows` lambda, read against the
//! port's own data.
//!
//! Canvas gates 45 permissions on the account before the role rules decide
//! anything (`config/initializers/permissions_registry.rb`). The gate is a
//! lambda over the account, and the port evaluates it:
//!
//! - a feature flag on the account, on its root account, or on the site
//!   admin account;
//! - an account setting;
//! - a pair of them, as `a.horizon_account?` is.
//!
//! Skipped cleanly when DATABASE_URL is not set; uses a unique per-run
//! prefix plus full teardown so repeat runs against a shared DB are safe.

use sqlx::PgPool;
use star_permissions::{can, PermissionContext};

// ---------------------------------------------------------------------------
// Test harness
// ---------------------------------------------------------------------------

fn run_prefix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "acctgate_{}_{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis() + n as i64
    )
}

async fn setup() -> Option<(PgPool, String)> {
    let db_url = std::env::var("DATABASE_URL").ok()?;

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(&db_url)
        .await
        .expect("connect to Postgres");

    star_db::MIGRATOR.run(&pool).await.expect("run migrations");
    Some((pool, run_prefix()))
}

/// A root account, a sub account under it, and an account admin of the sub
/// account — the caller whose permissions are checked.
async fn seed_accounts(pool: &PgPool, prefix: &str) -> (i64, i64, i64) {
    let root: i64 = sqlx::query_scalar(
        "INSERT INTO accounts (name, settings) VALUES ($1, '{}'::jsonb) RETURNING id",
    )
    .bind(format!("{prefix}root"))
    .fetch_one(pool)
    .await
    .expect("seed root account");

    let sub: i64 = sqlx::query_scalar(
        "INSERT INTO accounts (name, parent_account_id, settings) \
         VALUES ($1, $2, '{}'::jsonb) RETURNING id",
    )
    .bind(format!("{prefix}sub"))
    .bind(root)
    .fetch_one(pool)
    .await
    .expect("seed sub account");

    let user: i64 = sqlx::query_scalar(
        "INSERT INTO users (name, sortable_name, email, password_hash, role) \
         VALUES ($1, $1, $2, 'x', 'admin') RETURNING id",
    )
    .bind(format!("{prefix}admin"))
    .bind(format!("{prefix}admin@test.local"))
    .fetch_one(pool)
    .await
    .expect("seed user");

    sqlx::query("INSERT INTO account_users (account_id, user_id, role) VALUES ($1, $2, 'admin')")
        .bind(sub)
        .bind(user)
        .execute(pool)
        .await
        .expect("seed account user");

    (root, sub, user)
}

async fn enable_feature(pool: &PgPool, account_id: i64, feature: &str) {
    sqlx::query(
        "INSERT INTO feature_flags (context_type, context_id, feature, display_name, state) \
         VALUES ('Account', $1, $2, $2, 'enabled') \
         ON CONFLICT (context_type, context_id, feature) DO UPDATE SET state = 'enabled'",
    )
    .bind(account_id)
    .bind(feature)
    .execute(pool)
    .await
    .expect("enable feature");
}

async fn set_settings(pool: &PgPool, account_id: i64, settings: serde_json::Value) {
    sqlx::query("UPDATE accounts SET settings = $2 WHERE id = $1")
        .bind(account_id)
        .bind(settings)
        .execute(pool)
        .await
        .expect("set settings");
}

async fn cleanup(pool: &PgPool, prefix: &str) {
    let user_ids = "SELECT id FROM users WHERE email LIKE $1";
    let account_ids = "SELECT id FROM accounts WHERE name LIKE $1";
    let _ = sqlx::query(&format!(
        "DELETE FROM feature_flags WHERE context_id IN ({account_ids})"
    ))
    .bind(format!("{prefix}%"))
    .execute(pool)
    .await;
    let _ = sqlx::query(&format!(
        "DELETE FROM account_users WHERE user_id IN ({user_ids})"
    ))
    .bind(format!("{prefix}%@test.local"))
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM users WHERE email LIKE $1")
        .bind(format!("{prefix}%@test.local"))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM accounts WHERE name LIKE $1")
        .bind(format!("{prefix}%"))
        .execute(pool)
        .await;
}

// ---------------------------------------------------------------------------
// The gate
// ---------------------------------------------------------------------------

/// A root account's feature flag opens the permission it gates.
#[tokio::test]
async fn a_root_feature_flag_opens_the_permission() {
    let Some((pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let (root, sub, user) = seed_accounts(&pool, &prefix).await;
    let context = PermissionContext::Account { account_id: sub };

    // `manage_users_in_bulk` is gated on the root account's
    // `horizon_bulk_api_permission` flag
    // (`config/initializers/permissions_registry.rb`).
    assert!(
        !can(&pool, user, &context, "manage_users_in_bulk")
            .await
            .unwrap(),
        "the flag is off, so the account does not allow the permission"
    );

    enable_feature(&pool, root, "horizon_bulk_api_permission").await;
    assert!(
        can(&pool, user, &context, "manage_users_in_bulk")
            .await
            .unwrap(),
        "the root account turned the feature on"
    );

    // The flag belongs to the root account: the sub account's own row does
    // not open it.
    enable_feature(&pool, sub, "horizon_bulk_api_permission").await;
    sqlx::query("DELETE FROM feature_flags WHERE context_id = $1")
        .bind(root)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        !can(&pool, user, &context, "manage_users_in_bulk")
            .await
            .unwrap(),
        "the account's own flag is not the root account's flag"
    );

    cleanup(&pool, &prefix).await;
}

/// An account's own feature flag opens the permission it gates.
#[tokio::test]
async fn an_account_feature_flag_opens_the_permission() {
    let Some((pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let (_root, sub, user) = seed_accounts(&pool, &prefix).await;
    let context = PermissionContext::Account { account_id: sub };

    // `view_analytics_hub` is gated on the account's own `analytics_hub`
    // flag.
    assert!(!can(&pool, user, &context, "view_analytics_hub")
        .await
        .unwrap());

    enable_feature(&pool, sub, "analytics_hub").await;
    assert!(can(&pool, user, &context, "view_analytics_hub")
        .await
        .unwrap());

    cleanup(&pool, &prefix).await;
}

/// Two flags have to be on together.
#[tokio::test]
async fn a_pair_of_flags_needs_both() {
    let Some((pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let (_root, sub, user) = seed_accounts(&pool, &prefix).await;
    let context = PermissionContext::Account { account_id: sub };

    // `block_editor_template_editor` needs `block_editor` AND
    // `block_template_editor`.
    enable_feature(&pool, sub, "block_editor").await;
    assert!(
        !can(&pool, user, &context, "block_editor_template_editor")
            .await
            .unwrap(),
        "one flag of the pair is not enough"
    );

    enable_feature(&pool, sub, "block_template_editor").await;
    assert!(can(&pool, user, &context, "block_editor_template_editor")
        .await
        .unwrap());

    cleanup(&pool, &prefix).await;
}

/// An account setting opens the permission it gates, and Ruby truthiness
/// decides: false is false, a string is true.
#[tokio::test]
async fn an_account_setting_opens_the_permission() {
    let Some((pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let (_root, sub, user) = seed_accounts(&pool, &prefix).await;
    let context = PermissionContext::Account { account_id: sub };

    // `manage_catalog` is gated on `a.settings[:catalog_enabled]`.
    assert!(!can(&pool, user, &context, "manage_catalog").await.unwrap());

    set_settings(&pool, sub, serde_json::json!({ "catalog_enabled": false })).await;
    assert!(
        !can(&pool, user, &context, "manage_catalog").await.unwrap(),
        "a false setting is false, the way Ruby reads it"
    );

    set_settings(&pool, sub, serde_json::json!({ "catalog_enabled": true })).await;
    assert!(can(&pool, user, &context, "manage_catalog").await.unwrap());

    cleanup(&pool, &prefix).await;
}

/// A setting that is unlocked by default: only an explicitly locked value
/// closes the gate.
#[tokio::test]
async fn a_locked_setting_stays_locked() {
    let Some((pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let (_root, sub, user) = seed_accounts(&pool, &prefix).await;
    let context = PermissionContext::Account { account_id: sub };

    // `manage_tags_manage` is gated on
    // `a.allow_assign_to_differentiation_tags_unlocked?`
    // (`app/models/account.rb:603-609`): `dt[:value] || !dt[:locked]`. The
    // inheritable setting's default hash is `{value: false, locked: false}`
    // (`app/models/account/settings.rb:81-82`), so an account without the
    // key is *unlocked* — Canvas allows.
    assert!(
        can(&pool, user, &context, "manage_tags_manage")
            .await
            .unwrap(),
        "no setting: the default hash is unlocked, so Canvas allows"
    );

    set_settings(
        &pool,
        sub,
        serde_json::json!({ "allow_assign_to_differentiation_tags": { "locked": true } }),
    )
    .await;
    assert!(
        !can(&pool, user, &context, "manage_tags_manage")
            .await
            .unwrap(),
        "the setting is locked"
    );

    set_settings(
        &pool,
        sub,
        serde_json::json!({ "allow_assign_to_differentiation_tags": { "locked": false } }),
    )
    .await;
    assert!(can(&pool, user, &context, "manage_tags_manage")
        .await
        .unwrap());

    cleanup(&pool, &prefix).await;
}

/// A permission without a condition is decided by the role rules alone.
#[tokio::test]
async fn an_ungated_permission_needs_no_account() {
    let Some((pool, prefix)) = setup().await else {
        println!("SKIP: DATABASE_URL not set");
        return;
    };

    let (_root, sub, user) = seed_accounts(&pool, &prefix).await;
    let context = PermissionContext::Account { account_id: sub };

    // `manage_account_settings` carries no `account_allows`.
    assert!(can(&pool, user, &context, "manage_account_settings")
        .await
        .unwrap());

    cleanup(&pool, &prefix).await;
}
