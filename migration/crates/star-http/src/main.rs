//! star-http — the only binary for star-lms.
//!
//! Owns main(), router assembly, auth middleware, and graceful shutdown.

use axum::{middleware, routing::get, Extension, Json, Router};
use sqlx::postgres::PgPoolOptions;
use star_common::AppState;
use std::{env, net::SocketAddr};
use tower_http::trace::TraceLayer;
use tracing::info;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

mod refresh;

// ---------------------------------------------------------------------------
// Health endpoint
// ---------------------------------------------------------------------------

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok" }))
}

// ---------------------------------------------------------------------------
// Shutdown signal
// ---------------------------------------------------------------------------

async fn shutdown_signal() {
    use tokio::signal;

    tokio::select! {
        _ = signal::ctrl_c() => {}
        _ = async {
            signal::unix::signal(signal::unix::SignalKind::terminate())
                .unwrap()
                .recv()
                .await;
        } => {}
    }
}

// ---------------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------------

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // -------------------------------------------------------------------------
    // The arguments, and the mode they name
    // -------------------------------------------------------------------------
    let arguments: Vec<String> = env::args().collect();
    let refresh_mode = arguments.get(1).map(String::as_str) == Some("refresh");

    // -------------------------------------------------------------------------
    // Tracing init — RUST_LOG defaults to "info"
    // -------------------------------------------------------------------------
    let rust_log = env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string());
    if refresh_mode {
        // The one-shot mode prints its summary line on stdout and nothing
        // else: the logs go to stderr, so the summary can be read without
        // stripping anything from it.
        tracing_subscriber::registry()
            .with(tracing_subscriber::EnvFilter::new(rust_log))
            .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
            .init();
    } else {
        tracing_subscriber::registry()
            .with(tracing_subscriber::EnvFilter::new(rust_log))
            .with(tracing_subscriber::fmt::layer())
            .init();
    }

    // -------------------------------------------------------------------------
    // The one-shot mode: `star-http refresh ...`
    // -------------------------------------------------------------------------
    // The refresh is a MODE of this binary, not a second binary: the release
    // upload stages `star-http` and `star-worker` from one SHA, and a third
    // artifact is a bigger change than the pilot needs. The form is the
    // subcommand `star-http refresh --source-database-url <url> ...`; there
    // is no `--refresh` flag, and the server mode refuses an argument it
    // does not recognise, so the two can never be confused. The refresh
    // short-circuits here, before the server binds a port.
    match arguments.get(1).map(String::as_str) {
        Some("refresh") => {
            let refresh_arguments = refresh::RefreshArgs::parse(&arguments[2..])?;
            let database_url = env::var("DATABASE_URL")
                .map_err(|_| "DATABASE_URL must be set (PostgreSQL connection string)")?;
            if database_url.trim().is_empty() {
                return Err("DATABASE_URL is set but empty".into());
            }
            let pool = PgPoolOptions::new()
                .max_connections(5)
                .acquire_timeout(std::time::Duration::from_secs(10))
                .connect(&database_url)
                .await?;
            // The ledger the refresh writes lives in the port's own schema,
            // so the port is migrated first.
            star_db::run_migrations(&pool).await?;
            let outcome = refresh::run(&refresh_arguments, &pool).await?;
            println!("{}", outcome.summary());
            return Ok(());
        }
        Some(other) => {
            return Err(format!(
                "unknown argument `{other}`; the only subcommand is `refresh` \
                 (star-http refresh --source-database-url <url> [--scope <name>] \
                 [--source-id <id>])"
            )
            .into());
        }
        None => {}
    }

    // -------------------------------------------------------------------------
    // Required configuration - fail fast at startup, never echo secret values
    // -------------------------------------------------------------------------
    let database_url = env::var("DATABASE_URL")
        .map_err(|_| "DATABASE_URL must be set (PostgreSQL connection string)")?;
    if database_url.trim().is_empty() {
        return Err("DATABASE_URL is set but empty".into());
    }

    let jwt_secret = env::var("STAR_JWT_SECRET")
        .map_err(|_| "STAR_JWT_SECRET must be set (JWT session signing secret)")?;
    if jwt_secret.trim().is_empty() {
        return Err("STAR_JWT_SECRET is set but empty".into());
    }

    // -------------------------------------------------------------------------
    // The freshness configuration - fail closed, never fall back silently
    // -------------------------------------------------------------------------
    // A bound that cannot be read is a startup error: a pilot must not start
    // on a freshness rule it cannot state, and a bound that quietly became
    // the default would be a bound nobody chose.
    let freshness_scope = freshness_scope_from_env();
    let freshness_max_age_seconds = freshness_max_age_from_env().map_err(
        |message| -> Box<dyn std::error::Error + Send + Sync> {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, message).into()
        },
    )?;

    // The port: STAR_PORT is the deployment's own setting, PORT is the
    // conventional 12-factor name and is what the parity replay harness sets
    // when it starts the binary on the port it picked for the run.
    let port: u16 = env::var("STAR_PORT")
        .or_else(|_| env::var("PORT"))
        .unwrap_or_else(|_| "8080".to_string())
        .parse()
        .expect("STAR_PORT/PORT must be a valid u16");

    // -------------------------------------------------------------------------
    // Database pool + migrations
    // -------------------------------------------------------------------------
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(&database_url)
        .await?;

    star_db::run_migrations(&pool).await?;

    // -------------------------------------------------------------------------
    // App state
    // -------------------------------------------------------------------------
    let state = AppState {
        db: pool,
        jwt_secret,
    };

    // -------------------------------------------------------------------------
    // The cutover front door
    // -------------------------------------------------------------------------
    // The port answers the routes it owns; the routes it does not own yet go
    // to the Canvas instance the deployment still runs. Without
    // STAR_CANVAS_ORIGIN there is nothing to delegate to and the front door
    // is the empty 404 axum would answer anyway, so the parity replay sees
    // only the port's own answers.
    let origin = match star_proxy::CanvasOrigin::from_env() {
        Ok(origin) => origin.map(std::sync::Arc::new),
        Err(error) => return Err(Box::new(error) as Box<dyn std::error::Error + Send + Sync>),
    };
    if let Some(origin) = &origin {
        info!(origin = %origin.base(), "the front door delegates to Canvas");
    }

    // -------------------------------------------------------------------------
    // The pilot edge: Rails by default, Rust by explicit allowlist
    // -------------------------------------------------------------------------
    // `STAR_EDGE_MODE=rails-default` inverts the front door for the pilot:
    // every request goes to the Canvas instance above unless its
    // `METHOD /path` pair is explicitly enabled for Rust
    // (`STAR_EDGE_RUST_ROUTES`, which starts empty), and `rails-all` is the
    // one-switch rollback that sends every pair — enabled ones included —
    // back to Canvas. The decision is made by the outermost layer, before
    // request handling, and it is final: a request decided for Rust is
    // never retried on Canvas, and one decided for Canvas never reaches
    // Rust. The default (`rust-first`, or an unset `STAR_EDGE_MODE`) keeps
    // the historical posture and installs nothing, so the corpus replay
    // and CI keep measuring the port alone.
    let edge_policy = match star_proxy::edge::EdgePolicy::from_env(origin.clone()) {
        Ok(policy) => policy,
        Err(error) => return Err(Box::new(error) as Box<dyn std::error::Error + Send + Sync>),
    };
    // The freshness probe: the port's OWN generation row, read with the pool
    // the binary already has. The pilot posture cannot answer from the
    // port's copy of the covered rows unless that copy is fresh — the copy
    // is a separate database with no replication, so a copy that has fallen
    // behind over-grants. The other postures never answer from the port's
    // copy at all, so they get the probe that always says "fresh" and
    // behave exactly as they did before the rule existed.
    let freshness_probe: std::sync::Arc<dyn star_proxy::edge::FreshnessProbe> =
        if edge_policy.mode() == star_proxy::edge::EdgeMode::RailsDefault {
            info!(
                scope = %freshness_scope,
                max_age_seconds = freshness_max_age_seconds,
                "the pilot edge gates the port's copy on its freshness"
            );
            std::sync::Arc::new(GenerationProbe {
                pool: state.db.clone(),
                scope: freshness_scope.clone(),
                max_age_seconds: freshness_max_age_seconds,
            })
        } else {
            std::sync::Arc::new(star_proxy::edge::AlwaysFresh)
        };
    let edge_policy = edge_policy.with_probe(freshness_probe);
    // The identity probe: who may be answered from the port's copy. The
    // pilot credential is an access token issued under ONE dedicated
    // developer key, and the environment names that key's id. The id is not
    // a secret; the key's secret stays in the protected EnvironmentFile and
    // never reaches the port.
    //
    // Unset means NO GATE: the port answers as it did before the gate
    // existed and says so in the identity header. The historical posture
    // installs no edge at all, and the sibling checks start the binary
    // without it — but the DEPLOYMENT must not be able to start without it,
    // which is the unit's own guard, not this binary's.
    let pilot_developer_key_id = pilot_developer_key_from_env().map_err(
        |message| -> Box<dyn std::error::Error + Send + Sync> {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, message).into()
        },
    )?;
    let identity_probe: Option<std::sync::Arc<dyn star_proxy::edge::IdentityProbe>> =
        if edge_policy.mode() == star_proxy::edge::EdgeMode::RailsDefault {
            match pilot_developer_key_id {
                Some(key_id) => {
                    info!(
                        developer_key_id = key_id,
                        "the pilot edge gates the port's copy on the caller's identity"
                    );
                    Some(std::sync::Arc::new(PilotKeyProbe {
                        pool: state.db.clone(),
                        secret: state.jwt_secret.clone(),
                        key_id,
                    }))
                }
                None => {
                    tracing::warn!(
                        "the pilot edge has no identity gate: {} is not set, so every \
                         caller reaches the port's copy",
                        star_proxy::edge::PILOT_DEVELOPER_KEY_ENV
                    );
                    None
                }
            }
        } else {
            // The other postures never answer from the port's copy, so the
            // gate cannot change an answer there.
            None
        };
    let edge_policy = match identity_probe {
        Some(probe) => edge_policy.with_identity_probe(probe),
        None => edge_policy,
    };
    // In a pilot mode the inner front door must not delegate too: a
    // request the edge hands to Rust is answered by Rust — a 404 included
    // — or a mis-enabled pair would be answered by Canvas without anyone
    // noticing.
    let inner_origin = if edge_policy.is_active() {
        None
    } else {
        origin.clone()
    };
    if edge_policy.is_active() {
        info!(
            mode = ?edge_policy.mode(),
            rust_routes = edge_policy.rust_routes().len(),
            "the pilot edge is on: Canvas answers by default, Rust answers the enabled pairs"
        );
    }

    // -------------------------------------------------------------------------
    // Build API router under /api/v1
    // -------------------------------------------------------------------------
    // The API router's own fallback is the front door: a path under
    // /api/v1 that the port does not answer is Canvas' to answer, and the
    // nested router would otherwise answer 404 on its own.
    let api_router = build_api_router(inner_origin.clone()).fallback(star_proxy::fallback);

    // -------------------------------------------------------------------------
    // Full app router — /health at top level, everything else under /api/v1
    // -------------------------------------------------------------------------
    // The Canvas response middleware wraps the whole application: Canvas
    // sets its security, context and pagination headers on every answer, so
    // they have to be set on every answer here too. It sits outermost so it
    // sees the final status, headers and body.
    let app = Router::new()
        .route("/health", get(health))
        // Server-rendered UI shell (star-ui, spec p5): top level, NOT under
        // /api/v1 — /, /login, /logout, /dashboard, /courses/:id, /static.
        // It is the app's fallback rather than a merge: `star_ui::app` carries
        // Rails' `_method` override, which has to run ahead of routing, and
        // none of the root-mounted routers below own a path the shell
        // registers, so the two shapes answer the same requests.
        // The front door sits behind the shell: the shell is the app's
        // fallback (it carries Rails' `_method` override, which has to run
        // ahead of routing), so the delegation has to be the shell's own
        // fallback. A request the shell does not answer goes to Canvas.
        .fallback_service(star_ui::app_with_fallback(
            state.clone(),
            axum::routing::any(star_proxy::fallback),
        ))
        // Canvas serves the LTI Advantage family at /api/lti (outside
        // /api/v1), so the router carries the prefix and is merged here.
        .merge(star_lti::lti_advantage_router())
        // Canvas serves the login/oauth2 family (auth, token, revoke, jwks)
        // at the top level, outside /api/v1 (config/routes.rb:3087-3094).
        .merge(star_auth::login_router())
        // The sis/lti-security gap routes Canvas serves outside /api/v1
        // (the "/api/sis" and "/api/lti" route sets) — root-mounted like
        // the LTI Advantage family above.
        .merge(star_auth::small_controllers_root_routes())
        // The port-C gap routes Canvas serves outside /api/v1:
        // /canvadoc_session (canvadoc_sessions_controller show/create) and
        // /api/sis/courses/:course_id/disable_post_to_sis
        // (disable_post_to_sis_api_controller) — root-mounted like the sets
        // above; the route strings carry their full paths.
        .merge(star_courses::root_routes())
        // Canvas' upload step lives at the top level: `post "files_api" =>
        // "files#api_create"` (config/routes.rb:3085). The upload preflight
        // answers that URL, so the port serves it at the same place.
        .merge(star_files::root_routes())
        // Canvas' browser code authenticates the web session, not an API token:
        // `AnnouncementsApiController < ApplicationController`
        // (app/controllers/announcements_api_controller.rb:26) and `window.ENV`
        // carries no access token (app/controllers/application_controller.rb:264-309).
        // This layer gives the Svelte shell the same shape — it rewrites the
        // `star_session` cookie into the `Authorization` header `AuthUser` already
        // verifies, behind an origin check plus the CSRF double-submit on unsafe
        // methods. Bearer clients are untouched: an existing header short-circuits it.
        .nest(
            "/api/v1",
            api_router.layer(middleware::from_fn(
                star_ui::session_bridge::bridge_session_to_bearer,
            )),
        )
        // Canvas serves its GraphQL API at /api/graphql (outside /api/v1).
        .nest("/api/graphql", star_graphql::router())
        // The front door: a request the port has no route for is Canvas' to
        // answer. The shell is the app's fallback service (it carries the
        // `_method` override), so the delegation is the shell's own fallback
        // — a fallback set here would replace the shell.
        .method_not_allowed_fallback(star_proxy::fallback)
        .layer(Extension(inner_origin))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            star_canvas_response::canvas_response,
        ))
        .with_state(state)
        .layer(TraceLayer::new_for_http());

    // The edge decides before request handling, so nothing that handles a
    // request may sit outside it. The Extension that carries the policy is
    // the one exception, and the order is load-bearing: the last layer
    // added is the outermost, so the Extension goes after the middleware —
    // added before it, the middleware would run outside the layer that
    // inserts the policy and every request would 500 with `Missing
    // request extension`. Nothing is installed in `rust-first`, so the
    // replay and CI see byte-for-byte what they saw before the edge.
    let app = if edge_policy.is_active() {
        app.layer(axum::middleware::from_fn(star_proxy::edge::middleware))
            .layer(Extension(std::sync::Arc::new(edge_policy)))
    } else {
        app
    };

    // -------------------------------------------------------------------------
    // Bind + serve
    // -------------------------------------------------------------------------
    let addr: SocketAddr = format!("0.0.0.0:{port}")
        .parse()
        .expect("invalid socket address");

    info!("listening on {addr}");

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

// ---------------------------------------------------------------------------
// The freshness probe
// ---------------------------------------------------------------------------

/// How old the port's copy of the covered rows may be, in seconds, when
/// `STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS` says nothing.
const DEFAULT_FRESHNESS_MAX_AGE_SECONDS: i64 = 30;

/// The freshness scope, from `STAR_EDGE_FRESHNESS_SCOPE`.
///
/// Unset or empty is `default`: one scope per deployment until a pilot
/// needs more.
fn freshness_scope_from_env() -> String {
    freshness_scope_from_value(
        env::var(star_proxy::edge::FRESHNESS_SCOPE_ENV)
            .ok()
            .as_deref(),
    )
}

/// The scope a raw value names.
fn freshness_scope_from_value(value: Option<&str>) -> String {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("default")
        .to_string()
}

/// The freshness bound, from `STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS`.
///
/// Unset or empty is the default. A value that is not a whole number of
/// seconds, or a negative one, is a startup error: the bound decides how
/// long a revoked permission may still be honoured by the port, so a bound
/// nobody chose is worse than a refusal to start.
fn freshness_max_age_from_env() -> Result<i64, String> {
    match env::var(star_proxy::edge::FRESHNESS_MAX_AGE_ENV) {
        Ok(value) => freshness_max_age_from_value(Some(&value)),
        Err(env::VarError::NotPresent) => Ok(DEFAULT_FRESHNESS_MAX_AGE_SECONDS),
        Err(env::VarError::NotUnicode(_)) => Err(format!(
            "{} is not valid UTF-8",
            star_proxy::edge::FRESHNESS_MAX_AGE_ENV
        )),
    }
}

/// The bound a raw value names.
fn freshness_max_age_from_value(value: Option<&str>) -> Result<i64, String> {
    let Some(trimmed) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(DEFAULT_FRESHNESS_MAX_AGE_SECONDS);
    };
    match trimmed.parse::<i64>() {
        Ok(seconds) if seconds >= 0 => Ok(seconds),
        _ => Err(format!(
            "{} must be a whole number of seconds that is not negative, got `{trimmed}`",
            star_proxy::edge::FRESHNESS_MAX_AGE_ENV
        )),
    }
}

/// The probe that reads the port's own generation row.
///
/// The row is the only thing the refresh writes when it commits its rows,
/// so the verdict is the port's own statement about the age of its copy.
/// The age is measured by the DATABASE's clock — the row is read with
/// `now() - applied_at` — so the verdict does not depend on the clocks of
/// two machines agreeing.
struct GenerationProbe {
    /// The pool the port already has.
    pool: sqlx::PgPool,
    /// The scope the refresh writes.
    scope: String,
    /// How old the copy may be, in seconds.
    max_age_seconds: i64,
}

impl star_proxy::edge::FreshnessProbe for GenerationProbe {
    fn verdict(&self) -> star_proxy::edge::BoxFuture<'_, star_proxy::edge::FreshnessVerdict> {
        Box::pin(async move {
            let observation = observe_generation(&self.pool, &self.scope).await;
            star_proxy::edge::FreshnessVerdict::from_observation(&observation, self.max_age_seconds)
        })
    }
}

/// What the probe could learn about the generation row.
async fn observe_generation(
    pool: &sqlx::PgPool,
    scope: &str,
) -> star_proxy::edge::GenerationObservation {
    let row = sqlx::query_as::<_, (String, f64)>(
        "SELECT state, EXTRACT(EPOCH FROM (now() - applied_at))::float8 \
         FROM sync_generations WHERE scope = $1",
    )
    .bind(scope)
    .fetch_optional(pool)
    .await;

    match row {
        Ok(Some((state, age_seconds))) => {
            star_proxy::edge::GenerationObservation::Present { state, age_seconds }
        }
        Ok(None) => star_proxy::edge::GenerationObservation::Absent,
        Err(error) => {
            // A row that cannot be read is a row that cannot be trusted:
            // the request goes to Rails.
            tracing::warn!(error = %error, scope = %scope, "the freshness row could not be read");
            star_proxy::edge::GenerationObservation::Unreadable
        }
    }
}

// ---------------------------------------------------------------------------
// The identity probe
// ---------------------------------------------------------------------------

/// The pilot credential's developer key id, from
/// `STAR_EDGE_PILOT_DEVELOPER_KEY_ID`.
///
/// Unset or empty is `None`: no gate is installed, so the port answers as
/// it did before the gate existed and says so in the identity header. A
/// value that is not a whole number is a startup error: the gate decides
/// who may be answered from the port's copy, and a gate nobody can state
/// is worse than a refusal to start.
fn pilot_developer_key_from_env() -> Result<Option<i64>, String> {
    match env::var(star_proxy::edge::PILOT_DEVELOPER_KEY_ENV) {
        Ok(value) => pilot_developer_key_from_value(Some(value.as_str())),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(format!(
            "{} is not valid UTF-8",
            star_proxy::edge::PILOT_DEVELOPER_KEY_ENV
        )),
    }
}

/// The pilot credential's developer key id, from a raw value.
fn pilot_developer_key_from_value(value: Option<&str>) -> Result<Option<i64>, String> {
    let Some(trimmed) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    trimmed.parse::<i64>().map(Some).map_err(|_| {
        format!(
            "{} must be a whole number, got `{trimmed}`",
            star_proxy::edge::PILOT_DEVELOPER_KEY_ENV
        )
    })
}

/// The probe that tells the pilot actor from every other caller.
///
/// The pilot credential is an access token issued under one dedicated
/// developer key. The bearer is resolved the way the port resolves every
/// other bearer — `star_auth::access_token::authenticate`, the same
/// resolver the route handlers use — and the row's developer key is
/// compared with the one the environment names.
///
/// A bearer that resolves to no row, to a row under another key, to a
/// revoked row or to a revoked key is not the pilot actor, and neither is a
/// bearer at all. A credential table that cannot be read is not a pilot
/// credential either: the gate fails closed.
struct PilotKeyProbe {
    /// The pool the port already has.
    pool: sqlx::PgPool,
    /// The secret the port keys the access-token hash with.
    secret: String,
    /// The developer key the pilot credential is issued under.
    key_id: i64,
}

impl star_proxy::edge::IdentityProbe for PilotKeyProbe {
    fn verdict(
        &self,
        token: Option<&str>,
    ) -> star_proxy::edge::BoxFuture<'_, star_proxy::edge::IdentityVerdict> {
        // The bearer is copied into the future: the future borrows the
        // probe, and a borrowed token would tie it to a shorter lifetime
        // than the probe's own.
        let bearer = token.map(str::to_owned);
        Box::pin(async move {
            let Some(token) = bearer else {
                return star_proxy::edge::IdentityVerdict::Delegated;
            };
            match star_auth::access_token::authenticate(&self.pool, &self.secret, &token).await {
                Ok(Some(auth)) if auth.developer_key_id == Some(self.key_id) => {
                    star_proxy::edge::IdentityVerdict::Pilot
                }
                Ok(_) => star_proxy::edge::IdentityVerdict::Delegated,
                Err(error) => {
                    // A credential table that cannot be read cannot vouch for
                    // anybody: the gate fails closed and the request goes to
                    // Rails.
                    tracing::warn!(
                        error = %error,
                        "the credential table could not be read; the identity gate fails closed"
                    );
                    star_proxy::edge::IdentityVerdict::Delegated
                }
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Assemble all domain routers under /api/v1
// ---------------------------------------------------------------------------

fn build_api_router(origin: Option<std::sync::Arc<star_proxy::CanvasOrigin>>) -> Router<AppState> {
    Router::new()
        .merge(star_auth::router())
        .merge(star_users::router())
        .merge(star_courses::router())
        .merge(star_assignments::router())
        .merge(star_content::router())
        .merge(star_files::router())
        .merge(star_enrollments::router())
        .merge(star_dashboard::router())
        .merge(star_quizzes::router())
        .merge(star_assignment_groups::router())
        .merge(star_gradebook::router())
        .merge(star_accounts::router())
        .merge(star_calendar::router())
        .merge(star_conversations::router())
        .merge(star_discussions::router())
        .merge(star_grading_standards::router())
        .merge(star_groups::router())
        .merge(star_notifications::router())
        .merge(star_outcomes::router())
        .merge(star_rubrics::router())
        .merge(star_submission_comments::router())
        .merge(star_jobs::router())
        .merge(star_lti::router())
        .merge(star_permissions::router())
        .merge(star_features::router())
        .merge(star_learning_dates::router())
        .merge(star_audit::router())
        .merge(star_media::router())
        // Scaffold crates (issue #138) — routers are empty until the feature
        // workers land their routes; merged here once so they never have to
        // touch this file.
        .merge(star_account_reports::router())
        .merge(star_collaborations::router())
        .merge(star_conferences::router())
        .merge(star_eportfolios::router())
        .merge(star_polling::router())
        .merge(star_search::router())
        .merge(star_sis::router())
        // A path the port knows but the method it does not serve is Canvas' to
        // answer: Canvas answers an undefined method with 404, never 405.
        .method_not_allowed_fallback(star_proxy::fallback)
        .layer(Extension(origin))
    // star_pages, star_modules and star_announcements are NOT merged
    // here: star_content::router() already merges all three. Adding them
    // again registered every route in those crates twice, and axum 0.8
    // panics on a duplicate method ("Overlapping method route") — the
    // application could not start at all.
    // crates/star-http/tests/router_conflicts.rs is the gate for this.
    // NOTE: star_pages / star_modules / star_announcements are NOT merged
    // here — star-content/src/lib.rs already merges their routers (lines
    // 56-58). Merging them here as well panics axum at startup with
    // "Overlapping method route" (e.g. GET /pages/{id} registered twice).
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bound_defaults_to_thirty_seconds() {
        assert_eq!(
            freshness_max_age_from_value(None).unwrap(),
            DEFAULT_FRESHNESS_MAX_AGE_SECONDS
        );
        assert_eq!(DEFAULT_FRESHNESS_MAX_AGE_SECONDS, 30);
    }

    #[test]
    fn an_empty_bound_is_the_default() {
        assert_eq!(
            freshness_max_age_from_value(Some("")).unwrap(),
            DEFAULT_FRESHNESS_MAX_AGE_SECONDS
        );
        assert_eq!(
            freshness_max_age_from_value(Some("   ")).unwrap(),
            DEFAULT_FRESHNESS_MAX_AGE_SECONDS
        );
    }

    #[test]
    fn a_bound_is_read_in_seconds() {
        assert_eq!(freshness_max_age_from_value(Some("90")).unwrap(), 90);
        assert_eq!(freshness_max_age_from_value(Some(" 5 ")).unwrap(), 5);
        assert_eq!(freshness_max_age_from_value(Some("0")).unwrap(), 0);
    }

    #[test]
    fn a_bound_that_is_not_a_number_is_a_startup_error() {
        for broken in ["soon", "30.5", "30s", "1e3"] {
            let error = freshness_max_age_from_value(Some(broken)).unwrap_err();
            assert!(
                error.contains(star_proxy::edge::FRESHNESS_MAX_AGE_ENV),
                "the error must name the variable, got: {error}"
            );
        }
    }

    #[test]
    fn a_negative_bound_is_a_startup_error() {
        let error = freshness_max_age_from_value(Some("-1")).unwrap_err();
        assert!(
            error.contains(star_proxy::edge::FRESHNESS_MAX_AGE_ENV),
            "the error must name the variable, got: {error}"
        );
    }

    #[test]
    fn the_scope_defaults_to_default() {
        assert_eq!(freshness_scope_from_value(None), "default");
        assert_eq!(freshness_scope_from_value(Some("")), "default");
        assert_eq!(freshness_scope_from_value(Some("   ")), "default");
    }

    #[test]
    fn the_scope_is_read_from_the_environment() {
        assert_eq!(freshness_scope_from_value(Some("pilot-a")), "pilot-a");
        assert_eq!(freshness_scope_from_value(Some(" pilot-a ")), "pilot-a");
    }

    #[test]
    fn an_unset_pilot_key_means_no_gate() {
        assert_eq!(pilot_developer_key_from_value(None), Ok(None));
        assert_eq!(pilot_developer_key_from_value(Some("")), Ok(None));
        assert_eq!(pilot_developer_key_from_value(Some("   ")), Ok(None));
    }

    #[test]
    fn a_pilot_key_is_read_as_a_number() {
        assert_eq!(pilot_developer_key_from_value(Some("7")), Ok(Some(7)));
        assert_eq!(pilot_developer_key_from_value(Some(" 42 ")), Ok(Some(42)));
    }

    #[test]
    fn a_pilot_key_that_is_not_a_number_is_a_startup_error() {
        for broken in ["pilot", "7.5", "7s", "1e3"] {
            let error = pilot_developer_key_from_value(Some(broken)).unwrap_err();
            assert!(
                error.contains(star_proxy::edge::PILOT_DEVELOPER_KEY_ENV),
                "the error must name the variable, got: {error}"
            );
        }
    }
}
